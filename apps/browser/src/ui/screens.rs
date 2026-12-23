//! What the browser itself shows in place of a page.

use super::{LOGO, Theme, escape, icon, icons};
use spook_engine::{Failure, FailureKind};

/// Pages of the browser. The web cannot reach them, as they have no address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Start,
}

impl Screen {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Start => "New tab",
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Start => "start",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Start].into_iter().find(|screen| screen.name() == name)
    }

    pub fn html(&self, theme: Theme, is_private: bool) -> String {
        match self {
            Self::Start => start(theme, is_private),
        }
    }
}

fn start(theme: Theme, is_private: bool) -> String {
    const STYLE: &str = "\
        body{background:var(--pane);white-space:normal}\
        .start{margin:24vh auto 0;width:360px;max-width:88vw;text-align:center;color:var(--dim)}\
        .start svg{width:76px;height:76px;margin:0 auto}\
        h1{font-size:15px;line-height:22px;font-weight:600;color:var(--text);margin:18px 0 4px}\
        p{margin:0;line-height:20px}";
    let (title, text) = if is_private {
        ("Private window", "Spook forgets what you do here once its windows are closed.")
    } else {
        ("Where to?", "Type an address above to start.")
    };
    format!("{}<div class=start>{LOGO}<h1>{title}</h1><p>{text}</p></div>", theme.head(STYLE))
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
    .button{display:inline-block;margin:12px 0 18px;padding:6px 16px;border-radius:15px;\
            background:var(--accent);color:var(--on-accent);font-weight:600;cursor:pointer}\
    .button:hover{opacity:.9}\
    .button.down{opacity:.75}";

fn notice(theme: Theme, [title, text, button, detail]: [&str; 4], is_down: bool) -> String {
    format!(
        "{}<div class=notice><div class=sign>{}</div><h1>{title}</h1><p>{text}</p>\
         <div class='button{}' id=retry>{button}</div><div class=detail>{detail}</div></div>",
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
        FailureKind::Insecure => (
            "This connection is not safe",
            format!(
                "Spook could not make sure that this really is {host}. Someone may be pretending to be the \
                 site, or its certificate is wrong or too old. Nothing was sent."
            ),
        ),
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
        FailureKind::Other => ("The page could not be loaded", format!("Something went wrong with {host}.")),
    };
    notice(theme, [title, &text, "Try again", &escape(&failure.detail)], is_down)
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
