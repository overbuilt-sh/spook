//! What sites have stored, for the browser and for sites that clear it.

use crate::network::Session;
use spook_net::{Url, registrable};
use std::collections::BTreeMap;

/// What a site stored: a domain that someone registered, with everything below.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteData {
    pub site: String,
    pub cookies: usize,
    /// How much there is besides cookies, about.
    pub bytes: u64,
}

/// The site of an origin, as people know it.
fn site(origin: &str) -> Option<String> {
    let url = Url::parse(origin).ok()?;
    Some(url.host_str().map_or_else(|| url.scheme().to_owned(), |host| registrable(host).to_owned()))
}

impl Session {
    pub fn site_data(&self) -> Vec<SiteData> {
        let mut sites: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        for cookie in self.client.cookies.all() {
            sites.entry(registrable(&cookie.domain).to_owned()).or_default().0 += 1;
        }
        let mut areas = self.profile.as_ref().map(|profile| profile.storage_sizes()).unwrap_or_default();
        for (key, area) in self.storage.borrow().iter() {
            areas.insert(key.clone(), area.bytes() as u64);
        }
        for (key, bytes) in self.stores.sizes().into_iter().chain(self.services.sizes()) {
            *areas.entry(key).or_default() += bytes;
        }
        for (key, bytes) in areas.into_iter().filter(|(_, bytes)| *bytes > 0) {
            if let Some(site) = key.split(' ').next().and_then(site) {
                sites.entry(site).or_default().1 += bytes;
            }
        }
        let list = sites.into_iter();
        list.map(|(site, (cookies, bytes))| SiteData { site, cookies, bytes }).collect()
    }

    /// Removes what a site stored, and what others stored inside of it.
    pub fn remove_site_data(&self, name: &str) {
        self.sheets.clear();
        self.client.cookies.remove(|cookie| {
            let around = cookie.partition.as_deref().and_then(|partition| partition.split(' ').next());
            registrable(&cookie.domain) == name || around.and_then(site).is_some_and(|site| site == name)
        });
        let own = name.to_owned();
        self.client.clear_cache(move |place, url| {
            let around = place.split(' ').next().and_then(site);
            around.is_some_and(|site| site == own)
                || url.host_str().is_some_and(|host| registrable(host) == own)
        });
        self.clear_storage(&|key| key.split(' ').any(|origin| site(origin).is_some_and(|site| site == name)));
    }

    /// Does what sites asked for with `Clear-Site-Data`.
    pub fn clear_as_asked(&self) {
        let keys = self.client.cookies.storage_to_clear();
        if !keys.is_empty() {
            self.clear_storage(&|key| keys.iter().any(|unwanted| unwanted == key));
        }
    }

    fn clear_storage(&self, is_unwanted: &dyn Fn(&str) -> bool) {
        if let Some(profile) = &self.profile {
            for key in profile.storage_sizes().keys().filter(|key| is_unwanted(key)) {
                profile.forget(key);
            }
        }
        // Before what they could still write.
        for key in self.services.sizes().keys().filter(|key| is_unwanted(key)) {
            self.services.clear(key);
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
