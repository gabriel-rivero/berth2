//! macOS banners that report a click back to the window.
//!
//! `osascript` never reports a click, so a signed bundle posts through
//! UNUserNotificationCenter and receives the response on a delegate. macOS gives
//! an ad-hoc bundle no notification identity, so authorization decides the path:
//! until it is granted, `show` declines and the caller keeps using `osascript`.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;
use crate::log;
use crate::notice::Route;

static INSTALLED: AtomicBool = AtomicBool::new(false);
static AUTHORIZED: AtomicBool = AtomicBool::new(false);
static SOUND: AtomicBool = AtomicBool::new(true);

/// The centre holds its delegate unretained and delivers on its own thread, so
/// the delegate and the proxy both live behind a mutex.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);
static DELEGATE: Mutex<Option<Retained<NotificationDelegate>>> = Mutex::new(None);

define_class!(
    /// Routes a banner click back onto the event loop.
    #[unsafe(super(NSObject))]
    struct NotificationDelegate;

    unsafe impl NSObjectProtocol for NotificationDelegate {}

    unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &block2::DynBlock<dyn Fn()>,
        ) {
            let identifier = response.notification().request().identifier();
            let route = Route::decode(&identifier.to_string());
            let proxy = PROXY.lock().ok().and_then(|slot| slot.clone());
            if let (Some(route), Some(proxy)) = (route, proxy) {
                let _ = proxy.send_event(UserEvent::NotificationActivated { route });
            }
            completion.call(());
        }

        /// Banners are this window's whole point, so they show even while it is
        /// frontmost; `show_notification` drops the one for the visible workspace.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            let options = if SOUND.load(Ordering::SeqCst) {
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::Sound
            } else {
                UNNotificationPresentationOptions::Banner
            };
            completion.call((options,));
        }
    }
);

/// True when the process has a bundle identity the notification system accepts.
pub fn available() -> bool {
    NSBundle::mainBundle().bundleIdentifier().is_some()
}

/// Install the delegate and ask for authorization once. A no-op in an unbundled
/// process, and a refusal leaves `show` declining.
pub fn install(proxy: &EventLoopProxy<UserEvent>) {
    if INSTALLED.swap(true, Ordering::SeqCst) || !available() {
        return;
    }
    if let Ok(mut slot) = PROXY.lock() {
        *slot = Some(proxy.clone());
    }
    let delegate: Retained<NotificationDelegate> =
        unsafe { msg_send![NotificationDelegate::class(), new] };
    let center = UNUserNotificationCenter::currentNotificationCenter();
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    if let Ok(mut slot) = DELEGATE.lock() {
        *slot = Some(delegate);
    }
    let handler = block2::RcBlock::new(|granted: Bool, _error: *mut NSError| {
        AUTHORIZED.store(granted.as_bool(), Ordering::SeqCst);
        if !granted.as_bool() {
            log::line("notifications: no send permission; using osascript");
        }
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &handler,
    );
}

/// Post one banner. False while the bundle has no send permission, so the caller
/// can fall back to `osascript`.
pub fn show(route: &Route, title: &str, body: &str, sound: bool) -> bool {
    if !AUTHORIZED.load(Ordering::SeqCst) {
        return false;
    }
    SOUND.store(sound, Ordering::SeqCst);
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    if sound {
        content.setSound(Some(&UNNotificationSound::defaultSound()));
    }
    let identifier = NSString::from_str(&route.encode());
    let request =
        UNNotificationRequest::requestWithIdentifier_content_trigger(&identifier, &content, None);
    center.addNotificationRequest_withCompletionHandler(&request, None);
    log::line(&format!("notifications: posted {}", route.encode()));
    true
}
