//! What the browser itself shows in place of a page.

use super::{Theme, escape, icon, icons};
use spook_engine::{Distrust, Failure, FailureKind};

/// Pages of the browser. The web cannot reach them, as they have no address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Start,
    History,
    Bookmarks,
    Downloads,
    Settings,
    /// What sites have stored, and what they may do. The settings lead there.
    Sites,
    Permissions,
}

impl Screen {
    const ALL: [Self; 7] = [
        Self::Start,
        Self::History,
        Self::Bookmarks,
        Self::Downloads,
        Self::Settings,
        Self::Sites,
        Self::Permissions,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Start => "New tab",
            Self::History => "History",
            Self::Bookmarks => "Bookmarks",
            Self::Downloads => "Downloads",
            Self::Settings => "Settings",
            Self::Sites => "Site data",
            Self::Permissions => "Permissions",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::History => "history",
            Self::Bookmarks => "bookmarks",
            Self::Downloads => "downloads",
            Self::Settings => "settings",
            Self::Sites => "sites",
            Self::Permissions => "permissions",
        }
    }

    /// The screen that this is a part of, which is where Back leads.
    pub fn parent(self) -> Option<Self> {
        matches!(self, Self::Sites | Self::Permissions).then_some(Self::Settings)
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|screen| screen.name() == name)
    }
}

const NOTICE: &str = "\
    body{background:var(--pane);white-space:normal}\
    .notice{margin:20vh auto 0;width:460px;max-width:86vw}\
    .sign{color:var(--warn)}\
    .sign svg{width:32px;height:32px}\
    h1{font-size:20px;line-height:26px;font-weight:650;margin:14px 0 8px}\
    p{font-size:14px;line-height:21px;margin:0 0 10px;color:var(--soft)}\
    b{color:var(--text);font-weight:600}\
    .detail{font-size:12px;line-height:17px;color:var(--dim);overflow-wrap:anywhere}\
    .button{display:inline-block;margin:10px 0 18px}";

fn notice(theme: Theme, [title, text, button, detail]: [&str; 4], is_down: bool) -> String {
    format!(
        "{}<div class=notice><div class=sign>{}</div><h1>{title}</h1><p>{text}</p>\
         <div class='button main{}' id=retry role=button>{button}</div><div class=detail>{detail}</div></div>",
        theme.head(NOTICE),
        icon(icons::WARNING),
        if is_down { " down" } else { "" },
    )
}

/// What is shown when a page could not be loaded.
pub fn failure(theme: Theme, failure: &Failure, is_down: bool) -> String {
    let host = failure.url.host_str().map(escape).unwrap_or_default();
    let host = if host.is_empty() { "this address".to_owned() } else { format!("<b>{host}</b>") };
    let (title, text) = match failure.kind {
        FailureKind::NotFound => (
            "Site not found",
            format!(
                "There is no answer to where {host} is. Check the address, and your internet connection."
            ),
        ),
        FailureKind::Refused => {
            ("The site does not answer", format!("{host} did not accept the connection. It may be down."))
        }
        FailureKind::Closed => {
            ("The connection was lost", format!("{host} closed the connection before the page was here."))
        }
        FailureKind::TimedOut => ("This takes too long", format!("{host} did not answer in time.")),
        FailureKind::Insecure(why) => insecure(why, &host),
        FailureKind::TooLarge => {
            ("This is too large", format!("What {host} sent is more than Spook can show."))
        }
        FailureKind::File => {
            ("The file could not be opened", "It is not there, or you may not read it.".to_owned())
        }
        FailureKind::Unsupported => (
            "Spook cannot open this",
            format!("It does not know addresses with “{}:”.", escape(failure.url.scheme())),
        ),
        FailureKind::Empty => {
            ("The site shows nothing", format!("{host} answered with an error, but not with a page."))
        }
        FailureKind::Other => ("The page could not be loaded", format!("Something went wrong with {host}.")),
    };
    notice(theme, [title, &text, "Try again", &escape(&failure.detail)], is_down)
}

/// What it means that a server is not trusted, and what to do about it. There is
/// no way around it, as nobody can tell from here that it does no harm.
fn insecure(why: Distrust, host: &str) -> (&'static str, String) {
    match why {
        Distrust::Expired => (
            "The site’s certificate has expired",
            format!(
                "{host} has not renewed the certificate that proves who it is, so Spook did not connect. Only the \
                 site can fix this. If you see this everywhere, check the date and time of this computer."
            ),
        ),
        Distrust::NotYetValid => (
            "The site’s certificate is not valid yet",
            format!(
                "The certificate of {host} is for a later time, so Spook did not connect. The date or time of \
                 this computer is probably wrong."
            ),
        ),
        Distrust::WrongName => (
            "This may be another site",
            format!(
                "What answered as {host} has a certificate for other names, so Spook did not connect. Check the \
                 address. In a hotel or café, you may have to sign in to the network first."
            ),
        ),
        Distrust::UnknownIssuer => (
            "Nobody vouches for this site",
            format!(
                "The certificate of {host} is not from anyone that Spook trusts, so it did not connect. The \
                 site may have made it itself, or someone may be listening in on this network."
            ),
        ),
        Distrust::Revoked => (
            "The site’s certificate was withdrawn",
            format!("Whoever vouched for {host} does not anymore, so Spook did not connect."),
        ),
        Distrust::OldEncryption => (
            "The site’s encryption is too old",
            format!(
                "{host} only offers ways to encrypt that are not safe anymore, so Spook did not connect."
            ),
        ),
        Distrust::Other => (
            "This connection is not safe",
            format!("Spook could not make sure that this really is {host}, so it did not connect."),
        ),
    }
}

/// What is shown after a page broke the engine.
pub fn broken(theme: Theme, is_down: bool) -> String {
    let text = "Something on it was too much for Spook. Your other tabs are fine.";
    notice(theme, ["This page crashed", text, "Load it again", ""], is_down)
}

/// What is shown if the browser did not get to close properly last time.
pub fn suspect(theme: Theme, is_down: bool) -> String {
    let text = "It was open when Spook stopped unexpectedly, so it was not loaded on its own.";
    notice(theme, ["Open this page again?", text, "Load it", ""], is_down)
}
