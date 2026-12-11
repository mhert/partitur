//! macOS's `UNUserNotificationCenter` behind a safe interface, for Partitur's notifier.
//!
//! [`UserNotifications::connect`] takes the notification centre of the running application,
//! gives it a delegate and asks the user's permission to show notifications.
//! [`post`](UserNotifications::post) adds a notification request under an identifier, which
//! replaces the notification delivered or pending under the same identifier, and
//! [`remove`](UserNotifications::remove) takes both away. The delegate tells a click on a
//! notification, with its request's identifier, to [`Handlers::clicked`], and lets a
//! notification show while Partitur is the frontmost application. What the centre refuses
//! later, a denied permission or a request it could not add, goes to [`Handlers::failed`].
//!
//! The centre only exists for a process that runs from an application bundle: asking for it in
//! any other, such as a `cargo run`, raises an Objective-C exception. So `connect` looks at the
//! main bundle's identifier first and fails with [`Error::NoBundle`] without one.
//!
//! This crate exists because the workspace forbids unsafe code: defining the delegate's class
//! and reading the error a completion handler is handed are unsafe in objc2, so they live here,
//! where `unsafe_code` is denied and each use carries an `#[expect]` with its reason. The crate
//! is empty on every other platform.
//!
//! None of this was run: it was written on Linux and only type-checked for
//! `aarch64-apple-darwin`. Whether the permission prompt appears for the ad hoc signed bundle,
//! whether the delegate set from the notifier's thread receives clicks while the window runs
//! the main run loop, and whether a request under a delivered identifier replaces the banner
//! as documented are to be checked by hand on macOS.

#![cfg(target_os = "macos")]

mod center;

pub use center::{Clicked, Error, Failed, Handlers, UserNotifications};
