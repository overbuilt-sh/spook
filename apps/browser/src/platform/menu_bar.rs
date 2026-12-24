//! What is in the menu bar, for systems that have one.

use crate::commands::Command;
use crate::ui::Screen;

/// An entry of the menu bar.
pub enum Entry {
    Command(&'static str, Command),
    /// Something that the system does itself.
    System(&'static str, System),
    Line,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum System {
    About,
    Hide,
    HideOthers,
    ShowAll,
    Zoom,
    BringAllToFront,
}

pub fn menu_bar() -> Vec<(&'static str, Vec<Entry>)> {
    use Command as C;
    use Entry::{Line, System as S};
    let command = Entry::Command;
    vec![
        (
            "Spook",
            vec![
                S("About Spook", System::About),
                Line,
                command("Settings…", C::Screen(Screen::Settings)),
                Line,
                S("Hide Spook", System::Hide),
                S("Hide Others", System::HideOthers),
                S("Show All", System::ShowAll),
                Line,
                command("Quit Spook", C::Quit),
            ],
        ),
        (
            "File",
            vec![
                command("New Tab", C::NewTab),
                command("New Window", C::NewWindow { is_private: false }),
                command("New Private Window", C::NewWindow { is_private: true }),
                command("Reopen Closed Tab", C::ReopenTab),
                command("Open Address…", C::EditAddress),
                Line,
                command("Close Tab", C::CloseTab(None)),
                command("Close Window", C::CloseWindow),
                Line,
                command("Save as PDF…", C::SavePages),
                command("Print…", C::Print),
            ],
        ),
        (
            "Edit",
            vec![
                command("Undo", C::Undo),
                command("Redo", C::Redo),
                Line,
                command("Cut", C::Cut),
                command("Copy", C::Copy),
                command("Paste", C::Paste),
                command("Select All", C::SelectAll),
                Line,
                command("Find in Page…", C::Find),
                command("Find Next", C::FindNext),
                command("Find Previous", C::FindPrevious),
            ],
        ),
        (
            "View",
            vec![
                command("Reload This Page", C::Reload),
                command("Stop", C::Stop),
                Line,
                command("Actual Size", C::ZoomReset),
                command("Zoom In", C::ZoomIn),
                command("Zoom Out", C::ZoomOut),
                Line,
                command("Tabs at the Side or Top", C::Column(None)),
                command("Names or Icons of Tabs at the Side", C::ToggleIcons),
                Line,
                command("Caret Browsing", C::CaretBrowsing),
                command("View Source", C::ViewSource),
                command("Full Screen", C::FullScreen),
            ],
        ),
        (
            "History",
            vec![
                command("Back", C::Back),
                command("Forward", C::Forward),
                Line,
                command("Show History", C::Screen(Screen::History)),
                command("Import History…", C::ImportHistory),
            ],
        ),
        (
            "Bookmarks",
            vec![
                command("Bookmark This Page", C::BookmarkPage),
                command("Show Bookmarks", C::Screen(Screen::Bookmarks)),
                command("Bookmarks Bar", C::ToggleBookmarks),
                Line,
                command("Import…", C::ImportBookmarks),
            ],
        ),
        (
            "Spaces",
            vec![
                command("Show Spaces…", C::SpacesMenu),
                command("Next Space", C::NextSpace),
                command("Previous Space", C::PreviousSpace),
                Line,
                command("New Space…", C::NewSpace),
                command("Edit This Space…", C::EditSpace),
            ],
        ),
        (
            "Window",
            vec![
                command("Downloads", C::Screen(Screen::Downloads)),
                Line,
                command("Minimize", C::Minimize),
                S("Zoom", System::Zoom),
                Line,
                command("Next Tab", C::NextTab),
                command("Previous Tab", C::PreviousTab),
                command("Move Tab to New Window", C::PartTab(None)),
                command("Merge All Windows", C::MergeWindows),
                Line,
                S("Bring All to Front", System::BringAllToFront),
            ],
        ),
    ]
}
