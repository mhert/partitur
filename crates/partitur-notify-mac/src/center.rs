//! The notification centre, its delegate and the blocks it answers through.

use std::sync::Arc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};

/// Why the notification centre cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The process does not run from an application bundle, which has no notification centre.
    #[error("notifications need Partitur to run from its application bundle")]
    NoBundle,
}

/// Hears of a click on the notification whose request has the identifier given.
pub type Clicked = Box<dyn Fn(&str) + Send + Sync>;

/// Hears that the centre refused something, for the reason given last: the request with the
/// identifier given first, or, without one, notifications altogether.
pub type Failed = Box<dyn Fn(Option<&str>, &str) + Send + Sync>;

/// What the centre calls later, from whichever thread it answers on.
pub struct Handlers {
    /// The user clicked a notification.
    pub clicked: Clicked,
    /// The centre refused a request, or notifications altogether.
    pub failed: Failed,
}

impl std::fmt::Debug for Handlers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handlers").finish_non_exhaustive()
    }
}

define_class!(
    // SAFETY: `NSObject` has no subclassing requirements, and the class does not implement
    // `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "PartiturNotificationDelegate"]
    #[ivars = Arc<Handlers>]
    struct Delegate;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: both methods have the signatures `UNUserNotificationCenterDelegate` declares, and
    // each calls its completion handler exactly once, as the protocol asks.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// Shows a notification as a banner and in the list also while Partitur is frontmost,
        /// where the centre would otherwise show nothing.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List,));
        }

        /// Tells a click on a notification, with the identifier of its request.
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &DynBlock<dyn Fn()>,
        ) {
            if is_click(response) {
                let identifier = response.notification().request().identifier();
                (self.ivars().clicked)(&identifier.to_string());
            }
            completion.call(());
        }
    }
);

impl Delegate {
    /// A delegate that reports to `handlers`.
    #[expect(
        unsafe_code,
        reason = "initialising an object of a class defined here is a message to its superclass"
    )]
    fn new(handlers: Arc<Handlers>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(handlers);
        // SAFETY: `init` is `NSObject`'s initialiser, which takes no arguments and returns the
        // initialised object.
        unsafe { msg_send![super(this), init] }
    }
}

/// Whether `response` is the notification's default action, a click on it.
#[expect(
    unsafe_code,
    reason = "the framework's constant is an extern static, which is unsafe to read"
)]
fn is_click(response: &UNNotificationResponse) -> bool {
    // SAFETY: the constant is initialised by the framework when it is loaded and never
    // written afterwards.
    let default = unsafe { UNNotificationDefaultActionIdentifier };
    response.actionIdentifier().isEqualToString(default)
}

/// What `error`, as a completion handler is handed it, says; `None` for no error.
#[expect(
    unsafe_code,
    reason = "a completion handler is handed its error as a raw pointer"
)]
fn describe(error: *mut NSError) -> Option<String> {
    // SAFETY: the centre hands its completion handlers either nil or a valid `NSError` that
    // lives for the duration of the call, which this reference does not outlive.
    let error = unsafe { error.as_ref() }?;
    Some(error.localizedDescription().to_string())
}

/// The notification centre of the running application.
pub struct UserNotifications {
    center: Retained<UNUserNotificationCenter>,
    /// The centre holds its delegate weakly, so it is kept here.
    _delegate: Retained<Delegate>,
    handlers: Arc<Handlers>,
}

impl std::fmt::Debug for UserNotifications {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserNotifications").finish_non_exhaustive()
    }
}

impl UserNotifications {
    /// Takes the application's notification centre, makes `handlers` hear of its clicks and
    /// asks the user's permission to show notifications. The answer arrives later: a refusal
    /// goes to [`Handlers::failed`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoBundle`] when the process does not run from an application bundle.
    pub fn connect(handlers: Handlers) -> Result<Self, Error> {
        // Asking for the centre without a bundle raises an Objective-C exception.
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return Err(Error::NoBundle);
        }
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let handlers = Arc::new(handlers);
        let delegate = Delegate::new(Arc::clone(&handlers));
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let answered = RcBlock::new({
            let handlers = Arc::clone(&handlers);
            move |granted: Bool, error: *mut NSError| {
                if let Some(reason) = describe(error) {
                    (handlers.failed)(
                        None,
                        &format!("could not ask to show notifications: {reason}"),
                    );
                } else if !granted.as_bool() {
                    (handlers.failed)(
                        None,
                        "notifications are not allowed for Partitur in System Settings",
                    );
                }
            }
        });
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
            &answered,
        );
        Ok(Self {
            center,
            _delegate: delegate,
            handlers,
        })
    }

    /// Asks the centre to show a notification with `title` and `body` under `identifier`, in
    /// place of any delivered or pending under it. A request the centre cannot add goes to
    /// [`Handlers::failed`] with the identifier.
    pub fn post(&self, identifier: &str, title: &str, body: &str) {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(title));
        content.setBody(&NSString::from_str(body));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(identifier),
            &content,
            // Without a trigger the notification is delivered at once.
            None,
        );
        let added = RcBlock::new({
            let (handlers, identifier) = (Arc::clone(&self.handlers), identifier.to_owned());
            move |error: *mut NSError| {
                if let Some(reason) = describe(error) {
                    (handlers.failed)(
                        Some(&identifier),
                        &format!("could not show a notification: {reason}"),
                    );
                }
            }
        });
        self.center
            .addNotificationRequest_withCompletionHandler(&request, Some(&added));
    }

    /// Takes away the notification under `identifier`, delivered or still pending.
    pub fn remove(&self, identifier: &str) {
        let identifiers = NSArray::from_retained_slice(&[NSString::from_str(identifier)]);
        self.center
            .removePendingNotificationRequestsWithIdentifiers(&identifiers);
        self.center
            .removeDeliveredNotificationsWithIdentifiers(&identifiers);
    }
}
