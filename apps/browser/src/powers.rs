//! What sites may only do if the user agrees, and what waits for that.

use crate::pages::Whose;
use serde::{Deserialize, Serialize};
use spook_engine::{Permission, Permit, Tell, TellItem, TellPermit, Url};
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Power {
    Clipboard,
    Location,
    Notifications,
    Camera,
    Microphone,
}

/// What the user said, by site and then by name.
pub type Said = BTreeMap<String, BTreeMap<String, bool>>;

impl Power {
    pub const ALL: [Self; 5] =
        [Self::Clipboard, Self::Location, Self::Notifications, Self::Camera, Self::Microphone];

    /// What the settings call it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard-read",
            Self::Location => "geolocation",
            Self::Notifications => "notifications",
            Self::Camera => "camera",
            Self::Microphone => "microphone",
        }
    }

    /// What a site can do with it, after "can".
    pub fn verb(self) -> &'static str {
        match self {
            Self::Clipboard => "read the clipboard",
            Self::Location => "see where you are",
            Self::Notifications => "show notifications",
            Self::Camera => "use the camera",
            Self::Microphone => "use the microphone",
        }
    }

    /// What else to know before one agrees.
    pub fn meaning(self) -> &'static str {
        match self {
            Self::Clipboard => "It gets what you copied last, now and whenever you click something there.",
            Self::Location => "It learns your place now, and whenever you visit it.",
            Self::Notifications => "They appear outside of the browser, while the page is open.",
            Self::Camera => "It can film you now, and whenever you visit it. Its tab shows when it does.",
            Self::Microphone => "It can hear you now, and whenever you visit it. Its tab shows when it does.",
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
            Permission::Camera => Self::Camera,
            Permission::Microphone => Self::Microphone,
        }
    }
}

/// What pages of a process may do. The browser goes by its own, as a page may
/// have changed the other one.
#[derive(Default)]
pub struct Agreed {
    /// What the system can do for a page.
    can: Vec<Permission>,
    said: HashMap<Whose, Said>,
}

impl Agreed {
    pub fn new(can: Vec<Permission>) -> Self {
        Self { can, said: HashMap::new() }
    }

    pub fn note(&mut self, whose: Whose, said: Said) {
        self.said.insert(whose, said);
    }

    pub fn forget(&mut self, whose: Whose) {
        self.said.remove(&whose);
    }

    /// What the system cannot do is not asked about.
    pub fn permit(&self, whose: Whose, permission: Permission, url: &Url) -> Permit {
        let power = Power::from(permission);
        // The answer is only kept for sites that can be told apart.
        let is_known = url.origin().is_tuple() || permission == Permission::Location;
        // The system would write down what notifications of private windows say.
        let is_kept = whose == Whose::Private && permission == Permission::Notifications;
        if !self.can.contains(&permission) || !is_known || is_kept {
            return Permit::Denied;
        }
        match self.said.get(&whose).and_then(|said| power.of(said, url)) {
            Some(true) => Permit::Granted,
            Some(false) => Permit::Denied,
            None => Permit::Ask,
        }
    }
}

/// Who gets to hear what the user says.
pub enum Reply {
    Paste(Tell),
    /// All that is in the clipboard, and not only text.
    PasteItem(TellItem),
    Permit(TellPermit),
}

impl Reply {
    /// The user said no, or nothing.
    pub fn refuse(self, power: Power, is_final: bool) {
        match self {
            Self::Paste(tell) => tell(None),
            Self::PasteItem(tell) => tell(None),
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
