//! What pages need from the browser around them: the network, cookies, and what
//! is kept on disk. Pages never touch these themselves, so that another process
//! can be the one that has them.

use crate::profile::Profile;
use crate::site_data::{is_of_site, site};
use spook_net::{Access, Client, Cookie, Loads, ScriptCookies, Url, registrable};
use spook_storage::Archive;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

/// Everything that pages ask for.
#[derive(Clone)]
pub struct Services {
    pub network: Arc<dyn Loads>,
    pub cookies: Arc<dyn ScriptCookies>,
    pub areas: Arc<dyn Areas>,
    /// For each of [`spook_storage::DIRECTORIES`], or nothing if that is only in
    /// memory.
    pub archives: Option<[Arc<dyn Archive>; 4]>,
    pub browser: Arc<dyn Browser>,
}

/// `localStorage` between launches, as text by storage key.
pub trait Areas: Send + Sync {
    /// Empty if there is none.
    fn read(&self, key: &str) -> String;

    /// Keeps a text, or nothing if that is empty.
    fn write(&self, key: &str, text: String);

    /// Removes what there is, even if it could not be read.
    fn forget(&self, key: &str);

    /// How large the texts of all storage keys are.
    fn sizes(&self) -> HashMap<String, u64>;
}

/// What only the user can ask for, and scripts never.
pub trait Browser: Send + Sync {
    /// The cookies of a page, also those that scripts do not see.
    fn cookies(&self, url: &Url) -> Vec<Cookie>;

    /// Removes all cookies of a site.
    fn remove_cookies(&self, site: &str);

    /// How many cookies every site has.
    fn count_cookies(&self) -> BTreeMap<String, usize>;

    /// Forgets the cookies and kept answers of a site, and those that others got
    /// inside of it.
    fn forget_site(&self, site: &str);

    /// Tells a server from now on who the user is.
    fn sign_in(&self, url: &Url, name: &str, password: &str);

    /// A server wants to know who the user is. Forgets what it was told before,
    /// and returns whether that was anything.
    fn note_challenge(&self, url: &Url) -> bool;

    /// Whether anything will be there after a restart.
    fn keeps_data(&self) -> bool;

    /// Writes what changed. Returns when to call this again, if it is too early
    /// for that and not wanted `now`.
    fn save(&self, now: bool) -> Option<Instant>;

    /// Waits until everything is written.
    fn finish(&self);

    /// What keeps other processes from writing in the directory, for as long as
    /// anyone has it. That is nothing if there is none, or if another has it.
    fn lock(&self) -> Option<File> {
        None
    }
}

/// All of that in this process.
struct Local {
    client: Client,
    profile: Option<Profile>,
}

impl Default for Services {
    /// Everything is forgotten once nobody uses it anymore.
    fn default() -> Self {
        Self::local(Client::default(), None)
    }
}

impl Services {
    /// Keeps cookies and stored data in a directory. If another process has it
    /// open, this one only reads.
    pub fn with_profile(directory: &Path) -> io::Result<Self> {
        let profile = Profile::open(directory)?;
        Ok(Self::local(profile.client(), Some(profile)))
    }

    fn local(client: Client, profile: Option<Profile>) -> Self {
        let archives = profile.as_ref().and_then(Profile::archives);
        let (network, cookies) = (Arc::new(client.clone()), client.cookies.clone());
        let local = Arc::new(Local { client, profile });
        Self { network, cookies, areas: local.clone(), archives, browser: local }
    }
}

impl Areas for Local {
    fn read(&self, key: &str) -> String {
        self.profile.as_ref().map(|profile| profile.area(key)).unwrap_or_default()
    }

    fn write(&self, key: &str, text: String) {
        if let Some(profile) = &self.profile {
            profile.write_area(key, text);
        }
    }

    fn forget(&self, key: &str) {
        if let Some(profile) = &self.profile {
            profile.forget_area(key);
        }
    }

    fn sizes(&self) -> HashMap<String, u64> {
        self.profile.as_ref().map(Profile::area_sizes).unwrap_or_default()
    }
}

impl Browser for Local {
    fn cookies(&self, url: &Url) -> Vec<Cookie> {
        self.client.cookies.list(url, &Access::user(url))
    }

    fn remove_cookies(&self, site: &str) {
        self.client.cookies.remove(|cookie| registrable(&cookie.domain) == site);
    }

    fn count_cookies(&self) -> BTreeMap<String, usize> {
        let mut sites = BTreeMap::new();
        for cookie in self.client.cookies.all() {
            *sites.entry(registrable(&cookie.domain).to_owned()).or_default() += 1;
        }
        sites
    }

    fn forget_site(&self, name: &str) {
        self.client.cookies.remove(|cookie| {
            let around = cookie.partition.as_deref().and_then(|partition| partition.split(' ').next());
            registrable(&cookie.domain) == name || around.is_some_and(|around| is_of_site(around, name))
        });
        let own = name.to_owned();
        self.client.clear_cache(move |place, url| {
            let around = place.split(' ').next().and_then(site);
            around.is_some_and(|site| site == own)
                || url.host_str().is_some_and(|host| registrable(host) == own)
        });
    }

    fn sign_in(&self, url: &Url, name: &str, password: &str) {
        self.client.cookies.set_login(url, name, password);
    }

    fn note_challenge(&self, url: &Url) -> bool {
        let is_again = self.client.cookies.login(url).is_some();
        self.client.cookies.forget_login(url);
        is_again
    }

    fn keeps_data(&self) -> bool {
        self.profile.as_ref().is_some_and(Profile::is_kept)
    }

    fn save(&self, now: bool) -> Option<Instant> {
        self.profile.as_ref()?.save(&self.client.cookies, now)
    }

    fn finish(&self) {
        if let Some(profile) = &self.profile {
            profile.finish();
            self.client.finish();
        }
    }

    fn lock(&self) -> Option<File> {
        self.profile.as_ref()?.lock()
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.save(true);
    }
}
