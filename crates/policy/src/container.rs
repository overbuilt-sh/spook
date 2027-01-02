//! <https://html.spec.whatwg.org/multipage/browsers.html#policy-containers>

use crate::base64;
use crate::csp::{Cause, Policy};
use crate::fields::Item;
use crate::integrity::{Algorithm, IntegrityPolicy};
use crate::isolation::{self, Embedder, Opener, Openers, Resource};
use crate::permissions::{Container, Feature, Permissions};
use crate::{
    Destination, Entry, Inline, Load, ReferrerPolicy, Report, Sandbox, Space, Violation, is_trustworthy,
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use url::{Origin, Position, Url};

/// The policies of a document or worker. Threads that load for it share them,
/// and leave what was not allowed for its scripts to hear about.
#[derive(Debug, Default)]
pub struct Policies {
    state: Mutex<State>,
    violations: Arc<Mutex<Vec<(Instant, Violation)>>>,
    reports: Arc<Mutex<Vec<Report>>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct State {
    csp: Vec<Policy>,
    /// What `'self'` means, if it is not what the address says.
    #[serde(with = "crate::wire::origin_or_none")]
    own: Option<Origin>,
    integrity: Vec<IntegrityPolicy>,
    referrer: ReferrerPolicy,
    embedder: Asked,
    /// What it would like to be told about.
    embedder_reported: Asked,
    openers: Openers,
    /// Whether it asks not to share anything with others of its site.
    #[serde(skip)]
    is_apart: bool,
    /// Only the document origin is needed for loading elsewhere. It can
    /// differ from the origin used for CSP above.
    #[serde(with = "crate::wire::document")]
    permissions: Permissions,
    #[serde(skip)]
    permissions_reported: Permissions,
    /// Whether what it loads must not be changed on the way, as it or
    /// something around it came encrypted.
    is_encrypted: bool,
    /// Whether requests are to be encrypted even if they do not say so.
    upgrades: bool,
    /// The hosts and ports of documents that say so. Pages are only encrypted
    /// if they come from one of these, as others may not be able to.
    upgraded: Vec<(String, Option<u16>)>,
    /// Whether its address says nothing about where it comes from, as with
    /// `about:blank`.
    is_nameless: bool,
    /// Where the server is.
    space: Space,
    /// Of the response, for reports.
    status: u16,
    /// Its own address, if it is a picture. The document that shows it is
    /// ours, so that may load it and lay it out.
    picture: Option<Url>,
    /// Whether it wants to start at the top, whatever its address names.
    #[serde(skip)]
    starts_at_top: bool,
    /// Names of places to send reports to.
    endpoints: Vec<(String, String)>,
}

/// An embedder policy, and the name of a place to send reports to.
type Asked = (Embedder, Option<String>);

/// The element that a document is in.
#[derive(Clone, Copy, Debug)]
pub struct Frame<'a> {
    /// Those of the document that has it.
    pub around: &'a Policies,
    /// The `allow` attribute.
    pub allow: &'a str,
    /// Where the element leads.
    pub target: &'a Origin,
}

/// How many violations wait for scripts at most.
const MAX_VIOLATIONS: usize = 1000;

/// All values of a header.
fn all<'a>(headers: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    headers.iter().filter(move |(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
}

fn one(headers: &[(String, String)], name: &str) -> Option<String> {
    let values: Vec<&str> = all(headers, name).collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// Whether a `Document-Policy` header says that a document is not to scroll by
/// itself when it comes: <https://wicg.github.io/document-policy/>
fn starts_at_top(header: Option<&str>) -> bool {
    let fields = header.and_then(crate::fields::dictionary).unwrap_or_default();
    fields
        .iter()
        .any(|(name, field)| name == "force-load-at-top" && matches!(field.item, Item::Boolean(true)))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn place(url: &Url) -> Option<(String, Option<u16>)> {
    Some((url.host_str()?.to_owned(), url.port()))
}

impl State {
    /// <https://html.spec.whatwg.org/multipage/browsers.html#creating-a-policy-container-from-a-fetch-response>
    fn from_response(url: &Url, status: u16, headers: &[(String, String)]) -> Self {
        let own = url.origin();
        let read = |name, reports_only| -> Vec<Policy> {
            all(headers, name).flat_map(|value| Policy::parse_all(value, &own, reports_only)).collect()
        };
        let mut csp = read("content-security-policy", false);
        csp.extend(read("content-security-policy-report-only", true));
        let trusted = is_trustworthy(url);
        let embedder = |name| isolation::embedder(one(headers, name).filter(|_| trusted).as_deref());
        let asked = embedder("cross-origin-embedder-policy");
        let permissions = |name| Permissions::from_header(one(headers, name).as_deref(), url.origin());
        let embedder_reported = embedder("cross-origin-embedder-policy-report-only");
        let opener = |name| one(headers, name).filter(|_| trusted);
        let openers = ["cross-origin-opener-policy", "cross-origin-opener-policy-report-only"].map(opener);
        let apart = one(headers, "origin-agent-cluster").and_then(|value| crate::fields::item(&value));
        let endpoints =
            one(headers, "reporting-endpoints").and_then(|value| crate::fields::dictionary(&value));
        let endpoints = endpoints.unwrap_or_default().into_iter();
        Self {
            own: Some(own),
            referrer: one(headers, "referrer-policy")
                .and_then(|value| ReferrerPolicy::from_header(&value))
                .unwrap_or_default(),
            openers: Openers::from_headers(
                openers.each_ref().map(Option::as_deref),
                [asked.0, embedder_reported.0],
            ),
            embedder: asked,
            starts_at_top: starts_at_top(one(headers, "document-policy").as_deref()),
            is_apart: apart.is_some_and(|field| matches!(field.item, Item::Boolean(true))),
            embedder_reported,
            permissions: permissions("permissions-policy"),
            permissions_reported: permissions("permissions-policy-report-only"),
            is_encrypted: url.scheme() == "https",
            is_nameless: false,
            space: Space::default(),
            upgraded: place(url).filter(|_| csp.iter().any(Policy::upgrades)).into_iter().collect(),
            integrity: [("integrity-policy", false), ("integrity-policy-report-only", true)]
                .into_iter()
                .filter_map(|(name, reports_only)| IntegrityPolicy::parse(&one(headers, name)?, reports_only))
                .collect(),
            upgrades: csp.iter().any(Policy::upgrades),
            csp,
            status,
            picture: one(headers, "content-type")
                .map(|kind| kind.trim().to_ascii_lowercase())
                .filter(|kind| kind.starts_with("image/") && !kind.starts_with("image/svg"))
                .map(|_| url.clone()),
            endpoints: endpoints
                .filter_map(|(n, field)| Some((n, field.item.string()?.to_owned())))
                .collect(),
        }
    }
}

impl Policies {
    pub fn from_response(url: &Url, status: u16, headers: &[(String, String)]) -> Self {
        let state = State::from_response(url, status, headers);
        Self { state: Mutex::new(state), ..Self::default() }
    }

    pub(crate) fn with(state: State) -> Self {
        Self { state: Mutex::new(state), ..Self::default() }
    }

    /// Those of a document without an address of its own, which starts with
    /// what its creator has now.
    pub fn inherit(&self) -> Self {
        let mut state = self.state().clone();
        // These depend on where a document is, and not on who made it.
        state.permissions = Permissions::default();
        state.permissions_reported = Permissions::default();
        state.starts_at_top = false;
        Self { state: Mutex::new(state), ..Self::default() }
    }

    /// Whether the document wants to start at the top, and neither at what its
    /// address names nor where the user was before.
    pub fn starts_at_top(&self) -> bool {
        self.state().starts_at_top
    }

    /// A copy that leaves violations in the same place, to try something with.
    pub fn preview(&self) -> Self {
        let (violations, reports) = (self.violations.clone(), self.reports.clone());
        Self { state: Mutex::new(self.state().clone()), violations, reports }
    }

    /// Takes over those of a response that came later than this was needed.
    pub fn replace(&self, other: &Self) {
        *self.state() = other.state().clone();
    }

    /// Adds what counts because of what is around a document.
    pub fn inside(&self, around: &Self) {
        let (is_encrypted, upgrades, upgraded) = {
            let around = around.state();
            (around.is_encrypted, around.upgrades, around.upgraded.clone())
        };
        let mut state = self.state();
        state.upgraded.extend(upgraded);
        state.is_encrypted |= is_encrypted;
        state.upgrades |= upgrades;
    }

    /// Takes note of the address of whoever has these policies. Those with
    /// `srcdoc` act for what is around them.
    pub fn set_address(&self, url: &Url) {
        let mut state = self.state();
        if url.path() != "srcdoc" || url.scheme() != "about" {
            state.is_nameless = !matches!(url.scheme(), "http" | "https");
        }
        if url.scheme() == "data" {
            state.own = None;
        }
    }

    /// Whether requests tell nothing about where they come from:
    /// <https://w3c.github.io/webappsec-referrer-policy/#determine-requests-referrer>
    pub fn is_nameless(&self) -> bool {
        self.state().is_nameless
    }

    pub(crate) fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    // From the markup.

    pub fn add_meta(&self, content: &str, url: &Url) {
        let mut state = self.state();
        let own = state.own.clone().unwrap_or_else(|| url.origin());
        if let Some(policy) = Policy::from_meta(content, own) {
            if policy.upgrades() {
                state.upgrades = true;
                state.upgraded.extend(place(url));
            }
            state.csp.push(policy);
        }
    }

    pub fn set_referrer(&self, policy: ReferrerPolicy) {
        self.state().referrer = policy;
    }

    // What they say.

    pub fn referrer(&self) -> ReferrerPolicy {
        self.state().referrer
    }

    pub fn embedder(&self) -> Embedder {
        self.state().embedder.0
    }

    /// <https://html.spec.whatwg.org/multipage/browsers.html#origin-keyed-agent-clusters>
    pub fn wants_own_agents(&self) -> bool {
        self.state().is_apart
    }

    pub fn opener(&self) -> Opener {
        self.state().openers.enforced.0
    }

    /// The same with what it asks to hear about.
    pub fn openers(&self) -> Openers {
        self.state().openers.clone()
    }

    /// From where in the network it comes, which is how far it can reach.
    pub fn space(&self) -> Space {
        self.state().space
    }

    pub fn set_space(&self, space: Space) {
        self.state().space = space;
    }

    /// Lets the empty document of a new window have those of who opened it.
    pub fn set_openers(&self, openers: Openers) {
        self.state().openers = openers;
    }

    pub fn is_encrypted(&self) -> bool {
        self.state().is_encrypted
    }

    /// Whether pages at an address are to be encrypted.
    pub fn upgrades_pages(&self, url: &Url) -> bool {
        place(url).is_some_and(|place| self.state().upgraded.contains(&place))
    }

    pub fn status(&self) -> u16 {
        self.state().status
    }

    pub fn endpoint(&self, name: &str) -> Option<String> {
        self.state().endpoints.iter().find(|(known, _)| known == name).map(|(_, url)| url.clone())
    }

    pub fn has_csp(&self) -> bool {
        !self.state().csp.is_empty()
    }

    /// Whether the response itself had a policy.
    pub fn has_header_csp(&self) -> bool {
        self.state().csp.iter().any(Policy::is_from_response)
    }

    pub fn sandbox(&self) -> Sandbox {
        self.state().csp.iter().filter_map(Policy::sandbox).fold(Sandbox::OPEN, Sandbox::and)
    }

    // Asking.

    /// Asks every policy. Returns whether all agree, and what those say that
    /// do not.
    fn ask(&self, check: impl Fn(&Policy) -> Option<Violation>) -> (bool, Vec<Violation>) {
        let found: Vec<Violation> = self.state().csp.iter().filter_map(check).collect();
        (found.iter().all(|violation| violation.reports_only), found)
    }

    /// The same, and leaves the violations for the document to hear about.
    fn decide(&self, cause: Option<&Cause>, check: impl Fn(&Policy) -> Option<Violation>) -> bool {
        let (is_allowed, mut found) = self.ask(check);
        for violation in &mut found {
            violation.cause = cause.cloned().unwrap_or_default();
        }
        let mut violations = lock(&self.violations);
        let room = MAX_VIOLATIONS.saturating_sub(violations.len());
        violations.extend(found.into_iter().take(room).map(|violation| (Instant::now(), violation)));
        is_allowed
    }

    /// Whether this is the picture that the document is there to show.
    fn is_shown(&self, load: &Load) -> bool {
        let upto = |url: &Url| url[..Position::AfterQuery].to_owned();
        load.destination == Destination::Image
            && self.state().picture.as_ref().is_some_and(|own| upto(own) == upto(load.url))
    }

    /// Whether this is how we lay out a picture.
    fn is_layout(&self, kind: Inline) -> bool {
        kind == Inline::Style && self.state().picture.is_some()
    }

    /// Whether something may be loaded.
    pub fn allows_load(&self, load: &Load) -> bool {
        self.is_shown(load)
            || self
                .decide(load.cause, |policy| if policy.reports_only { None } else { policy.check_load(load) })
    }

    /// Asks those policies that only report, which want to know about
    /// addresses before anything makes them safer.
    pub fn report_load(&self, load: &Load) {
        if self.is_shown(load) {
            return;
        }
        self.decide(load.cause, |policy| if policy.reports_only { policy.check_load(load) } else { None });
    }

    /// The same without telling anyone.
    pub fn would_allow_load(&self, load: &Load) -> bool {
        self.is_shown(load) || self.ask(|policy| policy.check_load(load)).0
    }

    pub fn allows_form(&self, first_url: &Url, url: &Url, was_redirected: bool) -> bool {
        self.decide(None, |policy| policy.check_form(first_url, url, was_redirected))
    }

    pub fn allows_base(&self, base: &Url) -> bool {
        self.decide(None, |policy| policy.check_base(base))
    }

    pub fn would_allow_base(&self, base: &Url) -> bool {
        self.ask(|policy| policy.check_base(base)).0
    }

    /// Whether what is in the document itself may run or apply.
    pub fn allows_inline(&self, kind: Inline, nonce: &str, text: &str, cause: &Cause) -> bool {
        self.is_layout(kind) || self.decide(Some(cause), |policy| policy.check_inline(kind, nonce, text))
    }

    /// The same without telling anyone.
    pub fn would_allow_inline(&self, kind: Inline, nonce: &str, text: &str) -> bool {
        self.is_layout(kind) || self.ask(|policy| policy.check_inline(kind, nonce, text)).0
    }

    /// Whether text may become code, after trusted types had their say.
    pub fn allows_eval(&self, text: &str, cause: &Cause) -> bool {
        let is_trusted = self.state().csp.iter().any(|p| !p.reports_only && p.requires_trusted_types());
        self.decide(Some(cause), |policy| policy.check_eval(text, is_trusted))
    }

    pub fn allows_wasm(&self, cause: &Cause) -> bool {
        self.decide(Some(cause), Policy::check_wasm)
    }

    pub fn allows_webrtc(&self, cause: &Cause) -> bool {
        self.decide(Some(cause), Policy::check_webrtc)
    }

    pub fn allows_object(&self, document: &Url, cause: &Cause) -> bool {
        self.decide(Some(cause), |policy| policy.check_object(document))
    }

    pub fn requires_trusted_types(&self) -> bool {
        self.state().csp.iter().any(Policy::requires_trusted_types)
    }

    pub fn allows_sink(&self, sink: &str, text: &str, cause: &Cause) -> bool {
        self.decide(Some(cause), |policy| policy.check_sink(sink, text))
    }

    pub fn allows_policy_name(&self, name: &str, is_known: bool, cause: &Cause) -> bool {
        self.decide(Some(cause), |policy| policy.check_policy_name(name, is_known))
    }

    /// Whether the document may be inside of others. `None` if it does not say.
    pub fn allows_ancestors(&self, url: &Url, ancestors: &[Origin]) -> Option<bool> {
        let says = self.state().csp.iter().any(Policy::has_ancestors);
        let is_allowed = self.decide(None, |policy| policy.check_ancestors(url, ancestors));
        says.then_some(is_allowed)
    }

    /// What was not allowed since this was last asked.
    pub fn violations(&self) -> Vec<Violation> {
        self.timed_violations().into_iter().map(|(_, violation)| violation).collect()
    }

    /// The same, with when each happened.
    pub fn timed_violations(&self) -> Vec<(Instant, Violation)> {
        std::mem::take(&mut *lock(&self.violations))
    }

    /// Takes over what a copy of these has to say, once it is known why.
    pub fn hear(&self, other: &Self, cause: &Cause) {
        let because = |violation| Violation { cause: cause.clone(), ..violation };
        let because = |(at, violation)| (at, because(violation));
        lock(&self.violations).extend(other.timed_violations().into_iter().map(because));
        self.report(other.reports());
    }

    // Other policies.

    fn report(&self, new: impl IntoIterator<Item = Report>) {
        let mut reports = lock(&self.reports);
        let room = MAX_VIOLATIONS.saturating_sub(reports.len());
        reports.extend(new.into_iter().take(room));
    }

    /// What else was not allowed since this was last asked.
    pub fn reports(&self) -> Vec<Report> {
        std::mem::take(&mut *lock(&self.reports))
    }

    /// What to tell servers that want to know the scripts of the document. The
    /// content is only given if the document could read it.
    pub fn script_hashes(&self, url: &Url, content: Option<&[u8]>) -> Vec<Report> {
        let wanted: Vec<_> = {
            let state = self.state();
            let wanted = state.csp.iter().filter_map(Policy::wanted_hashes);
            wanted.filter(|(_, name)| state.endpoints.iter().any(|(known, _)| known == name)).collect()
        };
        let report = |(algorithm, endpoint): (Algorithm, String)| {
            let hash = |data| format!("{}-{}", algorithm.name(), base64::encode(&algorithm.hash(data)));
            let entries = vec![
                ("documentURL", Entry::Document),
                ("subresourceURL", Entry::Text(crate::reported(url))),
                ("hash", Entry::Text(content.map(hash).unwrap_or_default())),
                ("type", Entry::Text("subresource".to_owned())),
                ("destination", Entry::Text(Destination::Script.name().to_owned())),
            ];
            Report::new("csp-hash", vec![endpoint], entries)
        };
        wanted.into_iter().map(report).collect()
    }

    /// What was not allowed since the last time, to tell whoever has the original
    /// of this copy with [`Policies::note`].
    pub fn noted(&self) -> Option<(Vec<Violation>, Vec<Report>)> {
        let all = (self.violations(), self.reports());
        (!all.0.is_empty() || !all.1.is_empty()).then_some(all)
    }

    /// Notes what a copy did not allow.
    pub fn note(&self, (violations, reports): (Vec<Violation>, Vec<Report>)) {
        let now = Instant::now();
        lock(&self.violations).extend(violations.into_iter().map(|violation| (now, violation)));
        self.report(reports);
    }

    /// Whether something may be loaded even if it is not what it should be:
    /// <https://w3c.github.io/webappsec-subresource-integrity/#should-request-be-blocked-by-integrity-policy>
    pub fn allows_unchecked(&self, url: &Url, destination: Destination) -> bool {
        let found: Vec<_> = self.state().integrity.iter().map(|p| p.check(url, destination)).collect();
        let is_allowed = found.iter().all(|(is_allowed, _)| *is_allowed);
        self.report(found.into_iter().filter_map(|(_, report)| report));
        is_allowed
    }

    // What others allow.

    /// Whether an answer may be used even though it cannot be read:
    /// <https://fetch.spec.whatwg.org/#cross-origin-resource-policy-check>
    pub fn allows_resource(&self, resource: &Resource) -> bool {
        if !resource.is_for(Embedder::UnsafeNone) {
            return false;
        }
        let entries = [("destination", Entry::Text(resource.destination.name().to_owned()))];
        self.embeds("corp", resource.url, &entries, |embedder| resource.is_for(embedder))
    }

    /// Whether a document with other policies may be inside of this one:
    /// <https://html.spec.whatwg.org/multipage/browsers.html#check-a-navigation-response's-adherence-to-its-embedder-policy>
    pub fn allows_inside(&self, inner: &Self, url: &Url, destination: Destination) -> bool {
        let inner = inner.embedder();
        let entries = [("destination", Entry::Text(destination.name().to_owned()))];
        self.embeds("navigation", url, &entries, |own| inner.is_strict() || !own.is_strict())
    }

    /// Whether a worker with other policies may be started:
    /// <https://html.spec.whatwg.org/multipage/browsers.html#check-a-global-object's-embedder-policy>
    pub fn allows_worker(&self, worker: &Self, url: &Url) -> bool {
        let worker = worker.embedder();
        self.embeds("worker initialization", url, &[], |own| worker.is_strict() || !own.is_strict())
    }

    /// Asks both embedder policies, and leaves reports.
    fn embeds(
        &self,
        kind: &str,
        url: &Url,
        more: &[(&'static str, Entry)],
        allows: impl Fn(Embedder) -> bool,
    ) -> bool {
        let (enforced, reported) = {
            let state = self.state();
            (state.embedder.clone(), state.embedder_reported.clone())
        };
        let report = |endpoint: Option<String>, disposition: &str| {
            let mut entries = vec![
                ("type", Entry::Text(kind.to_owned())),
                ("blockedURL", Entry::Text(crate::without_secrets(url))),
                ("disposition", Entry::Text(disposition.to_owned())),
            ];
            entries.extend_from_slice(more);
            self.report([Report::new("coep", endpoint.into_iter().collect(), entries)]);
        };
        if !allows(reported.0) {
            report(reported.1, "reporting");
        }
        let is_allowed = allows(enforced.0);
        if !is_allowed {
            report(enforced.1, "enforce");
        }
        is_allowed
    }

    // Powerful features.

    /// Takes note of the origin of a document, and of what it is in.
    pub fn enter(&self, own: &Origin, frame: Option<Frame>) {
        let around = frame.map(|frame| (frame.around.state().permissions.clone(), frame));
        let container = around.as_ref().map(|(around, frame)| Container {
            around,
            allow: frame.allow,
            target: Some(frame.target.clone()),
        });
        let mut state = self.state();
        state.permissions.enter(own.clone(), container.as_ref());
        state.permissions_reported.enter(own.clone(), container.as_ref());
    }

    /// The origin of the document. It is only known once it is shown.
    pub fn origin(&self) -> Origin {
        self.state().permissions.origin().clone()
    }

    /// Forgets about embedders, as only safe pages can count on them.
    pub fn trust_all(&self) {
        let mut state = self.state();
        (state.embedder, state.embedder_reported) = Default::default();
    }

    /// Whether a document of some origin could use a feature here.
    pub fn permits(&self, feature: Feature, origin: Option<&Origin>) -> bool {
        let state = self.state();
        let permissions = &state.permissions;
        origin.map_or_else(|| permissions.allows_own(feature), |origin| permissions.allows(feature, origin))
    }

    /// The origins that may use a feature, as scripts see them.
    pub fn permitted(&self, feature: Feature) -> Vec<String> {
        self.state().permissions.allowlist(feature)
    }

    /// Whether a document may use a feature now, which it hears about if not:
    /// <https://w3c.github.io/webappsec-permissions-policy/#algo-report-permissions-policy-violation>
    pub fn may_use(&self, feature: Feature, cause: &Cause) -> bool {
        let (enforced, reported) = {
            let state = self.state();
            (state.permissions.clone(), state.permissions_reported.clone())
        };
        let ask = |permissions: &Permissions, disposition: &str| {
            let is_allowed = permissions.allows_own(feature);
            if !is_allowed {
                let endpoints = permissions.endpoint(feature).map(str::to_owned).into_iter().collect();
                let entries = vec![
                    ("featureId", Entry::Text(feature.name().to_owned())),
                    ("sourceFile", Entry::Text(cause.file.clone())),
                    ("lineNumber", Entry::Number(cause.line.into())),
                    ("columnNumber", Entry::Number(cause.column.into())),
                    ("disposition", Entry::Text(disposition.to_owned())),
                ];
                self.report([Report::new("permissions-policy-violation", endpoints, entries)]);
            }
            is_allowed
        };
        let is_allowed = ask(&enforced, "enforce");
        if is_allowed {
            ask(&reported, "report");
        }
        is_allowed
    }

    // Requests without encryption.

    /// Encrypts a request that should be:
    /// <https://w3c.github.io/webappsec-upgrade-insecure-requests/#upgrade-request>,
    /// <https://w3c.github.io/webappsec-mixed-content/#upgrade-algorithm>
    pub fn upgrade(&self, url: &mut Url, destination: Destination, is_from_set: bool) {
        let (upgrades, is_encrypted) = {
            let state = self.state();
            (state.upgrades, state.is_encrypted)
        };
        let is_media = matches!(destination, Destination::Image | Destination::Audio | Destination::Video);
        let is_name = matches!(url.host(), Some(url::Host::Domain(_)));
        let is_mixed = is_encrypted && is_media && !is_from_set && is_name && !is_trustworthy(url);
        if upgrades || is_mixed {
            match url.scheme() {
                "http" => _ = url.set_scheme("https"),
                "ws" => _ = url.set_scheme("wss"),
                _ => {}
            }
        }
    }

    /// Whether something would make a page less safe than its address says:
    /// <https://w3c.github.io/webappsec-mixed-content/#should-block-fetch>
    pub fn is_mixed(&self, url: &Url) -> bool {
        self.is_encrypted() && !is_trustworthy(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policies(url: &str, headers: &[(&str, &str)]) -> Policies {
        let headers: Vec<_> = headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect();
        Policies::from_response(&Url::parse(url).unwrap(), 200, &headers)
    }

    #[test]
    fn hashes_of_scripts_go_to_those_who_ask() {
        let url = Url::parse("https://a.example/a.js?q#f").unwrap();
        let told = |header: &str, policy: &str, content: Option<&[u8]>| {
            let headers = [("Reporting-Endpoints", "e=\"/e\""), (header, policy)];
            let reports = policies("https://own.example/", &headers).script_hashes(&url, content);
            let text = |report: &Report, key: &str| {
                let entry =
                    report.entries.iter().find(|(name, _)| name == key).map(|(_, entry)| entry.clone());
                if let Some(Entry::Text(text)) = entry { text } else { panic!("no {key}") }
            };
            let line = |r: &Report| format!("{} {} {}", r.kind, text(r, "subresourceURL"), text(r, "hash"));
            reports.iter().map(line).collect::<Vec<_>>()
        };
        let (enforced, reported) = ("Content-Security-Policy", "Content-Security-Policy-Report-Only");
        let known = "csp-hash https://a.example/a.js?q sha256-ypeBEsobvcr6wjGzmiPcTaeG7/gUfE5yuYB3ha/uSLs=";
        for header in [enforced, reported] {
            for name in ["default-src", "script-src", "script-src-elem"] {
                let policy = format!("{name} 'self' 'Report-SHA256'; report-to e");
                assert_eq!(told(header, &policy, Some(b"a")), [known], "{header}: {policy}");
            }
        }
        // Nothing tells what is in a script that the page cannot read.
        let policy = "script-src 'report-sha256'; report-to e";
        assert_eq!(told(enforced, policy, None), ["csp-hash https://a.example/a.js?q "]);
        let strongest = told(enforced, "script-src 'report-sha256' 'report-sha512'; report-to e", Some(b"a"));
        assert!(strongest.len() == 1 && strongest[0].contains(" sha512-"), "{strongest:?}");
        let both = "script-src 'report-sha256'; report-to e, script-src 'report-sha384'; report-to e";
        assert_eq!(told(enforced, both, Some(b"a")).len(), 2);
        for policy in [
            "script-src 'self'; report-to e",
            "script-src 'report-sha256'",
            "script-src 'report-sha256'; report-to other",
            "script-src 'report-sha256'; script-src-elem 'self'; report-to e",
            "style-src 'report-sha256'; report-to e",
        ] {
            assert!(told(enforced, policy, Some(b"a")).is_empty(), "{policy}");
        }
    }

    #[test]
    fn asking_for_hashes_allows_nothing() {
        let headers = [("Content-Security-Policy", "script-src 'report-sha256'; report-to e")];
        let policies = policies("https://own.example/", &headers);
        let url = Url::parse("https://own.example/a.js").unwrap();
        let load = Load {
            url: &url,
            first_url: &url,
            was_redirected: false,
            destination: Destination::Script,
            nonce: "",
            integrity: "",
            is_from_parser: false,
            is_prefetch: false,
            cause: None,
        };
        assert!(!policies.allows_load(&load));
        assert!(!policies.would_allow_inline(Inline::Script, "", "a"));
    }

    #[test]
    fn documents_can_ask_for_their_own_agents() {
        for (value, expected) in
            [("?1", true), ("?1;x=1", true), ("?0", false), ("1", false), ("?1, ?1", false)]
        {
            let policies = policies("https://own.example/", &[("Origin-Agent-Cluster", value)]);
            assert_eq!(policies.wants_own_agents(), expected, "{value}");
        }
    }

    #[test]
    fn all_policies_have_to_agree() {
        let headers = [
            ("Content-Security-Policy", "img-src *, img-src https://a.example"),
            ("content-security-policy-report-only", "img-src 'none'"),
        ];
        let policies = policies("https://own.example/", &headers);
        let ask = |url: &str| {
            let url = Url::parse(url).unwrap();
            let load = Load {
                url: &url,
                first_url: &url,
                was_redirected: false,
                destination: Destination::Image,
                nonce: "",
                integrity: "",
                is_from_parser: false,
                is_prefetch: false,
                cause: None,
            };
            policies.report_load(&load);
            policies.allows_load(&load)
        };
        assert!(ask("https://a.example/"));
        assert_eq!(policies.violations().len(), 1);
        assert!(!ask("https://b.example/"));
        let found = policies.violations();
        assert_eq!(found.iter().map(|v| v.reports_only).collect::<Vec<_>>(), [true, false]);
        assert_eq!(found[1].policy, "img-src https://a.example");
        // A copy of its own does not report to the original.
        assert!(
            !policies.inherit().allows_base(&Url::parse("https://b.example/").unwrap())
                || policies.violations().is_empty()
        );
    }

    #[test]
    fn pictures_show_themselves_and_nothing_else() {
        let ask = |kind: &str, url: &str, destination| {
            let headers = [("Content-Security-Policy", "default-src 'none'"), ("Content-Type", kind)];
            let policies = policies("https://own.example/a.png#x", &headers);
            let url = Url::parse(url).unwrap();
            let load = Load {
                url: &url,
                first_url: &url,
                was_redirected: false,
                destination,
                nonce: "",
                integrity: "",
                is_from_parser: true,
                is_prefetch: false,
                cause: None,
            };
            [policies.allows_load(&load), policies.would_allow_inline(Inline::Style, "", "a{}")]
        };
        let own = "https://own.example/a.png";
        assert_eq!(ask("image/png", own, Destination::Image), [true, true]);
        assert_eq!(ask("image/png", own, Destination::Empty), [false, true]);
        assert_eq!(ask("image/png", "https://own.example/b.png", Destination::Image), [false, true]);
        assert_eq!(ask("image/svg+xml", own, Destination::Image), [false, false]);
        assert_eq!(ask("text/html", own, Destination::Image), [false, false]);
    }

    #[test]
    fn encrypted_pages_stay_so() {
        let page = policies("https://own.example/", &[]);
        let upgraded = |policies: &Policies, url: &str, destination| {
            let mut url = Url::parse(url).unwrap();
            policies.upgrade(&mut url, destination, false);
            url.scheme().to_owned()
        };
        assert_eq!(upgraded(&page, "http://a.example/", Destination::Image), "https");
        assert_eq!(upgraded(&page, "http://a.example/", Destination::Script), "http");
        assert_eq!(upgraded(&page, "http://1.2.3.4/", Destination::Image), "http");
        assert!(page.is_mixed(&Url::parse("http://a.example/").unwrap()));
        assert!(!page.is_mixed(&Url::parse("http://localhost/").unwrap()));
        let plain = policies("http://own.example/", &[]);
        assert!(!plain.is_mixed(&Url::parse("http://a.example/").unwrap()));
        plain.inside(&page);
        assert!(plain.is_mixed(&Url::parse("http://a.example/").unwrap()));
        let upgrading =
            policies("http://o.example/", &[("content-security-policy", "upgrade-insecure-requests")]);
        assert_eq!(upgraded(&upgrading, "ws://a.example/", Destination::Empty), "wss");
    }
}
