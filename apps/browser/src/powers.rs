//! What sites may only do if the user agrees, and what waits for that.

use crate::pages::{SpaceId, Whose};
use serde::{Deserialize, Serialize};
use spook_engine::{Permission, Permit, Tell, TellPermit, Url};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Power {
    Clipboard,
    Location,
    Notifications,
}

/// What the user said, by site and then by name.
pub type Said = BTreeMap<String, BTreeMap<String, bool>>;

impl Power {
    pub const ALL: [Self; 3] = [Self::Clipboard, Self::Location, Self::Notifications];

    /// What the settings call it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard-read",
            Self::Location => "geolocation",
            Self::Notifications => "notifications",
        }
    }

    /// What a site can do with it, after "can".
    pub fn verb(self) -> &'static str {
        match self {
            Self::Clipboard => "read the clipboard",
            Self::Location => "see where you are",
            Self::Notifications => "show notifications",
        }
    }

    /// What else to know before one agrees.
    pub fn meaning(self) -> &'static str {
        match self {
            Self::Clipboard => "It gets what you copied last, now and whenever you click something there.",
            Self::Location => "It learns your place now, and whenever you visit it.",
            Self::Notifications => "They appear outside of the browser, while the page is open.",
        }
    }

    /// What the user said about it to a site, if anything.
    pub fn of(self, said: &Said, url: &Url) -> Option<bool> {
        said.get(&url.origin().ascii_serialization())?.get(self.name()).copied()
    }
}

impl From<Permission> for Power {
    fn from(permission: Permission) -> Self {
        match permission {
            Permission::Location => Self::Location,
            Permission::Notifications => Self::Notifications,
        }
    }
}

/// By whose answers a tab goes. Tabs that a page opens go by those of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    /// Where it is, or was opened from if it is private.
    pub space: SpaceId,
    pub is_private: bool,
}

/// What pages of a process may do. The browser goes by its own, as a page may
/// have changed the other one.
#[derive(Default)]
pub struct Agreed {
    /// What the system can do for a page.
    can: Vec<Permission>,
    /// Only of those that tabs of the process go by.
    said: HashMap<Whose, Said>,
}

impl Agreed {
    pub fn new(can: Vec<Permission>) -> Self {
        Self { can, said: HashMap::new() }
    }

    pub fn note(&mut self, whose: Whose, said: Said) {
        self.said.insert(whose, said);
    }

    /// What the system cannot do is not asked about.
    pub fn permit(&self, terms: Terms, permission: Permission, url: &Url) -> Permit {
        let power = Power::from(permission);
        // The answer is only kept for sites that can be told apart.
        let is_known = url.origin().is_tuple() || permission != Permission::Notifications;
        if !self.can.contains(&permission) || !is_known {
            return Permit::Denied;
        }
        // Nothing of private windows is written down, but the rest counts there.
        let of = |whose| power.of(self.said.get(&whose)?, url);
        let private = terms.is_private.then(|| of(Whose::Private)).flatten();
        match private.or_else(|| of(Whose::Space(terms.space))) {
            Some(true) => Permit::Granted,
            Some(false) => Permit::Denied,
            None => Permit::Ask,
        }
    }
}

/// Who gets to hear what the user says.
pub enum Reply {
    Paste(Tell),
    Permit(TellPermit),
}

impl Reply {
    /// The user said no, or nothing.
    pub fn refuse(self, power: Power, is_final: bool) {
        match self {
            Self::Paste(tell) => tell(None),
            // One may ask again about notifications, but not get a place later.
            Self::Permit(tell) if power == Power::Notifications && !is_final => tell(Permit::Ask),
            Self::Permit(tell) => tell(Permit::Denied),
        }
    }
}

/// A question that a page waits for.
pub struct Want {
    pub power: Power,
    /// The page that waits. Where the tab is going has nothing to do with it.
    pub site: Url,
    pub replies: Vec<Reply>,
}

impl Want {
    pub fn refuse(self, is_final: bool) {
        self.replies.into_iter().for_each(|reply| reply.refuse(self.power, is_final));
    }
}
