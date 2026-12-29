//! The window of Brmble. See `docs/research/04-app.md`.
//!
//! | Module | Contents |
//! |---|---|
//! | [`model`] | All that the window shows, and the words for it |
//! | [`words`], [`notice`] | What it says when something is wrong, and how it shows foreign text |
//! | [`link`] | Intents to the worker, models and signs of life back |
//! | [`worker`], [`files`] | The real client, and everything on the disk |
//! | [`accounts`] | Who we are on a server |
//! | [`chat`] | What people wrote since we came, in memory only, and what of it is new |
//! | [`sound`] | Devices to choose from, why one does not work, how loud somebody is |
//! | [`key`] | What the talk key does, why the microphone closed, how a choice ended |
//! | `keyboard` | An imagined keyboard, for tests and the feature `driver` only |
//! | [`demo`] | A made-up server, to look at every state |
//! | [`update`] | A new version: when to look for it, and what may happen now |
//! | `view` | The window itself, on Windows only |
//!
//! The window says about our own voice only what the engine confirmed. A click changes nothing by
//! itself, and without signs of life from the worker the window says that it does not know.

#[cfg(all(feature = "driver", not(debug_assertions)))]
compile_error!(
    "the feature `driver` lets other programs click in the window, so no release build has it"
);

pub mod accounts;
pub mod chat;
pub mod demo;
pub mod files;
pub mod key;
#[cfg(any(test, feature = "driver"))]
pub mod keyboard;
pub mod link;
pub mod model;
pub mod notice;
pub mod sound;
pub mod update;
#[cfg(windows)]
pub mod view;
pub mod words;
pub mod worker;
