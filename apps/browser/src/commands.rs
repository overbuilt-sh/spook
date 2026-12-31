//! What the browser can be told to do, by its menus, controls and shortcuts.

use crate::bookmarks::BookmarkId;
use crate::downloads::DownloadId;
use crate::pages::{SpaceId, TabId};
use crate::search::Engine;
use crate::settings::Appearance;
use crate::spaces::Color;
use crate::ui::Screen;
use spook_engine::{Key, NodeId, Url};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    NewTab,
    NewWindow {
        is_private: bool,
    },
    /// The active tab, if none is named. The same goes for those below.
    CloseTab(Option<TabId>),
    CloseOtherTabs(TabId),
    CloseWindow,
    ReopenTab,
    DuplicateTab(TabId),
    PinTab(TabId, bool),
    /// Gives a tab a window of its own.
    PartTab(Option<TabId>),
    /// Puts the tabs of all windows into this one.
    MergeWindows,
    SelectTab(TabId),
    /// By its place, from 0.
    SelectPlace(usize),
    SelectLastTab,
    NextTab,
    PreviousTab,
    Back,
    Forward,
    Reload,
    ReloadTab(TabId),
    Stop,
    EditAddress,
    /// Searches in the page.
    Find,
    FindNext,
    FindPrevious,
    CloseFind,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    FullScreen,
    Minimize,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    /// Goes to an address in the active tab.
    Go(Url),
    /// Opens an address in a new tab, which is in front if true.
    Open(Url, bool),
    CopyText(String),
    /// Shows which tabs were kept from opening.
    ShowBlocked,
    Screen(Screen),
    /// Removes one address from the history.
    Forget(String),
    ClearMenu,
    /// Forgets what was seen since then, in seconds since 1970.
    ClearHistory(u64),
    MoreHistory,
    ImportHistory,
    BookmarkPage,
    EditBookmark(BookmarkId),
    BookmarkMenu(BookmarkId),
    /// Shows what is in a folder.
    FolderMenu(BookmarkId),
    /// Shows which folders a bookmark can be put in.
    FoldersMenu(BookmarkId),
    MoveBookmark(BookmarkId, isize),
    PutBookmark(BookmarkId, Option<BookmarkId>),
    DeleteBookmark(BookmarkId),
    NewFolder,
    ImportBookmarks,
    ExportBookmarks,
    /// Shows or hides the bar.
    ToggleBookmarks,
    KnowRisks,
    /// Opens the menu of all spaces.
    SpacesMenu,
    SelectSpace(SpaceId),
    NextSpace,
    PreviousSpace,
    /// Asks for the name of a new one.
    NewSpace,
    /// Changes the name and color of the one that is shown.
    EditSpace,
    SpaceColor(Color),
    /// Takes the name and the color that the user chose.
    KeepSpace,
    AskToDeleteSpace,
    // Settings.
    Appearance(Appearance),
    /// Puts the tabs in a column at the side, or along the top, or where they
    /// are not.
    Column(Option<bool>),
    /// Has the column show names, or only icons.
    ToggleIcons,
    EngineMenu,
    Engine(Engine),
    ChooseDirectory,
    ResetDirectory,
    ClearSitesMenu,
    /// Removes what a site stored, or all of them.
    ForgetSite(Option<String>),
    /// Answers the question that is in front of the page.
    Answer(bool),
    /// Never lets the site of the page read the clipboard.
    NeverAllow,
    /// Forgets what the user said about a site, by its origin.
    ForgetPermissions(String),
    ClearPermissionsMenu,
    /// Forgets what the user said about all of them.
    ClearPermissions,
    /// Has the page ask nothing anymore.
    BlockDialogs,
    /// Chooses an option of a page.
    Pick(TabId, NodeId),
    Print,
    /// Saves the page as a file, as it is on paper.
    SavePages,
    /// Shows how the page is written, in another tab.
    ViewSource,
    /// Goes through pages with a caret, or no longer.
    CaretBrowsing,
    /// Saves what is at an address.
    Download(Url),
    /// Shows or hides the newest ones.
    ToggleDownloads,
    OpenDownload(DownloadId),
    /// Shows it in its directory.
    ShowDownload(DownloadId),
    StopDownload(DownloadId),
    ClearDownloads,
    /// Closes what is open over the page.
    Done,
    /// Opens the menu of the toolbar.
    Menu,
    Quit,
}

impl Command {
    /// Whether a page cannot have the keys of this for itself.
    pub fn is_reserved(&self) -> bool {
        matches!(
            self,
            Self::NewTab
                | Self::NewWindow { .. }
                | Self::CloseTab(_)
                | Self::CloseWindow
                | Self::ReopenTab
                | Self::SelectPlace(_)
                | Self::SelectLastTab
                | Self::NextTab
                | Self::PreviousTab
                | Self::EditAddress
                | Self::FullScreen
                | Self::Minimize
                | Self::SpacesMenu
                | Self::NextSpace
                | Self::PreviousSpace
                | Self::Quit
        )
    }
}

/// Keys for a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    /// Cmd on macOS, and Ctrl elsewhere.
    pub primary: bool,
    pub shift: bool,
    /// The Ctrl key on macOS too.
    pub control: bool,
    pub alt: bool,
    /// As in [`Key::key`], in lowercase.
    pub key: &'static str,
}

const MAC: bool = cfg!(target_os = "macos");

const fn primary(key: &'static str) -> Shortcut {
    Shortcut { primary: true, shift: false, control: false, alt: false, key }
}

const fn shifted(key: &'static str) -> Shortcut {
    Shortcut { shift: true, ..primary(key) }
}

const fn plain(key: &'static str) -> Shortcut {
    Shortcut { primary: false, ..primary(key) }
}

/// All of them. The first one for a command is the one that menus show.
fn table() -> Vec<(Shortcut, Command)> {
    let mut table = vec![
        (primary("t"), Command::NewTab),
        (primary("n"), Command::NewWindow { is_private: false }),
        (shifted("n"), Command::NewWindow { is_private: true }),
        (primary("w"), Command::CloseTab(None)),
        (shifted("w"), Command::CloseWindow),
        (shifted("t"), Command::ReopenTab),
        (primary("l"), Command::EditAddress),
        (primary("r"), Command::Reload),
        (plain("f7"), Command::CaretBrowsing),
        (primary("f"), Command::Find),
        (primary("p"), Command::Print),
        (primary("g"), Command::FindNext),
        (shifted("g"), Command::FindPrevious),
        (primary("0"), Command::ZoomReset),
        (primary("+"), Command::ZoomIn),
        (primary("="), Command::ZoomIn),
        (shifted("+"), Command::ZoomIn),
        (shifted("="), Command::ZoomIn),
        (primary("-"), Command::ZoomOut),
        (primary("z"), Command::Undo),
        (shifted("z"), Command::Redo),
        (primary("x"), Command::Cut),
        (primary("c"), Command::Copy),
        (primary("v"), Command::Paste),
        (shifted("v"), Command::Paste),
        (primary("a"), Command::SelectAll),
        (Shortcut { control: true, ..plain("tab") }, Command::NextTab),
        (Shortcut { control: true, shift: true, ..plain("tab") }, Command::PreviousTab),
        (primary("q"), Command::Quit),
        (primary(","), Command::Screen(Screen::Settings)),
        (primary("d"), Command::BookmarkPage),
        (shifted("b"), Command::ToggleBookmarks),
        (shifted("l"), Command::ToggleIcons),
        (primary("9"), Command::SelectLastTab),
    ];
    const DIGITS: [&str; 8] = ["1", "2", "3", "4", "5", "6", "7", "8"];
    table.extend(DIGITS.iter().enumerate().map(|(place, key)| (primary(key), Command::SelectPlace(place))));
    if MAC {
        table.extend([
            (primary("["), Command::Back),
            (primary("arrowleft"), Command::Back),
            (primary("]"), Command::Forward),
            (primary("arrowright"), Command::Forward),
            (shifted("]"), Command::NextTab),
            (shifted("["), Command::PreviousTab),
            (Shortcut { control: true, ..primary("f") }, Command::FullScreen),
            (primary("m"), Command::Minimize),
            (Shortcut { alt: true, ..primary("s") }, Command::SpacesMenu),
            (Shortcut { alt: true, ..primary("arrowright") }, Command::NextSpace),
            (Shortcut { alt: true, ..primary("arrowleft") }, Command::PreviousSpace),
            (primary("y"), Command::Screen(Screen::History)),
            (Shortcut { alt: true, ..primary("l") }, Command::Screen(Screen::Downloads)),
            (Shortcut { alt: true, ..primary("b") }, Command::Screen(Screen::Bookmarks)),
            (Shortcut { alt: true, ..primary("u") }, Command::ViewSource),
        ]);
    } else {
        table.extend([
            (Shortcut { alt: true, ..plain("arrowleft") }, Command::Back),
            (Shortcut { alt: true, ..plain("arrowright") }, Command::Forward),
            (primary("pagedown"), Command::NextTab),
            (primary("pageup"), Command::PreviousTab),
            (Shortcut { alt: true, ..primary("pagedown") }, Command::NextSpace),
            (Shortcut { alt: true, ..primary("pageup") }, Command::PreviousSpace),
            (primary("h"), Command::Screen(Screen::History)),
            (primary("u"), Command::ViewSource),
            (primary("j"), Command::Screen(Screen::Downloads)),
            (shifted("o"), Command::Screen(Screen::Bookmarks)),
            (plain("f3"), Command::FindNext),
            (Shortcut { shift: true, ..plain("f3") }, Command::FindPrevious),
            (plain("f5"), Command::Reload),
            (plain("f6"), Command::EditAddress),
            (plain("f11"), Command::FullScreen),
        ]);
    }
    table
}

impl Shortcut {
    /// What menus show for a command.
    pub fn of(command: &Command) -> Option<Self> {
        table().into_iter().find(|(_, known)| known == command).map(|(shortcut, _)| shortcut)
    }

    /// The command that keys are for.
    pub fn command(key: &Key) -> Option<Command> {
        table().into_iter().find(|(shortcut, _)| shortcut.matches(key)).map(|(_, command)| command)
    }

    fn matches(&self, key: &Key) -> bool {
        let held = key.modifiers;
        let (primary, control) = if MAC { (held.meta, held.control) } else { (held.control, false) };
        // Ctrl is the primary one elsewhere, also for those that ask for it.
        let wanted = if MAC { (self.primary, self.control) } else { (self.primary || self.control, false) };
        // Shift changes what some keys mean, but not which ones they are.
        let place = match key.code.as_str() {
            "BracketLeft" => "[",
            "BracketRight" => "]",
            "Equal" => "=",
            "Minus" => "-",
            code => code.strip_prefix("Digit").unwrap_or(""),
        };
        (primary, control, held.shift, held.alt) == (wanted.0, wanted.1, self.shift, self.alt)
            && (key.key.to_lowercase() == self.key || place == self.key)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: [(bool, &str); 4] = if MAC {
            [(self.control, "⌃"), (self.alt, "⌥"), (self.shift, "⇧"), (self.primary, "⌘")]
        } else {
            [(self.primary || self.control, "Ctrl+"), (self.alt, "Alt+"), (self.shift, "Shift+"), (false, "")]
        };
        for (_, name) in names.iter().filter(|(is_held, _)| *is_held) {
            f.write_str(name)?;
        }
        match self.key {
            "arrowleft" => f.write_str("←"),
            "arrowright" => f.write_str("→"),
            "tab" => f.write_str(if MAC { "⇥" } else { "Tab" }),
            key => f.write_str(&key.to_uppercase()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_engine::Modifiers;

    fn key(key: &str, code: &str, shift: bool) -> Key {
        let modifiers = Modifiers { meta: MAC, control: !MAC, shift, alt: false };
        Key { key: key.into(), code: code.into(), modifiers, ..Key::default() }
    }

    #[test]
    fn keys_find_their_commands() {
        assert_eq!(Shortcut::command(&key("t", "KeyT", false)), Some(Command::NewTab));
        assert_eq!(Shortcut::command(&key("T", "KeyT", true)), Some(Command::ReopenTab));
        assert_eq!(Shortcut::command(&key("9", "Digit9", false)), Some(Command::SelectLastTab));
        // Digits need Shift on some keyboards.
        assert_eq!(Shortcut::command(&key("é", "Digit2", false)), Some(Command::SelectPlace(1)));
        assert_eq!(Shortcut::command(&key("+", "Equal", true)), Some(Command::ZoomIn));
        assert_eq!(Shortcut::command(&key("k", "KeyK", false)), None);
        let downloads = (!MAC).then_some(Command::Screen(Screen::Downloads));
        assert_eq!(Shortcut::command(&key("j", "KeyJ", false)), downloads);
        let plain = Key { modifiers: Modifiers::default(), ..key("t", "KeyT", false) };
        assert_eq!(Shortcut::command(&plain), None);
    }

    #[test]
    fn no_two_commands_have_the_same_keys() {
        let table = table();
        for (at, (shortcut, _)) in table.iter().enumerate() {
            assert!(table[..at].iter().all(|(other, _)| other != shortcut), "{shortcut}");
        }
    }
}
