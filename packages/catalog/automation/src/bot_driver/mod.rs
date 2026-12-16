//! The browser and the computer as bot tools use them: the node logic (snapshot refs, element
//! actions, navigation policy, desktop gestures) without a flow run around it.
#[cfg(feature = "execute")]
mod browser;
#[cfg(feature = "execute")]
mod computer;
#[cfg(feature = "execute")]
pub mod human;
#[cfg(feature = "execute")]
mod permission;
#[cfg(feature = "execute")]
mod windows;

#[cfg(feature = "execute")]
pub use browser::{
    BotBrowser, BotBrowserOptions, BotChallenge, BotDownload, BotProxy, BotScroll, BotSnapshot,
    BotStep,
};
#[cfg(feature = "execute")]
pub use computer::{
    BotComputer, BotDisplay, BotPointerButton, BotScreen, BotScrollDirection, BotText,
    BotTextMethod,
};
#[cfg(feature = "execute")]
pub use flow_like_browser::surface::{
    SurfaceEvent as BotSurfaceEvent, SurfaceKind as BotSurfaceKind,
};
#[cfg(feature = "execute")]
pub use permission::MissingPermission;
#[cfg(feature = "execute")]
pub use windows::{BotInput, BotWindowOp};
