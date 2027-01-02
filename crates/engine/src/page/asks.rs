//! What pages want from the user, or from the host for them.

use super::{NavigationKind, Page, navigation_to};
use crate::downloads::Download;
use crate::network::{Network, Signal, lock};
use spook_bindings::{
    ChoiceRequest, ChosenFile, Clip, ClipItem, Dialog, FileRequest, MediaCommand, Notice, Noticed,
    NowPlaying, Permission, Permit, PickerRequest, Problem, Seeker, Tell, TellItem, TellPermit,
    devices_changed, give_files, give_value, has_to_stay, may_object, media_command, noticed, objects,
    permits_changed, pick_choice,
};
use spook_dom::NodeId;
use spook_media::{Device, Opening};
use spook_net::{Files, Request, Response, Url};
use std::cell::{Cell, RefCell};
use std::io::Read;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// How much is read of a file that nobody keeps.
const MAX_PASSED: u64 = 1 << 20;

/// Shows a dialog and waits for the answer, which is `None` for a no.
pub type Asker = Rc<dyn Fn(&Dialog, Option<&Url>) -> Option<String>>;

/// Says what a page with this address may do.
pub type Permits = Rc<dyn Fn(Permission, &Url) -> Permit>;

/// The files that a page wants to have saved, or why there are none. Threads that
/// load them add to it.
pub type Arrivals = Arc<Mutex<Vec<Result<Download, String>>>>;
/// Takes the cameras and microphones that there are.
pub type TellDevices = Box<dyn FnOnce(Vec<Device>) + Send>;

/// What a page wants to have shown by the system, or not any more.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum NoticeOrder {
    Show(Notice),
    /// The one with this number.
    Close(u64),
}

/// The part that views share with their page.
#[derive(Default)]
pub struct Asks {
    pub asker: RefCell<Option<Asker>>,
    pub saves_files: Cell<bool>,
    pub files: RefCell<Option<FileRequest>>,
    pub choices: RefCell<Option<ChoiceRequest>>,
    pub picker: RefCell<Option<PickerRequest>>,
    pub problem: RefCell<Option<Problem>>,
    /// Who wants to know what is in the clipboard.
    pub pastes: RefCell<Vec<Tell>>,
    /// The same for those who want more than text.
    pub item_pastes: RefCell<Vec<TellItem>>,
    /// Whether the host knows of more than text.
    pub has_clip_items: Cell<bool>,
    /// What the host knows of permissions, by which all pages of the tab go.
    pub permits: RefCell<Option<Permits>>,
    pub questions: RefCell<Vec<(Permission, TellPermit)>>,
    /// Who wants to know where the user is.
    pub seekers: RefCell<Vec<Seeker>>,
    pub notices: RefCell<Vec<NoticeOrder>>,
    /// Who wants to know which cameras and microphones there are.
    pub device_lists: RefCell<Vec<TellDevices>>,
    pub openings: RefCell<Vec<Opening>>,
    /// Text for the clipboard.
    pub copied: RefCell<Option<Clip>>,
    /// Something with a picture instead of it.
    pub copied_item: RefCell<Option<ClipItem>>,
    /// Whether a script wants the page to be printed.
    pub wants_print: Cell<bool>,
    pub downloads: Arrivals,
}

impl Asks {
    /// The same host, for another page.
    pub fn inherit(&self) -> Self {
        Self {
            asker: self.asker.clone(),
            saves_files: self.saves_files.clone(),
            has_clip_items: self.has_clip_items.clone(),
            permits: self.permits.clone(),
            ..Self::default()
        }
    }

    pub fn download(
        &self,
        mut request: Request,
        name: Option<String>,
        network: Network,
        signal: Arc<Signal>,
    ) {
        request.files = Files::Always;
        let (downloads, saves_files) = (self.downloads.clone(), self.saves_files.get());
        std::thread::spawn(move || {
            let result = match network.fetch(&request) {
                Ok(response) if !response.is_ok() => {
                    Err(format!("The server answered with an error ({}).", response.status))
                }
                Ok(response) => Ok(Download::new(response, name.as_deref())),
                Err(error) => Err(error.to_string()),
            };
            if saves_files {
                lock(&downloads).push(result);
                signal.wake();
            } else if let Ok(download) = result {
                pass_over(download);
            }
        });
    }

    /// Saves what came instead of a document.
    pub fn save(&self, response: Response, signal: &Signal) {
        let download = Download::new(response, None);
        if self.saves_files.get() {
            lock(&self.downloads).push(Ok(download));
            signal.wake();
        } else {
            std::thread::spawn(move || pass_over(download));
        }
    }
}

/// Reads a file that nobody keeps. The server sees it arrive like elsewhere,
/// unless it is large.
fn pass_over(download: Download) {
    _ = std::io::copy(&mut download.body.take(MAX_PASSED), &mut std::io::sink());
}

/// A server that wants to know who the user is before it shows a page:
/// <https://www.rfc-editor.org/rfc/rfc7617>
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SignIn {
    pub url: Url,
    /// What the server calls the area that this is about. It can say anything
    /// there.
    pub realm: String,
    /// Whether it did not accept what it was told before.
    pub is_again: bool,
}

/// What a server asks for that did not show a page. Only "Basic" is known.
pub fn realm(response: &Response) -> Option<String> {
    if response.status != 401 {
        return None;
    }
    let is_challenge = |(name, _): &&(String, String)| name.eq_ignore_ascii_case("www-authenticate");
    response.headers.iter().filter(is_challenge).find_map(|(_, value)| {
        // Lower case letters are as long as others in ASCII.
        let at = value.to_ascii_lowercase().find("basic")?;
        let rest = &value[at + "basic".len()..];
        let start = rest.to_ascii_lowercase().find("realm=").map(|at| &rest[at + "realm=".len()..]);
        let realm = match start.map(|text| (text, text.strip_prefix('"'))) {
            Some((_, Some(quoted))) => quoted.split('"').next().unwrap_or(""),
            Some((text, None)) => text.split([',', ' ']).next().unwrap_or(""),
            None => "",
        };
        Some(realm.to_owned())
    })
}

impl Page {
    /// Lets scripts show dialogs, for which everything on this thread waits.
    /// Without this, nobody hears them, and the answer is always no.
    pub fn set_asker(&mut self, asker: Option<Asker>) {
        self.tabs.asks.asker.replace(asker);
    }

    /// Has files that cannot be shown go to [`Page::downloads`].
    pub fn set_saves_files(&mut self, saves_files: bool) {
        self.tabs.asks.saves_files.set(saves_files);
    }

    /// The files to save since the last call, or why there are none.
    pub fn downloads(&mut self) -> Vec<Result<Download, String>> {
        std::mem::take(&mut lock(&self.tabs.asks.downloads))
    }

    /// Where [`Page::downloads`] come from, for a host that waits for the answer
    /// to a dialog and cannot ask the page meanwhile. They keep connections to
    /// their servers until someone takes them.
    pub fn arrivals(&self) -> Arrivals {
        self.tabs.asks.downloads.clone()
    }

    /// Saves something as if the user had followed a link to it on this page.
    pub fn download(&mut self, url: Url) {
        let network = Network::new(&self.session);
        let request = Request { client: self.url().cloned(), ..Request::get(url, None) };
        self.tabs.asks.download(request, None, network, self.signal.clone());
    }

    /// The control that the user wants to give files to, once. The answer goes
    /// to [`Page::give_files`].
    pub fn file_request(&mut self) -> Option<FileRequest> {
        let request = self.tabs.asks.files.take()?;
        self.wants_files = Some((self.shown.id, request.node));
        Some(request)
    }

    /// Gives the files that the user chose to the control that asked last, or none if
    /// the user chose nothing.
    pub fn give_files(&mut self, files: Vec<ChosenFile>) {
        self.note_typing();
        let wanted: Option<(u64, NodeId)> = self.wants_files.take();
        // The page may show another document by now.
        if let Some((_, node)) = wanted.filter(|(id, _)| *id == self.shown.id) {
            let scripts = self.shown.scripts();
            give_files(&mut scripts.vm, &scripts.world, node, files);
            self.after_scripts();
        }
    }

    /// The scripts that want to read the clipboard since the last call. Their
    /// site is that of the page. They wait until they are told what is in it,
    /// or nothing if the user minds.
    pub fn clipboard_requests(&mut self) -> Vec<Tell> {
        self.tabs.asks.pastes.take()
    }

    /// Lets scripts copy pictures, and read them and markup. The host then has
    /// to look at [`Page::copied_item`] and [`Page::clip_item_requests`] as well.
    /// Without this, pictures are refused, and scripts only read text.
    pub fn set_has_clip_items(&mut self, has_clip_items: bool) {
        self.tabs.asks.has_clip_items.set(has_clip_items);
    }

    /// The same as [`Page::clipboard_requests`], for scripts that want all that
    /// is in the clipboard. The user has to be asked just the same.
    pub fn clip_item_requests(&mut self) -> Vec<TellItem> {
        self.tabs.asks.item_pastes.take()
    }

    /// What plays or is paused here, if the keys of the system should be for it.
    pub fn now_playing(&self) -> Option<NowPlaying> {
        self.shown.scripts.as_ref()?.world.sessions.now_playing()
    }

    /// Does what the user wants with that.
    pub fn media_command(&mut self, command: MediaCommand) {
        if let Some(scripts) = &mut self.shown.scripts {
            media_command(&mut scripts.vm, &scripts.world, command);
            self.after_scripts();
        }
    }

    /// What a script put into the clipboard since the last call, if a picture is
    /// in it. It takes the place of what [`Page::copied`] tells.
    pub fn copied_item(&mut self) -> Option<ClipItem> {
        self.tabs.asks.copied_item.take()
    }

    /// Lets pages do what needs a permission, if this says so. Without it, they
    /// may not even ask.
    pub fn set_permits(&mut self, permits: Option<Permits>) {
        self.tabs.asks.permits.replace(permits);
    }

    /// Says that what was given to [`Page::set_permits`] tells something else
    /// now.
    pub fn permits_changed(&mut self) {
        if let Some(scripts) = &mut self.shown.scripts {
            permits_changed(&mut scripts.vm, &scripts.world);
            self.after_scripts();
        }
    }

    /// What scripts want to be allowed since the last call. The question is
    /// about the site of the page, also if it lets a frame of another one ask.
    pub fn permission_requests(&mut self) -> Vec<(Permission, TellPermit)> {
        self.tabs.asks.questions.take()
    }

    /// Scripts that want to know where the user is, and may, since the last
    /// call.
    pub fn seekers(&mut self) -> Vec<Seeker> {
        self.tabs.asks.seekers.take()
    }

    /// What scripts want the system to show, and may, since the last call.
    pub fn notices(&mut self) -> Vec<NoticeOrder> {
        self.tabs.asks.notices.take()
    }

    /// Scripts that want to know which cameras and microphones there are, since
    /// the last call. They get to know less than they are told.
    pub fn device_lists(&mut self) -> Vec<TellDevices> {
        self.tabs.asks.device_lists.take()
    }

    /// The cameras and microphones that scripts want to use, and may, since the
    /// last call.
    pub fn openings(&mut self) -> Vec<Opening> {
        self.tabs.asks.openings.take()
    }

    /// Whether the page uses a camera, and a microphone.
    pub fn recording(&self) -> [bool; 2] {
        self.shown.scripts.as_ref().map_or([false; 2], |scripts| scripts.world.tracks.recording())
    }

    /// Says that a camera or microphone was plugged in or taken out.
    pub fn devices_changed(&mut self) {
        if let Some(scripts) = &mut self.shown.scripts {
            devices_changed(&mut scripts.vm, &scripts.world);
            self.after_scripts();
        }
    }

    /// Tells the page what became of something that it showed.
    pub fn noticed(&mut self, id: u64, what: Noticed) {
        if let Some(scripts) = &mut self.shown.scripts {
            noticed(&mut scripts.vm, &scripts.world, id, what);
            self.after_scripts();
        }
    }

    /// What a script put into the clipboard since the last call.
    pub fn copied(&mut self) -> Option<Clip> {
        self.tabs.asks.copied.take()
    }

    /// The `<select>` that wants its options to be shown, once. The answer goes
    /// to [`Page::pick`].
    pub fn choice_request(&mut self) -> Option<ChoiceRequest> {
        let request = self.tabs.asks.choices.take()?;
        self.wants_choice = Some((self.shown.id, request.node));
        Some(request)
    }

    /// Selects an option of the `<select>` that asked last.
    pub fn pick(&mut self, option: NodeId) {
        if let Some((_, select)) = self.wants_choice.take().filter(|(id, _)| *id == self.shown.id) {
            let scripts = self.shown.scripts();
            pick_choice(&mut scripts.vm, &scripts.world, select, option);
            self.after_scripts();
        }
    }

    /// The control that wants something chosen for it, once. The answer goes to
    /// [`Page::give_value`].
    pub fn picker_request(&mut self) -> Option<PickerRequest> {
        let request = self.tabs.asks.picker.take()?;
        self.wants_value = Some((self.shown.id, request.node));
        Some(request)
    }

    /// What to tell the user next to a control, once. It can go away as soon as
    /// the user does something.
    pub fn problem(&mut self) -> Option<Problem> {
        self.tabs.asks.problem.take()
    }

    /// Gives a value to the control that asked last. More can follow until one is
    /// final.
    pub fn give_value(&mut self, value: &str, is_final: bool) {
        self.note_typing();
        if let Some((_, node)) = self.wants_value.filter(|(id, _)| *id == self.shown.id) {
            if is_final {
                self.wants_value = None;
            }
            let scripts = self.shown.scripts();
            give_value(&mut scripts.vm, &scripts.world, node, value, is_final);
            self.after_scripts();
        }
    }

    /// Whether a script may want to keep the user from leaving. This is quick.
    pub fn may_object(&mut self) -> bool {
        self.shown.scripts.as_mut().is_some_and(|scripts| may_object(&mut scripts.vm, &scripts.world))
    }

    /// Whether the page can go without anybody losing something, if it is loaded again once
    /// somebody looks at it.
    pub fn may_rest(&mut self) -> bool {
        let is_busy = self.loading.is_some()
            || self.departure.is_some()
            || !self.shown.is_complete()
            || self.shown.view.is_loading()
            || self.shown.failure.is_some()
            || self.shown.sign_in.is_some()
            || self.typed_in == Some(self.shown.id)
            || self.now_playing().is_some();
        let has_to_stay = |scripts: &mut super::Scripts| has_to_stay(&mut scripts.vm, &scripts.world);
        !is_busy && !self.shown.scripts.as_mut().is_some_and(has_to_stay)
    }

    /// Notes that the user put something into the page.
    pub(super) fn note_typing(&mut self) {
        self.typed_in = Some(self.shown.id);
    }

    /// Asks the page whether something is lost when it is closed now.
    pub fn objects(&mut self) -> bool {
        self.may_object() && {
            let scripts = self.shown.scripts();
            objects(&mut scripts.vm, &scripts.world)
        }
    }

    /// Whether to go elsewhere, which the user is asked if the page objects.
    pub(super) fn may_leave(&mut self) -> bool {
        !self.objects() || self.shown.scripts().world.ask(&Dialog::Leave).is_some()
    }

    /// Whom the server of the current page wants to know.
    pub fn sign_in(&self) -> Option<&SignIn> {
        self.shown.sign_in.as_ref()
    }

    /// Tells the server who the user is, and loads the page again. It is told
    /// so with every request, until the last page with the same cookies is gone.
    ///
    /// `asked` is what the user saw. If another server asks by now, it must not
    /// get what was meant for that one.
    pub fn sign_in_as(&mut self, asked: &SignIn, name: &str, password: &str) {
        if let Some(SignIn { url, .. }) = self.shown.sign_in.take_if(|now| now == asked) {
            self.session.services.browser.sign_in(&url, name, password);
            if self.history.is_empty() {
                self.start(navigation_to(url), NavigationKind::New(None));
            } else {
                self.reload();
            }
        }
    }

    pub(super) fn note_challenge(&mut self, realm: Option<String>) {
        let (Some(realm), Some(url)) = (realm, self.shown.url.clone()) else { return };
        let is_again = self.session.services.browser.note_challenge(&url);
        self.shown.sign_in = Some(SignIn { url, realm, is_again });
    }

    pub(super) fn add_download(&self, download: Download) {
        lock(&self.tabs.asks.downloads).push(Ok(download));
    }

    pub(super) fn files_of_navigations(&self) -> Files {
        if self.tabs.asks.saves_files.get() { Files::Unshown } else { Files::Never }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_say_what_for() {
        let answer = |status, value: &str| {
            let mut response = Response::found(Url::parse("https://a.example/").unwrap(), "", Vec::new());
            (response.status, response.headers) = (status, vec![("WWW-Authenticate".into(), value.into())]);
            realm(&response)
        };
        assert_eq!(
            answer(401, "Basic realm=\"The \\ door\", charset=\"UTF-8\"").as_deref(),
            Some("The \\ door")
        );
        assert_eq!(answer(401, "Digest realm=\"a\", basic Realm=b").as_deref(), Some("b"));
        assert_eq!(answer(401, "Basic").as_deref(), Some(""));
        assert_eq!(answer(401, "Bearer realm=\"x\""), None);
        assert_eq!(answer(200, "Basic realm=\"x\""), None);
    }
}
