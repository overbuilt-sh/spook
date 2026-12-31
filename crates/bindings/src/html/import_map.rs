//! <https://html.spec.whatwg.org/multipage/webappapis.html#import-maps>

use crate::webidl::Cx;
use spook_js::{JsResult, ObjectId, Value};
use std::collections::{BTreeMap, HashSet};
use url::Url;

/// Where names lead. Of two that fit, the longer one counts, which is the later
/// one. Those that lead nowhere block what they fit.
type Specifiers = BTreeMap<String, Option<Url>>;

#[derive(Default)]
pub struct ImportMap {
    imports: Specifiers,
    scopes: BTreeMap<String, Specifiers>,
    /// Hashes by address.
    integrity: BTreeMap<String, String>,
    resolved: HashSet<Resolved>,
}

/// What was asked for once, and has to stay what it was then.
#[derive(PartialEq, Eq, Hash)]
struct Resolved {
    referrer: String,
    name: String,
    fits_prefixes: bool,
}

impl Resolved {
    /// Whether an entry for `key` says something about this.
    fn is_met_by(&self, key: &str) -> bool {
        key == self.name || (self.fits_prefixes && is_folder_of(key, &self.name))
    }
}

fn is_folder_of(key: &str, name: &str) -> bool {
    key.ends_with('/') && name.starts_with(key)
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-url-like-module-specifier>
fn like_url(text: &str, base: Option<&Url>) -> Option<Url> {
    if ["/", "./", "../"].iter().any(|start| text.starts_with(start)) {
        base?.join(text).ok()
    } else {
        Url::parse(text).ok()
    }
}

impl ImportMap {
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#resolve-a-module-specifier>
    pub fn resolve(&mut self, specifier: &str, referrer: &str) -> Result<String, String> {
        let url = like_url(specifier, Url::parse(referrer).ok().as_ref());
        let name = url.as_ref().map_or(specifier, Url::as_str);
        // Addresses such as `data:` have no folders.
        let fits_prefixes = url.as_ref().is_none_or(Url::is_special);
        let scopes = self.scopes.iter().rev();
        let scopes = scopes.filter(|(scope, _)| *scope == referrer || is_folder_of(scope, referrer));
        let mut found = None;
        for list in scopes.map(|(_, list)| list).chain([&self.imports]) {
            found = find(list, name, fits_prefixes)
                .ok_or_else(|| format!("The import map blocks '{specifier}'"))?;
            if found.is_some() {
                break;
            }
        }
        let address = match (found, &url) {
            (Some(address), _) => address,
            (None, Some(url)) => url.to_string(),
            (None, None) => return Err(format!("Cannot resolve the module specifier '{specifier}'")),
        };
        let name = name.to_owned();
        self.resolved.insert(Resolved { referrer: referrer.to_owned(), name, fits_prefixes });
        Ok(address)
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata>
    pub fn integrity_of(&self, address: &str) -> String {
        self.integrity.get(address).cloned().unwrap_or_default()
    }

    /// Takes what another map adds, but nothing that would change what this one
    /// says, or what was resolved before:
    /// <https://html.spec.whatwg.org/multipage/webappapis.html#merge-existing-and-new-import-maps>
    pub fn merge(&mut self, mut new: Self) {
        for (scope, list) in &mut new.scopes {
            for past in &self.resolved {
                if *scope == past.referrer || is_folder_of(scope, &past.referrer) {
                    list.retain(|key, _| !past.is_met_by(key));
                }
            }
        }
        for past in &self.resolved {
            new.imports.retain(|key, _| !past.is_met_by(key));
        }
        for (scope, list) in new.scopes {
            add(self.scopes.entry(scope).or_default(), list);
        }
        add(&mut self.imports, new.imports);
        add(&mut self.integrity, new.integrity);
    }

    /// <https://html.spec.whatwg.org/multipage/webappapis.html#parse-an-import-map-string>
    pub fn read(cx: &mut Cx, map: ObjectId, base: &Url) -> JsResult<Self> {
        let mut new = Self::default();
        if let Some(Value::Object(object)) = cx.member(Some(map), "imports")? {
            new.imports = specifiers(cx, object, base)?;
        }
        if let Some(Value::Object(object)) = cx.member(Some(map), "scopes")? {
            for (scope, value) in entries(cx, object)? {
                if let (Ok(scope), Value::Object(object)) = (base.join(&scope), value) {
                    new.scopes.insert(scope.into(), specifiers(cx, object, base)?);
                }
            }
        }
        if let Some(Value::Object(object)) = cx.member(Some(map), "integrity")? {
            for (address, value) in entries(cx, object)? {
                if let (Some(address), Value::String(_)) = (like_url(&address, Some(base)), value) {
                    new.integrity.insert(address.into(), cx.text(value)?);
                }
            }
        }
        Ok(new)
    }
}

fn add<T>(old: &mut BTreeMap<String, T>, new: BTreeMap<String, T>) {
    for (key, value) in new {
        old.entry(key).or_insert(value);
    }
}

/// Returns nothing if `name` is blocked, and `Some(None)` if no entry is for it:
/// <https://html.spec.whatwg.org/multipage/webappapis.html#resolving-an-imports-match>
fn find(list: &Specifiers, name: &str, fits_prefixes: bool) -> Option<Option<String>> {
    for (key, target) in list.iter().rev() {
        if key == name {
            return target.as_ref().map(|target| Some(target.to_string()));
        }
        if fits_prefixes && is_folder_of(key, name) {
            let target = target.as_ref()?;
            let joined = target.join(&name[key.len()..]).ok()?;
            return joined.as_str().starts_with(target.as_str()).then(|| Some(joined.into()));
        }
    }
    Some(None)
}

fn entries(cx: &mut Cx, object: ObjectId) -> JsResult<Vec<(String, Value)>> {
    let keys = cx.vm.own_keys(object)?;
    keys.into_iter().map(|key| Ok((cx.vm.key_name(key).to_string(), cx.vm.get(object, key)?))).collect()
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#sorting-and-normalizing-a-module-specifier-map>
fn specifiers(cx: &mut Cx, object: ObjectId, base: &Url) -> JsResult<Specifiers> {
    let mut list = Specifiers::new();
    for (key, value) in entries(cx, object)? {
        if key.is_empty() {
            continue;
        }
        let target = match value {
            Value::String(_) => like_url(&cx.text(value)?, Some(base)),
            _ => None,
        };
        // Folders only lead to folders.
        let target = target.filter(|target| !key.ends_with('/') || target.as_str().ends_with('/'));
        // Of two that are the same address, the last one counts.
        list.insert(like_url(&key, Some(base)).map_or(key, String::from), target);
    }
    Ok(list)
}
