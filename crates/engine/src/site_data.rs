//! What sites have stored, for the browser and for sites that clear it.

use crate::network::Session;
use crate::services::Services;
use spook_net::{Url, registrable};
use std::collections::{BTreeMap, BTreeSet};

/// What a site stored: a domain that someone registered, with everything below.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SiteData {
    pub site: String,
    pub cookies: usize,
    /// How much there is besides cookies, about.
    pub bytes: u64,
}

/// The site of an origin, as people know it.
pub fn site(origin: &str) -> Option<String> {
    let url = Url::parse(origin).ok()?;
    Some(url.host_str().map_or_else(|| url.scheme().to_owned(), |host| registrable(host).to_owned()))
}

pub fn is_of_site(origin: &str, name: &str) -> bool {
    site(origin).is_some_and(|site| site == name)
}

impl Services {
    /// The sites that have something here. Pages may know of more.
    pub fn sites(&self) -> BTreeSet<String> {
        let archives = self.archives.iter().flatten().flat_map(|archive| archive.sizes().into_keys());
        let keys = self.areas.sizes().into_keys().chain(archives);
        let sites = keys.filter_map(|key| key.split(' ').next().and_then(site));
        self.browser.count_cookies().into_keys().chain(sites).collect()
    }

    /// What sites stored. Pages that run say themselves what they have, so `has_owner` says
    /// what not to count here.
    pub fn site_data(&self, has_owner: impl Fn(&str) -> bool) -> Vec<SiteData> {
        let archives = self.archives.iter().flatten().flat_map(|archive| archive.sizes());
        let areas = self.areas.sizes();
        listed(self, areas.into_iter().chain(archives).filter(|(key, _)| !has_owner(key)))
    }

    /// Removes what a site stored, and what others stored inside of it. Pages may have
    /// some of that open, which `has_owner` says. Those have to do it themselves.
    pub fn forget_site(&self, name: &str, has_owner: impl Fn(&str) -> bool) {
        self.browser.forget_site(name);
        let is_unwanted =
            |key: &String| key.split(' ').any(|origin| is_of_site(origin, name)) && !has_owner(key);
        for key in self.areas.sizes().keys().filter(|key| is_unwanted(key)) {
            self.areas.forget(key);
        }
        for archive in self.archives.iter().flatten() {
            for key in archive.sizes().keys().filter(|key| is_unwanted(key)) {
                if let Err(error) = archive.remove(key, None) {
                    eprintln!("what a site stored could not be removed: {error}");
                }
            }
        }
    }
}

fn listed(services: &Services, stored: impl Iterator<Item = (String, u64)>) -> Vec<SiteData> {
    let cookies = services.browser.count_cookies().into_iter();
    let mut sites: BTreeMap<String, (usize, u64)> = cookies.map(|(site, count)| (site, (count, 0))).collect();
    for (key, bytes) in stored.filter(|(_, bytes)| *bytes > 0) {
        if let Some(site) = key.split(' ').next().and_then(site) {
            sites.entry(site).or_default().1 += bytes;
        }
    }
    sites.into_iter().map(|(site, (cookies, bytes))| SiteData { site, cookies, bytes }).collect()
}

impl Session {
    pub fn site_data(&self) -> Vec<SiteData> {
        let mut areas = self.services.areas.sizes();
        for (key, area) in self.storage.borrow().iter() {
            areas.insert(key.clone(), area.bytes() as u64);
        }
        for (key, bytes) in self.stores.sizes().into_iter().chain(self.workers.sizes()) {
            *areas.entry(key).or_default() += bytes;
        }
        listed(&self.services, areas.into_iter())
    }

    /// Removes what a site stored, and what others stored inside of it.
    pub fn remove_site_data(&self, name: &str) {
        self.sheets.clear();
        self.services.browser.forget_site(name);
        self.clear_storage(&|key| key.split(' ').any(|origin| is_of_site(origin, name)));
    }

    /// Does what sites asked for with `Clear-Site-Data`.
    pub fn clear_as_asked(&self) {
        let keys = self.services.network.storage_to_clear(&|_| true);
        if !keys.is_empty() {
            self.clear_storage(&|key| keys.iter().any(|unwanted| unwanted == key));
        }
    }

    fn clear_storage(&self, is_unwanted: &dyn Fn(&str) -> bool) {
        for key in self.services.areas.sizes().keys().filter(|key| is_unwanted(key)) {
            self.services.areas.forget(key);
        }
        // Before what they could still write.
        for key in self.workers.sizes().keys().filter(|key| is_unwanted(key)) {
            self.workers.clear(key);
        }
        for key in self.stores.sizes().keys().filter(|key| is_unwanted(key)) {
            // Whatever comes later waits for this.
            self.stores.clear(key);
        }
        // Pages may still have the objects, so these are emptied and not dropped.
        for (key, area) in self.storage.borrow().iter() {
            if is_unwanted(key) {
                area.clear();
            }
        }
        let mut tabs = self.tabs.borrow_mut();
        tabs.retain(|areas| areas.strong_count() > 0);
        tabs.iter().filter_map(std::rc::Weak::upgrade).for_each(|areas| areas.clear(is_unwanted));
    }
}
