//! The menu bar, and what macOS asks applications to open.

use super::Request;
use super::menu_bar::{Entry, System, menu_bar as entries};
use crate::commands::{Command, Shortcut};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationWillFinishLaunchingNotification, NSEventModifierFlags, NSEventType, NSMenu,
    NSMenuItem, NSWorkspace,
};
use objc2_foundation::{
    NSAppleEventDescriptor, NSAppleEventManager, NSDictionary, NSNotification, NSNotificationCenter,
    NSNumber, NSObject, NSObjectProtocol, NSString, NSUserDefaults, ns_string,
};
use spook_engine::{Key, Modifiers, Needs};
use std::cell::RefCell;
use std::ffi::{CString, c_char, c_int, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use winit::event_loop::EventLoopBuilder;
use winit::platform::macos::EventLoopBuilderExtMacOS;

struct State {
    /// By the tag of the entry.
    commands: Vec<(Command, Option<Shortcut>)>,
    send: Arc<dyn Fn(Request) + Send + Sync>,
}

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    struct Target;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Target {}

    #[allow(unsafe_code)]
    impl Target {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let tag = usize::try_from(item.tag()).unwrap_or(usize::MAX);
            let Some((command, shortcut)) = self.ivars().commands.get(tag) else { return };
            let event = NSApplication::sharedApplication(self.mtm()).currentEvent();
            let is_key = event.is_some_and(|event| event.r#type() == NSEventType::KeyDown);
            let request = match shortcut.filter(|_| is_key) {
                Some(shortcut) => Request::Key(key(shortcut)),
                None => Request::Run(command.clone()),
            };
            (self.ivars().send)(request);
        }

        #[unsafe(method(open:reply:))]
        fn open(&self, event: &NSAppleEventDescriptor, _reply: &NSAppleEventDescriptor) {
            // SAFETY: This is the declared type of the method.
            let what: Option<Retained<NSAppleEventDescriptor>> =
                unsafe { msg_send![event, paramDescriptorForKeyword: code(*b"----")] };
            let Some(what) = what else { return };
            // Any text can be taken for the name of a file.
            // SAFETY: This is the declared type of the method.
            let class: u32 = unsafe { msg_send![event, eventClass] };
            let is_address = class == code(*b"GURL");
            let read = |one: &NSAppleEventDescriptor| {
                let file = one.fileURLValue().filter(|_| !is_address).and_then(|url| url.absoluteString());
                file.or_else(|| one.stringValue()).map(|text| text.to_string())
            };
            let list = (1..=what.numberOfItems()).filter_map(|index| read(&*what.descriptorAtIndex(index)?));
            let mut addresses: Vec<String> = list.collect();
            if addresses.is_empty() {
                addresses.extend(read(&what));
            }
            (self.ivars().send)(Request::Open(addresses));
        }

        #[unsafe(method(launch:))]
        fn launch(&self, _: &NSNotification) {
            take_over_opening(self);
        }
    }
);

/// Such codes are how Apple events name things.
fn code(name: [u8; 4]) -> u32 {
    u32::from_be_bytes(name)
}

/// The key press that a shortcut stands for.
fn key(shortcut: Shortcut) -> Key {
    let code = match shortcut.key {
        "[" => "BracketLeft".to_owned(),
        "]" => "BracketRight".to_owned(),
        "+" | "=" => "Equal".to_owned(),
        "-" => "Minus".to_owned(),
        "tab" => "Tab".to_owned(),
        key if key.chars().all(|c| c.is_ascii_digit()) => format!("Digit{key}"),
        key => format!("Key{}", key.to_uppercase()),
    };
    let key = match shortcut.key {
        "tab" => "Tab".to_owned(),
        key if shortcut.shift => key.to_uppercase(),
        key => key.to_owned(),
    };
    let modifiers = Modifiers {
        shift: shortcut.shift,
        control: shortcut.control,
        alt: shortcut.alt,
        meta: shortcut.primary,
    };
    Key { key, code, repeat: false, modifiers }
}

#[allow(unsafe_code)]
pub fn set_up<T>(builder: &mut EventLoopBuilder<T>) {
    builder.with_default_menu(false);
    // Keys that are held repeat. The accents that macOS offers instead would
    // be lost, as winit does not pass on which one was chosen.
    let no = NSNumber::new_bool(false);
    let values = NSDictionary::from_slices(&[ns_string!("ApplePressAndHoldEnabled")], &[no.as_ref()]);
    // SAFETY: The value is a number, which defaults can have.
    unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&values) };
}

/// Has macOS check a file before it is opened for the first time, and ask the
/// user, as it is from the internet.
#[allow(unsafe_code)]
pub fn mark_as_foreign(path: &Path) -> std::io::Result<()> {
    unsafe extern "C" {
        fn setxattr(
            path: *const c_char,
            name: *const c_char,
            value: *const c_void,
            size: usize,
            position: u32,
            options: c_int,
        ) -> c_int;
    }
    let path = CString::new(path.as_os_str().as_bytes())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    // Flags, the time and the application, as other browsers write them.
    let value = format!("0081;{now:08x};Spook;");
    // SAFETY: This is how <sys/xattr.h> declares it. Both texts end with a
    // zero, and the value is as long as it says.
    let result = unsafe {
        setxattr(path.as_ptr(), c"com.apple.quarantine".as_ptr(), value.as_ptr().cast(), value.len(), 0, 0)
    };
    if result == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// What the user asked for in the settings of the system.
pub fn needs() -> Needs {
    let workspace = NSWorkspace::sharedWorkspace();
    Needs {
        less_motion: workspace.accessibilityDisplayShouldReduceMotion(),
        more_contrast: workspace.accessibilityDisplayShouldIncreaseContrast(),
        forced_colors: false,
    }
}

thread_local! {
    /// Neither menu entries nor the event manager keep it alive.
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
}

/// Passes on what the system wants. Call this before the event loop runs.
#[allow(unsafe_code)]
pub fn listen(send: impl Fn(Request) + Send + Sync + 'static) {
    let Some(main) = MainThreadMarker::new() else { return };
    let send = Arc::new(send);
    super::notices::listen(send.clone());
    super::media_keys::listen(send.clone());
    #[cfg(not(test))]
    super::capture::listen(send.clone());
    let mut commands = Vec::new();
    for (_, entries) in entries() {
        for entry in entries {
            if let Entry::Command(_, command) = entry {
                let shortcut = Shortcut::of(&command);
                commands.push((command, shortcut));
            }
        }
    }
    let target = Target::alloc(main).set_ivars(State { commands, send });
    // SAFETY: This is how objects are made that NSObject is the parent of.
    let target: Retained<Target> = unsafe { msg_send![super(target), init] };
    // AppKit takes what was opened to launch the application right after this
    // notification, and shows an error if nobody else does.
    //
    // SAFETY: The target has a method of this name for a notification, and
    // lives for as long as the application.
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &target,
            sel!(launch:),
            Some(NSApplicationWillFinishLaunchingNotification),
            None,
        );
    }
    TARGET.set(Some(target));
}

/// Has the system say what to open.
#[allow(unsafe_code)]
fn take_over_opening(target: &Target) {
    let events = NSAppleEventManager::sharedAppleEventManager();
    for (class, id) in [(*b"GURL", *b"GURL"), (*b"aevt", *b"odoc")] {
        // SAFETY: The target has a method of this name for an event and its
        // reply, and lives for as long as the application.
        unsafe {
            let _: () = msg_send![
                &events,
                setEventHandler: target,
                andSelector: sel!(open:reply:),
                forEventClass: code(class),
                andEventID: code(id),
            ];
        }
    }
}

/// Shows the menu bar. Call this once the application runs, after [`listen`].
#[allow(unsafe_code)]
pub fn menu_bar() {
    let Some(main) = MainThreadMarker::new() else { return };
    let Some(target) = TARGET.with_borrow(Clone::clone) else { return };
    let app = NSApplication::sharedApplication(main);
    let bar = NSMenu::new(main);
    let mut tag = 0;
    for (title, entries) in entries() {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &NSString::from_str(title));
        menu.setAutoenablesItems(false);
        for entry in entries {
            let item = match entry {
                Entry::Line => NSMenuItem::separatorItem(main),
                Entry::Command(title, command) => {
                    let item = item(main, title, sel!(choose:), Shortcut::of(&command));
                    item.setTag(tag);
                    tag += 1;
                    // SAFETY: The target has a method of this name that takes
                    // the entry.
                    unsafe { item.setTarget(Some(&target)) };
                    item
                }
                Entry::System(title, action) => system_item(main, &app, title, action),
            };
            menu.addItem(&item);
        }
        let holder = NSMenuItem::new(main);
        holder.setSubmenu(Some(&menu));
        bar.addItem(&holder);
        if title == "Window" {
            app.setWindowsMenu(Some(&menu));
        }
    }
    app.setMainMenu(Some(&bar));
}

#[allow(unsafe_code)]
fn item(
    main: MainThreadMarker,
    title: &str,
    action: Sel,
    shortcut: Option<Shortcut>,
) -> Retained<NSMenuItem> {
    let keys = shortcut.map_or(String::new(), |shortcut| match shortcut.key {
        "tab" => "\t".to_owned(),
        key => key.to_owned(),
    });
    // SAFETY: All callers pass methods that take the entry, or nothing.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(main),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(&keys),
        )
    };
    if let Some(shortcut) = shortcut {
        let mut flags = NSEventModifierFlags::empty();
        for (is_held, flag) in [
            (shortcut.primary, NSEventModifierFlags::Command),
            (shortcut.shift, NSEventModifierFlags::Shift),
            (shortcut.control, NSEventModifierFlags::Control),
            (shortcut.alt, NSEventModifierFlags::Option),
        ] {
            if is_held {
                flags |= flag;
            }
        }
        item.setKeyEquivalentModifierMask(flags);
    }
    item
}

/// An entry that AppKit handles itself.
#[allow(unsafe_code)]
fn system_item(
    main: MainThreadMarker,
    app: &NSApplication,
    title: &str,
    action: System,
) -> Retained<NSMenuItem> {
    let hide = Shortcut { primary: true, shift: false, control: false, alt: false, key: "h" };
    let (selector, shortcut) = match action {
        System::About => (sel!(orderFrontStandardAboutPanel:), None),
        System::Hide => (sel!(hide:), Some(hide)),
        System::HideOthers => (sel!(hideOtherApplications:), Some(Shortcut { alt: true, ..hide })),
        System::ShowAll => (sel!(unhideAllApplications:), None),
        System::Zoom => (sel!(performZoom:), None),
        System::BringAllToFront => (sel!(arrangeInFront:), None),
    };
    let item = item(main, title, selector, shortcut);
    if action != System::Zoom {
        let app: &AnyObject = app;
        // SAFETY: NSApplication has all of these. Without a target, the window
        // in front is asked.
        unsafe { item.setTarget(Some(app)) };
    }
    item
}
