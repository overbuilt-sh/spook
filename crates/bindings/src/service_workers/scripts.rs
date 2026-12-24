//! Loading the scripts of service workers, and finding out whether they changed.

use super::lifecycle::{Effect, Failure, Loaded, Script, Spot, ViaCache};
use super::{ServiceWorkers, Setting, policies_of};
use crate::embedder::{CacheMode, Credentials, Destination, Mode, Request, Response, ResponseKind};
use crate::fetch::response::answer;
use spook_net::is_javascript;
use spook_net::policies::Destination::ServiceWorker;
use spook_net::{Control, Redirect};
use spook_storage::Answer;
use std::collections::BTreeMap;
use std::sync::Arc;
use url::Url;

/// What a check of a worker has to find out.
struct Check {
    all: Arc<ServiceWorkers>,
    setting: Setting,
    spot: Spot,
    is_module: bool,
    via_cache: ViaCache,
    /// The worker that is there already.
    known: Option<Script>,
}

/// What the scripts that a worker imports are like now.
#[derive(Default)]
struct Seen {
    /// Those that are missing have no answer.
    scripts: Vec<(String, Option<Answer>)>,
    is_new: bool,
}

/// <https://w3c.github.io/ServiceWorker/#update-algorithm>
pub fn load(all: Arc<ServiceWorkers>, load: Effect, setting: Setting) {
    let Effect::Load { spot, script, from, is_module, via_cache, known } = load else { return };
    let known = known.and_then(|known| Some(all.inside().life.workers.get(&known)?.script.clone()));
    let mut request = Request::get(script.clone(), from.clone().unwrap_or_else(|| script.clone()));
    request.referrer = from;
    request.mode = Mode::SameOrigin;
    // Modules do without cookies.
    request.credentials = if is_module { Credentials::Omit } else { Credentials::SameOrigin };
    request.destination = ServiceWorker;
    request.redirect = Redirect::Manual;
    if via_cache != ViaCache::All {
        request.cache = CacheMode::NoCache;
    }
    request.headers.push(("Service-Worker".to_owned(), "script".to_owned()));
    let loader = setting.home.loader.clone();
    let check = Check { all, setting, spot, is_module, via_cache, known };
    sign(&mut request, &check.setting);
    loader.load(request, Box::new(move |result| check.main_arrived(script, result)));
}

/// Workers answer to their own policies, and not to those of a page.
pub fn sign(request: &mut Request, setting: &Setting) {
    request.place = Some(setting.place.clone());
    request.policies.get_or_insert_default().set_space(setting.space);
    request.controller = Control::Nobody;
}

/// Whether this can be a script, and why not.
pub fn check(result: Result<Response, String>) -> Result<Answer, Failure> {
    let response = result.map_err(|_| Failure::Broken)?;
    if response.kind == ResponseKind::OpaqueRedirect {
        return Err(Failure::Redirected);
    }
    if !response.is_ok() {
        return Err(Failure::Broken);
    }
    if !is_javascript(&response.mime_type()) {
        return Err(Failure::Security);
    }
    Ok(answer(response, "GET"))
}

/// The path that everything a script may control has to begin with.
fn most(script: &Url, allowed: Option<&str>) -> Option<String> {
    let most = script.join(allowed.unwrap_or("./")).ok()?;
    (most.origin() == script.origin()).then(|| most.path().to_owned())
}

impl Check {
    fn finish(self, result: Result<Loaded, Failure>) {
        self.all.change(|inside| inside.life.loaded(&self.spot, result));
        self.all.checked(&self.spot.0);
    }

    fn main_arrived(self, script: Url, result: Result<Response, String>) {
        if result.as_ref().is_ok_and(|response| !response.times.is_cached) {
            self.all.change(|inside| inside.life.checked(&self.spot));
        }
        let answer = match check(result) {
            Ok(answer) => answer,
            Err(failure) => return self.finish(Err(failure)),
        };
        let allowed =
            answer.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("service-worker-allowed"));
        let most = most(&script, allowed.map(|(_, value)| value.as_str()));
        let scope = Url::parse(&self.spot.1);
        if !most.is_some_and(|most| scope.is_ok_and(|scope| scope.path().starts_with(&most))) {
            return self.finish(Err(Failure::Security));
        }
        let is_same = |known: &Script| {
            let body = |answer: &Answer| answer.body.clone().unwrap_or_default();
            known.url == script
                && known.is_module == self.is_module
                && known.resources.get(script.as_str()).is_some_and(|old| body(old) == body(&answer))
        };
        let imported: Vec<(String, Answer)> = match self.known.as_ref().filter(|known| is_same(known)) {
            Some(known) => {
                let others = known.resources.iter().filter(|(address, _)| *address != script.as_str());
                others.map(|(address, answer)| (address.clone(), answer.clone())).collect()
            }
            None => return self.changed(script, answer, Seen::default()),
        };
        self.compare(script, answer, imported, Seen::default());
    }

    /// Looks at one script after another that the main one imported.
    fn compare(self, script: Url, main: Answer, mut left: Vec<(String, Answer)>, mut seen: Seen) {
        let Some((address, old)) = left.pop() else {
            return match seen.is_new {
                true => self.changed(script, main, seen),
                false => self.finish(Ok(Loaded::Unchanged)),
            };
        };
        let Ok(url) = Url::parse(&address) else { return self.compare(script, main, left, seen) };
        let mut request = Request::get(url, script.clone());
        request.destination = Destination::Script;
        if self.via_cache == ViaCache::None {
            request.cache = CacheMode::NoCache;
        }
        if self.is_module {
            request.destination = ServiceWorker;
            request.mode = Mode::Cors;
            request.credentials = Credentials::Omit;
        }
        request.policies = Some(policies_of(&main, self.setting.space));
        sign(&mut request, &self.setting);
        let loader = self.setting.home.loader.clone();
        let done = move |result| {
            // One that is missing now is no reason to replace what works.
            let new = check(result).ok();
            seen.is_new |= new.as_ref().is_some_and(|new| new.body != old.body);
            seen.scripts.push((address, new));
            self.compare(script, main, left, seen);
        };
        loader.load(request, Box::new(done));
    }

    fn changed(self, script: Url, answer: Answer, seen: Seen) {
        let mut resources = BTreeMap::from([(script.to_string(), answer)]);
        let mut checked = BTreeMap::new();
        for (address, answer) in seen.scripts {
            checked.insert(address.clone(), answer.is_some());
            resources.extend(answer.map(|answer| (address, answer)));
        }
        let script = Script { url: script, is_module: self.is_module, resources, checked };
        self.finish(Ok(Loaded::Changed(script)));
    }
}

impl ViaCache {
    pub fn name(self) -> &'static str {
        match self {
            Self::Imports => "imports",
            Self::All => "all",
            Self::None => "none",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_net::policies::Space;

    #[test]
    fn workers_reach_no_further_than_their_pages() {
        let answer = Answer { url: "https://a.example/sw.js".to_owned(), ..Answer::default() };
        for space in Space::ALL {
            assert_eq!(policies_of(&answer, space).space(), space);
            assert_eq!(policies_of(&Answer::default(), space).space(), space);
        }
    }

    #[test]
    fn scripts_control_their_directory() {
        let script = Url::parse("https://a.example/app/sw.js").unwrap();
        let of = |allowed| most(&script, allowed);
        assert_eq!(of(None).as_deref(), Some("/app/"));
        assert_eq!(of(Some("/")).as_deref(), Some("/"));
        assert_eq!(of(Some("../other")).as_deref(), Some("/other"));
        assert_eq!(of(Some("https://b.example/")), None);
    }
}
