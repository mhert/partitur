//! The port to the engine that renders widget pages, and the rules of the pages' bridge.
//!
//! [`WidgetHost`] is the command port the UI drives: every method queues a command and returns
//! at once, and what the engine produces later arrives as [`WidgetHostEvent`]s. A view's
//! pictures pass through one [`LatestFrame`]. [`NoWidgetHost`] refuses every widget. The module
//! `host` documents the port in full.
//!
//! [`WidgetBridge`] speaks the MCP Apps protocol with a widget's page, [`LinkGate`] lets a view
//! open one link per click, and [`content_security_policy`] is the policy a page is served
//! with. The module `bridge` documents them in full.
//!
//! The crate depends on no other crate of Partitur, so the engine's crates need nothing of the
//! core. With the `testing` cargo feature, the module `testing` holds the stand-ins tests use.

mod bridge;
mod host;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use bridge::{
    BridgeOut, LINK_PATIENCE, LinkGate, WidgetBridge, WidgetTheme, content_security_policy,
    is_web_link, is_web_origin,
};
pub use host::{
    Damage, LatestFrame, MAX_REGIONS, MouseButton, NoWidgetHost, Picture, Region, ViewId,
    WidgetCursor, WidgetHost, WidgetHostError, WidgetHostEvent, WidgetInput, WidgetPage,
};
