//! Notifications in the system's notification centre (macOS), and what
//! was clicked in them. Elsewhere, and when not run from an app bundle
//! (`cargo run`), nothing is shown.

use tokio::sync::mpsc::UnboundedReceiver;

/// Listen for clicks: each gives the id the notification was posted with.
/// None where there are no notifications.
pub fn start() -> Option<UnboundedReceiver<String>> {
    #[cfg(target_os = "macos")]
    return mac::start();
    #[cfg(not(target_os = "macos"))]
    None
}

/// Show one, asking for permission the first time. One posted with the id
/// of one still shown takes its place.
pub fn post(id: &str, title: &str, subtitle: &str, body: &str) {
    #[cfg(target_os = "macos")]
    mac::post(id, title, subtitle, body);
    #[cfg(not(target_os = "macos"))]
    let _ = (id, title, subtitle, body);
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::sync::{Mutex, OnceLock};

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{AnyThread, class, define_class, msg_send};
    use objc2_foundation::{NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNUserNotificationCenter, UNUserNotificationCenterDelegate,
    };
    use tokio::sync::mpsc;

    static CLICKED: OnceLock<Mutex<mpsc::UnboundedSender<String>>> = OnceLock::new();

    thread_local! {
        // The centre holds its delegate weakly: it lives for the whole run.
        static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; no Drop impl.
        #[unsafe(super(NSObject))]
        #[name = "ThumbiNoticesDelegate"]
        struct Delegate;

        unsafe impl NSObjectProtocol for Delegate {}

        unsafe impl UNUserNotificationCenterDelegate for Delegate {
            /// Shown even while Thumbi is in front.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                done: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                done.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List,));
            }

            /// Clicked: say which.
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                done: &DynBlock<dyn Fn()>,
            ) {
                let id = response.notification().request().identifier().to_string();
                if let Some(tx) = CLICKED.get() {
                    let _ = tx.lock().unwrap().send(id);
                }
                done.call(());
            }
        }
    );

    /// The notification centre, where there is one: it needs to be run
    /// from an app bundle, and throws otherwise (a dev build has an
    /// identifier too, from its embedded Info.plist).
    fn center() -> Option<Retained<UNUserNotificationCenter>> {
        let bundle: Option<Retained<AnyObject>> =
            unsafe { msg_send![class!(NSBundle), mainBundle] };
        let bundle = bundle?;
        let id: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundleIdentifier] };
        let path: Option<Retained<NSString>> = unsafe { msg_send![&*bundle, bundlePath] };
        (id.is_some() && path?.to_string().ends_with(".app"))
            .then(UNUserNotificationCenter::currentNotificationCenter)
    }

    pub fn start() -> Option<mpsc::UnboundedReceiver<String>> {
        let center = center()?;
        let (tx, rx) = mpsc::unbounded_channel();
        CLICKED.set(Mutex::new(tx)).ok()?;
        let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        DELEGATE.with(|d| *d.borrow_mut() = Some(delegate));
        Some(rx)
    }

    pub fn post(id: &str, title: &str, subtitle: &str, body: &str) {
        let Some(center) = center() else {
            return;
        };
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        if !subtitle.is_empty() {
            content.setSubtitle(&NSString::from_str(subtitle));
        }
        content.setBody(&NSString::from_str(body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(id),
            &content,
            None,
        );
        // Asked once; later the answer comes back at once.
        let to = center.clone();
        let then = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            if granted.as_bool() {
                to.addNotificationRequest_withCompletionHandler(&request, None);
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &then,
        );
    }
}
