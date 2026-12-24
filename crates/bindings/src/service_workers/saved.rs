//! Keeping workers for the next time that the browser starts.

use super::cookies::Subscription;
use super::lifecycle::{Lifecycle, NavigationPreload, Registration, Script, State, ViaCache, Worker};
use super::{Inside, ServiceWorkers, routes};
use spook_net::policies::Space;
use spook_storage::{Installed, Registered};
use std::collections::BTreeMap;
use std::sync::mpsc::channel;
use std::time::{Duration, SystemTime};
use url::Url;

impl ServiceWorkers {
    /// Finds out which workers a storage key had the last time. This waits for the
    /// disk, but only once and only if there are any.
    pub(super) fn look_up(&self, key: &str) {
        if self.inside().known.contains_key(key) {
            return;
        }
        let place = self.stores.workers.origin(key);
        let mut all = Vec::new();
        if !place.is_missing() {
            let (sender, receiver) = channel();
            place.run(move |store| _ = sender.send(store.read()));
            all = receiver.recv().unwrap_or_default();
        }
        let mut inside = self.inside();
        // Someone else may have been faster, or removed them.
        if inside.known.contains_key(key) {
            return;
        }
        // As far as all of them may reach.
        let space = all.iter().map(|own| space_of(own).unwrap_or(Space::Public)).min();
        inside.known.insert(key.to_owned(), space.unwrap_or(Space::Public));
        all.into_iter().for_each(|own| _ = inside.life.restore(key, own));
    }

    /// Stores what changed.
    pub(super) fn save(&self, inside: &mut Inside) {
        let touched = inside.life.take_touched();
        for key in touched.into_iter().filter(|_| self.stores.workers.is_lasting()) {
            let known = inside.known.get(&key).copied();
            let space = inside.settings.get(&key).map(|setting| setting.space).or(known);
            let all = inside.life.installed_of(&key, space.unwrap_or(Space::Public));
            self.stores.workers.origin(&key).run(move |store| store.write(all));
        }
    }
}

fn space_of(own: &Registered) -> Option<Space> {
    let name = own.others.iter().find(|(name, _)| name == "space").map(|(_, value)| value)?;
    Space::ALL.into_iter().find(|space| format!("{space:?}") == *name)
}

impl Lifecycle {
    /// What should be there the next time.
    fn installed_of(&self, key: &str, space: Space) -> Vec<Registered> {
        let registrations = self.of_key(key).into_iter().map(|id| &self.registrations[&id]);
        let all = registrations.map(|own| {
            let mut others = vec![
                ("space".to_owned(), format!("{space:?}")),
                ("updateViaCache".to_owned(), own.via_cache.name().to_owned()),
                ("preloadHeader".to_owned(), own.preload.header.clone()),
                ("preloads".to_owned(), own.preload.is_enabled.to_string()),
            ];
            let checked = own.checked.and_then(|checked| checked.duration_since(SystemTime::UNIX_EPOCH).ok());
            others.extend(checked.map(|checked| ("checked".to_owned(), checked.as_secs().to_string())));
            for wanted in &own.cookies {
                others.push(("cookiesFor".to_owned(), wanted.url.to_string()));
                others.extend(wanted.name.clone().map(|name| ("cookiesNamed".to_owned(), name)));
            }
            let workers = [(own.active, true), (own.waiting, false)];
            let workers = workers.into_iter().filter_map(|(worker, is_active)| {
                let own = self.workers.get(&worker?)?;
                Some(Installed {
                    url: own.script.url.to_string(),
                    is_module: own.script.is_module,
                    is_active,
                    events: own.events.iter().cloned().collect(),
                    routes: routes::write(&own.routes),
                    resources: own.script.resources.clone().into_iter().collect(),
                })
            });
            Registered { scope: own.scope.to_string(), others, workers: workers.collect() }
        });
        all.filter(|own| !own.workers.is_empty()).collect()
    }

    /// Adds a registration from the last time. A worker that waits goes on once
    /// there is a page, see [`Self::wake`].
    fn restore(&mut self, key: &str, own: Registered) -> Option<()> {
        let other = |name: &str| own.others.iter().find(|(known, _)| known == name).map(|(_, v)| v.as_str());
        let scope = Url::parse(&own.scope).ok()?;
        let all = [ViaCache::Imports, ViaCache::All, ViaCache::None];
        let via_cache = all.into_iter().find(|via| Some(via.name()) == other("updateViaCache"));
        let mut preload =
            NavigationPreload { is_enabled: other("preloads") == Some("true"), ..Default::default() };
        if let Some(header) = other("preloadHeader") {
            header.clone_into(&mut preload.header);
        }
        let checked = other("checked").and_then(|seconds| seconds.parse().ok()).map(Duration::from_secs);
        let checked = checked.and_then(|since| SystemTime::UNIX_EPOCH.checked_add(since));
        let id = self.id();
        let mut registration = Registration::new(key.to_owned(), scope, via_cache.unwrap_or_default());
        (registration.preload, registration.checked) = (preload, checked);
        for (name, value) in &own.others {
            match (name.as_str(), registration.cookies.last_mut()) {
                ("cookiesFor", _) => {
                    let url = Url::parse(value).ok()?;
                    registration.cookies.push(Subscription { name: None, url });
                }
                ("cookiesNamed", Some(last)) => last.name = Some(value.clone()),
                _ => {}
            }
        }
        for own in own.workers {
            let url = Url::parse(&own.url).ok()?;
            let script = Script {
                url,
                is_module: own.is_module,
                resources: own.resources.into_iter().collect(),
                checked: BTreeMap::new(),
            };
            if !script.resources.contains_key(script.url.as_str()) {
                continue;
            }
            // Without all of them it would be asked for what it does not expect.
            let Some(routes) = routes::read(own.routes) else { continue };
            let state = if own.is_active { State::Activated } else { State::Installed };
            let worker = self.id();
            let mut made = Worker::new(id, script, state, own.events.into_iter().collect());
            made.routes = routes;
            self.workers.insert(worker, made);
            let place = if own.is_active { &mut registration.active } else { &mut registration.waiting };
            *place = Some(worker);
        }
        if registration.active.or(registration.waiting).is_some() {
            self.add(id, registration);
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_storage::Answer;

    #[test]
    fn what_waited_takes_over_the_next_time() {
        let worker = |name: &str, is_active| {
            let url = format!("https://a.example/{name}");
            let resources = vec![(url.clone(), Answer::default())];
            Installed {
                url,
                is_module: false,
                is_active,
                events: vec!["fetch".to_owned()],
                resources,
                ..Default::default()
            }
        };
        let others = [
            ("space", "Local"),
            ("updateViaCache", "none"),
            ("preloadHeader", "own"),
            ("preloads", "true"),
            ("checked", "1700000000"),
            ("cookiesFor", "https://a.example/"),
            ("cookiesFor", "https://a.example/b"),
            ("cookiesNamed", "c"),
        ];
        let mut active = worker("old.js", true);
        let route = [("source", "network"), ("all", "1"), ("method", "GET")];
        active.routes = route.map(|(name, value)| (name.to_owned(), value.to_owned())).into();
        let own = Registered {
            scope: "https://a.example/".to_owned(),
            others: others.map(|(name, value)| (name.to_owned(), value.to_owned())).into(),
            workers: vec![active, worker("new.js", false)],
        };
        assert_eq!(space_of(&own), Some(Space::Local));
        let mut all = Lifecycle::default();
        all.restore("a", own.clone());
        assert_eq!(all.installed_of("a", Space::Local), vec![own.clone()]);
        assert!(all.installed_of("b", Space::Local).is_empty());
        all.wake("a");
        let after = all.installed_of("a", Space::Local);
        assert_eq!(after[0].workers, [worker("new.js", true)]);

        // What cannot be run is not there.
        let mut broken = own;
        broken.workers.iter_mut().for_each(|worker| worker.resources.clear());
        let mut all = Lifecycle::default();
        all.restore("a", broken);
        assert!(all.installed_of("a", Space::Local).is_empty() && all.registrations.is_empty());
    }
}
