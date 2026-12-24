//! Questions that the user has to answer before the page goes on, or goes away.

use super::{Browser, Effect, Field, Typing};
use crate::commands::Command;
use crate::edit::Edit;
use crate::pages::{Answer, Order, Question, TabId, next_id};
use crate::powers::{Power, Reply, Said, Want};
use crate::tabs::name_of;
use crate::ui::{Html, sheet};
use spook_engine::{Dialog, Key, Url, is_local};
use std::time::{Duration, Instant};

/// How long pages have to object to being closed. One that is stuck does not
/// get to keep its window open.
const PATIENCE: Duration = Duration::from_millis(1500);

/// The least time that it takes to read what a site wants.
const READING: Duration = Duration::from_millis(500);

/// What the user wants to close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    Tabs(Vec<TabId>),
    Window,
    Quit,
}

/// Something that closes once all pages in it had a chance to object.
pub struct Closing {
    what: Exit,
    waiting: Vec<TabId>,
    objecting: Vec<TabId>,
    until: Instant,
}

/// The kinds of questions, the most important first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sheet {
    Close,
    DeleteSpace,
    Script,
    SignIn,
    Permit,
}

impl Browser {
    /// The question that is in front of the active tab.
    pub(super) fn sheet(&self) -> Option<Sheet> {
        let tab = self.tabs.active();
        if self.closing.as_ref().is_some_and(|closing| closing.waiting.is_empty()) {
            Some(Sheet::Close)
        } else if self.condemned.is_some() {
            Some(Sheet::DeleteSpace)
        } else if self.shared.pages.asks(tab.id).is_some() {
            Some(Sheet::Script)
        } else if tab.state.sign_in.is_some() && !tab.refuses_sign_in && self.shows_page() {
            Some(Sheet::SignIn)
        } else if !tab.wants.is_empty() && self.shows_page() {
            Some(Sheet::Permit)
        } else {
            None
        }
    }

    pub(super) fn sheet_html(&self, out: &mut Html, sheet: Sheet) {
        let tab = self.tabs.active();
        match sheet {
            Sheet::Close => {
                let Some(closing) = &self.closing else { return };
                let running = self.shared.downloads.borrow().running();
                let text = match closing.objecting.len() {
                    0 if running == 1 => "A download is not finished. It will be lost.".to_owned(),
                    0 => format!("{running} downloads are not finished. They will be lost."),
                    1 => "What you entered on the page may not be saved.".to_owned(),
                    count => format!("What you entered on {count} pages may not be saved."),
                };
                let (title, yes) = match &closing.what {
                    Exit::Tabs(tabs) if tabs.len() == 1 => ("Close this tab?", "Close"),
                    Exit::Tabs(_) => ("Close these tabs?", "Close"),
                    Exit::Window => ("Close this window?", "Close"),
                    Exit::Quit => ("Quit Spook?", "Quit"),
                };
                let look = sheet::Look {
                    title: title.into(),
                    text: &text,
                    no: Some("Keep open"),
                    yes,
                    ..Default::default()
                };
                sheet::html(out, self.theme, &look);
            }
            Sheet::DeleteSpace => self.deletion_html(out),
            Sheet::Script => {
                let Some(question) = self.shared.pages.asks(tab.id) else { return };
                let title = format!("{} says", question.url.as_ref().map_or("This page", name_of));
                let look = sheet::Look { title, yes: "OK", ..Default::default() };
                let look = match &question.dialog {
                    Dialog::Alert(text) => sheet::Look { text, ..look },
                    Dialog::Confirm(text) => sheet::Look { text, no: Some("Cancel"), ..look },
                    Dialog::Prompt(text, _) => sheet::Look {
                        text,
                        no: Some("Cancel"),
                        fields: vec![(Field::Answer, self.answer.clone(), "")],
                        ..look
                    },
                    Dialog::Leave => sheet::Look {
                        title: "Leave this page?".into(),
                        text: "What you entered may not be saved.",
                        no: Some("Stay"),
                        yes: "Leave",
                        ..look
                    },
                };
                let other = question.can_block.then_some(("Stop asking", Command::BlockDialogs));
                sheet::html(out, self.theme, &sheet::Look { other, ..look });
            }
            Sheet::Permit => {
                let Some(Want { power, site, .. }) = tab.wants.front() else { return };
                let look = sheet::Look {
                    title: format!("Let {} {}?", name_of(site), power.verb()),
                    text: power.meaning(),
                    no: Some("Not now"),
                    yes: "Allow",
                    other: Some(("Never", Command::NeverAllow)),
                    ..Default::default()
                };
                sheet::html(out, self.theme, &look);
            }
            Sheet::SignIn => {
                let Some(ask) = &tab.state.sign_in else { return };
                let is_open = ask.url.scheme() != "https" && !is_local(&ask.url);
                let warning = match () {
                    () if ask.is_again => "That was not right. Please try again.",
                    () if is_open => "This connection is not secure. Others can read what you send.",
                    () => "",
                };
                let text = if ask.realm.trim().is_empty() {
                    String::new()
                } else {
                    format!("The site says: “{}”", ask.realm.trim())
                };
                let (name, password) = &self.login;
                let look = sheet::Look {
                    title: format!("Sign in to {}", place(&ask.url)),
                    text: &text,
                    warning,
                    fields: vec![
                        (Field::UserName, name.clone(), "Name"),
                        (Field::Password, "•".repeat(password.chars().count()), "Password"),
                    ],
                    no: Some("Cancel"),
                    yes: "Sign in",
                    ..Default::default()
                };
                sheet::html(out, self.theme, &look);
            }
        }
    }

    /// Takes in a question of a script, for which its page waits. It is a no if
    /// nobody could see it.
    pub(super) fn take_question(&mut self, id: TabId, question: Question) {
        if self.tabs.active().id != id || !self.shows_page() || self.closing.is_some() {
            return;
        }
        self.menu = None;
        self.is_stale = true;
        if let Dialog::Prompt(_, start) = &question.dialog {
            self.answer.clone_from(start);
            if self.typing.is_none() {
                self.typing = Some(Typing::new(Field::Answer, Edit::selected(start)));
            }
        }
        self.shared.pages.ask(id, question);
    }

    /// A script wants to do something. The user is asked, unless that was
    /// answered before.
    pub(super) fn take_want(&mut self, id: TabId, power: Power, site: Url, reply: Reply) {
        let sites = self.space.sites.borrow();
        // Nothing of private windows is written down, but the rest counts there.
        let own = self.is_private.then(|| power.of(&self.shared.private_permits.borrow(), &site)).flatten();
        let known = own.or_else(|| power.of(&sites.permissions, &site));
        drop(sites);
        let is_seen = self.tabs.active().id == id;
        let Some(tab) = self.tabs.get_mut(id) else { return reply.refuse(power, false) };
        match known {
            Some(true) => return self.grant(id, vec![reply]),
            Some(false) => return reply.refuse(power, true),
            None => {}
        }
        let origin = site.origin();
        // Nobody would know who asks in a tab that is not seen.
        if !is_seen || tab.declined.contains(&(power, origin.ascii_serialization())) {
            return reply.refuse(power, false);
        }
        let same = tab.wants.iter_mut().find(|want| want.power == power && want.site.origin() == origin);
        match same {
            Some(want) => want.replies.push(reply),
            None => {
                if tab.wants.is_empty() {
                    tab.asked = Some(Instant::now());
                }
                tab.wants.push_back(Want { power, site, replies: vec![reply] });
            }
        }
        self.is_stale = true;
    }

    /// Tells those who wait that they may.
    fn grant(&mut self, id: TabId, replies: Vec<Reply>) {
        for reply in replies {
            match reply {
                // Pages have to know it by then, as they may use it at once.
                Reply::Permit(tell) => self.send(Order::Grant(tell)),
                Reply::Paste(tell) => {
                    if let Some(tab) = self.tabs.get_mut(id) {
                        tab.pastes.push(tell);
                    }
                    let effect = Effect::GiveClipboard(id);
                    if !self.effects.contains(&effect) {
                        self.effects.push(effect);
                    }
                }
            }
        }
    }

    /// Tells the page in a tab what is in the clipboard.
    pub fn give_clipboard(&mut self, id: TabId, text: Option<String>) {
        if let Some(tab) = self.tabs.get_mut(id) {
            std::mem::take(&mut tab.pastes).into_iter().for_each(|tell| tell(text.clone()));
        }
    }

    pub(super) fn never_allow(&mut self) {
        if self.sheet() == Some(Sheet::Permit) {
            self.decide(Some(false));
        }
    }

    /// Takes the answer to the first question of the active tab, which is
    /// `None` if the user does not want to decide.
    fn decide(&mut self, may: Option<bool>) {
        self.is_stale = true;
        let tab = self.tabs.active_mut();
        let Some(Want { power, site, replies }) = tab.wants.pop_front() else { return };
        // The next one has to be read as well.
        tab.asked = Some(Instant::now());
        let (id, origin) = (tab.id, site.origin());
        match may {
            // Files and the like cannot be told apart later.
            Some(may) if origin.is_tuple() => self.remember(origin.ascii_serialization(), power, may),
            // Those that read the clipboard need a click each time.
            None if power != Power::Clipboard => tab.declined.push((power, origin.ascii_serialization())),
            _ => {}
        }
        match may {
            Some(true) => self.grant(id, replies),
            _ => Want { power, site, replies }.refuse(may.is_some()),
        }
    }

    fn remember(&mut self, site: String, power: Power, may: bool) {
        let note = |said: &mut Said| _ = said.entry(site).or_default().insert(power.name().into(), may);
        if self.is_private {
            note(&mut self.shared.private_permits.borrow_mut());
        } else {
            note(&mut self.space.sites.borrow_mut().permissions);
            self.effects.push(Effect::SettingsChanged);
        }
        self.shared.tell_permits(&self.space);
    }

    /// Has the user sign in where the active tab is, if it wants that.
    pub(super) fn start_sign_in(&mut self) {
        if self.sheet() == Some(Sheet::SignIn) {
            self.login.1.clear();
            if self.typing.is_none() {
                let field = if self.login.0.is_empty() { Field::UserName } else { Field::Password };
                self.typing = Some(Typing::new(field, Edit::default()));
            }
        }
    }

    /// A key while there is a question, and no other field has the focus.
    pub(super) fn sheet_key(&mut self, key: &Key, text: Option<&str>, command: Option<Command>) {
        let fields = match self.sheet() {
            Some(Sheet::SignIn) => &[Field::UserName, Field::Password][..],
            Some(Sheet::Script) if self.is_prompt() => &[Field::Answer][..],
            _ => &[],
        };
        match key.key.as_str() {
            // Whoever holds a key down did not read this yet.
            "Enter" | "Escape" if key.repeat => {}
            "Enter" if self.sheet() == Some(Sheet::SignIn) && self.login.1.is_empty() => {
                self.focus_field(Field::Password);
            }
            "Enter" => self.run(Command::Answer(true)),
            "Escape" => self.run(Command::Answer(false)),
            "Tab" if !fields.is_empty() => {
                let now =
                    self.typing.as_ref().and_then(|t| fields.iter().position(|field| *field == t.field));
                self.focus_field(fields[now.map_or(0, |at| (at + 1) % fields.len())]);
            }
            _ if self.typing.is_some() => self.key_typed(key, text, command),
            _ => {}
        }
    }

    fn is_prompt(&self) -> bool {
        let question = self.shared.pages.asks(self.tabs.active().id);
        question.is_some_and(|question| matches!(question.dialog, Dialog::Prompt(..)))
    }

    /// Whether what is typed belongs to the question.
    pub(super) fn is_typing_elsewhere(&self) -> bool {
        let field = self.typing.as_ref().map(|typing| typing.field);
        field.is_some_and(|field| !matches!(field, Field::Answer | Field::UserName | Field::Password))
    }

    pub(super) fn answer(&mut self, is_yes: bool) {
        self.is_stale = true;
        let sheet = self.sheet();
        // Pages can guess when the next click or key comes, but nobody reads
        // that fast.
        let asked = self.tabs.active().asked;
        if sheet == Some(Sheet::Permit) && is_yes && asked.is_some_and(|at| at.elapsed() < READING) {
            return;
        }
        // The same goes for what cannot be undone.
        let is_early = self.condemned.is_some_and(|(_, at)| at.elapsed() < READING);
        if sheet == Some(Sheet::DeleteSpace) && is_yes && is_early {
            return;
        }
        if !self.is_typing_elsewhere() {
            self.typing = None;
        }
        let id = self.tabs.active().id;
        match sheet {
            Some(Sheet::Close) => match self.closing.take() {
                Some(closing) if is_yes => {
                    if closing.what == Exit::Quit && closing.objecting.is_empty() {
                        self.shared.may_lose_downloads.set(true);
                    }
                    self.exit(closing.what);
                }
                _ => self.shared.may_quit.borrow_mut().clear(),
            },
            Some(Sheet::DeleteSpace) => {
                let condemned = self.condemned.take().filter(|_| is_yes);
                self.effects.extend(condemned.map(|(id, _)| Effect::DeleteSpace(id)));
            }
            Some(Sheet::Script) => {
                let answer = std::mem::take(&mut self.answer);
                self.shared.pages.answer(if is_yes { Answer::Yes(answer) } else { Answer::No });
            }
            Some(Sheet::SignIn) if is_yes => {
                let (name, password) = (self.login.0.clone(), std::mem::take(&mut self.login.1));
                if let Some(asked) = self.tabs.active_mut().state.sign_in.take() {
                    self.shared.pages.send(Order::SignIn(id, asked, name, password));
                }
            }
            Some(Sheet::SignIn) => {
                self.tabs.active_mut().refuses_sign_in = true;
                self.login = Default::default();
            }
            Some(Sheet::Permit) => self.decide(is_yes.then_some(true)),
            None => {}
        }
    }

    // Closing.

    /// Closes something, unless a page in it objects and the user wants to
    /// keep it then. Who asks twice does not want to wait.
    pub fn close_all(&mut self, what: Exit) {
        let is_again = self.closing.take().is_some_and(|closing| closing.what == what);
        let may_object = |id: &TabId| {
            self.any_tab(*id).is_some_and(|tab| tab.state.may_object && !tab.is_broken && tab.is_loaded)
        };
        let ids = match &what {
            Exit::Tabs(ids) => ids.clone(),
            _ => self.all_tabs().map(|tab| tab.id).collect(),
        };
        let waiting: Vec<TabId> = ids.into_iter().filter(may_object).collect();
        if is_again || waiting.is_empty() {
            return self.exit(what);
        }
        waiting.iter().for_each(|id| self.shared.pages.send(Order::AskToClose(*id)));
        let until = Instant::now() + PATIENCE;
        self.closing = Some(Closing { what, waiting, objecting: Vec::new(), until });
    }

    /// Has the user decide whether to quit although files are not complete.
    pub fn warn_of_downloads(&mut self) {
        let (waiting, objecting, until) = (Vec::new(), Vec::new(), Instant::now());
        self.closing = Some(Closing { what: Exit::Quit, waiting, objecting, until });
        self.is_stale = true;
    }

    pub(super) fn take_objection(&mut self, id: TabId, objects: bool) {
        let Some(closing) = &mut self.closing else { return };
        if closing.waiting.contains(&id) {
            closing.waiting.retain(|waiting| *waiting != id);
            if objects {
                closing.objecting.push(id);
            }
            self.go_on_closing();
        }
    }

    /// Gives up on pages that do not answer.
    pub(super) fn check_closing(&mut self) {
        if let Some(closing) =
            self.closing.as_mut().filter(|c| !c.waiting.is_empty() && c.until <= Instant::now())
        {
            closing.waiting.clear();
            self.go_on_closing();
        }
    }

    pub(super) fn closing_until(&self) -> Option<Instant> {
        self.closing.as_ref().filter(|closing| !closing.waiting.is_empty()).map(|closing| closing.until)
    }

    fn go_on_closing(&mut self) {
        self.is_stale = true;
        let Some(closing) = self.closing.take_if(|closing| closing.waiting.is_empty()) else { return };
        match closing.objecting.first().copied() {
            None => self.exit(closing.what),
            Some(first) => {
                // The user should see what this is about.
                if self.tabs.active().id != first {
                    self.reveal(first);
                }
                self.typing = None;
                self.closing = Some(closing);
            }
        }
    }

    fn exit(&mut self, what: Exit) {
        match what {
            Exit::Tabs(ids) => ids.into_iter().for_each(|id| self.close_tab_now(id)),
            Exit::Window => self.effects.push(Effect::Close),
            Exit::Quit => {
                self.shared.may_quit.borrow_mut().push(self.id);
                self.effects.push(Effect::Quit);
            }
        }
    }

    /// For the picture of a question that another window may have answered.
    pub(super) fn question_id(&self) -> Option<u64> {
        self.shared.pages.asks(self.tabs.active().id).map(|question| question.id)
    }
}

impl Question {
    pub fn new(
        dialog: Dialog,
        url: Option<Url>,
        can_block: bool,
        answer: std::sync::mpsc::Sender<Answer>,
    ) -> Self {
        Self { id: next_id(), dialog, url, can_block, answer }
    }
}

/// The host and the port, which say who gets a password.
fn place(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    url.port().map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}
