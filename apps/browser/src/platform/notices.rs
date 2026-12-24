//! Notifications of pages in the notification center of macOS, which asks the
//! user as well the first time.

use super::Request;
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSObject, NSSet, NSString, ns_string};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationCategory,
    UNNotificationCategoryOptions, UNNotificationDefaultActionIdentifier,
    UNNotificationDismissActionIdentifier, UNNotificationPresentationOptions, UNNotificationRequest,
    UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use spook_engine::{Notice, Noticed};
use std::sync::{Arc, OnceLock};

type Send = Arc<dyn Fn(Request) + std::marker::Send + Sync>;

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and this has no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Send]
    struct Delegate;

    // SAFETY: There is nothing to uphold for this protocol.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: The methods have the types that the protocol wants, and may be
    // called by any thread.
    #[allow(unsafe_code)]
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Without this, nothing is shown while the browser is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn received(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &DynBlock<dyn Fn()>,
        ) {
            let action = response.actionIdentifier();
            // SAFETY: These are constants.
            let (default, dismiss) =
                unsafe { (UNNotificationDefaultActionIdentifier, UNNotificationDismissActionIdentifier) };
            let what = match () {
                () if &*action == default => Some(Noticed::Clicked),
                () if &*action == dismiss => Some(Noticed::Closed),
                () => None,
            };
            let name = response.notification().request().identifier().to_string();
            if let (Some(what), Some((tab, id))) = (what, ids(&name)) {
                (self.ivars())(Request::Noticed(tab, id, what));
            }
            done.call(());
        }
    }
);

/// What macOS calls it. Those of an earlier run mean nothing to this one.
fn name(tab: u64, id: u64) -> String {
    format!("{}-{tab}-{id}", std::process::id())
}

fn ids(name: &str) -> Option<(u64, u64)> {
    let (tab, id) = name.strip_prefix(&format!("{}-", std::process::id()))?.split_once('-')?;
    Some((tab.parse().ok()?, id.parse().ok()?))
}

/// Whether this is an application. macOS ends anything else that wants to show
/// notifications, and does not tell it where the user is.
pub fn is_application() -> bool {
    static IS: OnceLock<bool> = OnceLock::new();
    *IS.get_or_init(|| {
        let bundle = NSBundle::mainBundle();
        let is_directory = bundle.bundlePath().to_string().ends_with(".app");
        is_directory && bundle.bundleIdentifier().is_some()
    })
}

static DELEGATE: OnceLock<(Retained<Delegate>, Send)> = OnceLock::new();

/// Passes on what the user does with notifications. Call this before the event
/// loop runs, or a click that starts the browser is lost.
#[allow(unsafe_code)]
pub fn listen(send: Send) {
    if !is_application() {
        return;
    }
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let delegate = Delegate::alloc().set_ivars(send.clone());
    // SAFETY: This is how objects are made that NSObject is the parent of.
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // Only a category can say that closing one matters.
    let category = UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        ns_string!("page"),
        &NSArray::new(),
        &NSArray::new(),
        UNNotificationCategoryOptions::CustomDismissAction,
    );
    center.setNotificationCategories(&NSSet::from_retained_slice(&[category]));
    // The center does not keep it alive.
    _ = DELEGATE.set((delegate, send));
}

/// Shows something of a page, with the name of the site, as pages could claim
/// to be anyone.
pub fn show(tab: u64, site: String, notice: Notice) {
    let Some((_, send)) = DELEGATE.get() else { return };
    let id = notice.id;
    let send = send.clone();
    let tell = move |what| send(Request::Noticed(tab, id, what));
    let add = RcBlock::new(move |is_allowed: Bool, _: *mut NSError| {
        if !is_allowed.as_bool() {
            return tell(Noticed::Failed);
        }
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notice.title));
        content.setSubtitle(&NSString::from_str(&site));
        content.setBody(&NSString::from_str(&notice.body));
        content.setCategoryIdentifier(ns_string!("page"));
        if !notice.is_silent {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        let name = NSString::from_str(&name(tab, id));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(&name, &content, None);
        let tell = tell.clone();
        let added = RcBlock::new(move |error: *mut NSError| {
            tell(if error.is_null() { Noticed::Shown } else { Noticed::Failed });
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&added));
    });
    UNUserNotificationCenter::currentNotificationCenter().requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &add,
    );
}

pub fn close(tab: u64, id: u64) {
    if DELEGATE.get().is_some() {
        let names = NSArray::from_retained_slice(&[NSString::from_str(&name(tab, id))]);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removePendingNotificationRequestsWithIdentifiers(&names);
        center.removeDeliveredNotificationsWithIdentifiers(&names);
    }
}
