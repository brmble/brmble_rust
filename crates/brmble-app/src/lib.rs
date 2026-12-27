//! The window of Brmble. See `docs/research/04-app.md`.
//!
//! | Module | Contents |
//! |---|---|
//! | [`model`] | All that the window shows, and the words for it |
//! | [`words`], [`notice`] | What it says when something is wrong, and how it shows foreign text |
//! | [`link`] | Intents to the worker, models and signs of life back |
//! | [`worker`], [`files`] | The real client, and everything on the disk |
//! | [`accounts`] | Who we are on a server |
//! | [`sound`] | Devices to choose from, why one does not work, how loud somebody is |
//! | [`demo`] | A made-up server, to look at every state |
//! | `view` | The window itself, on Windows only |
//!
//! The window says about our own voice only what the engine confirmed. A click changes nothing by
//! itself, and without signs of life from the worker the window says that it does not know.

#[cfg(all(feature = "driver", not(debug_assertions)))]
compile_error!(
    "the feature `driver` lets other programs click in the window, so no release build has it"
);

pub mod accounts;
pub mod demo;
pub mod files;
pub mod link;
pub mod model;
pub mod notice;
pub mod sound;
#[cfg(windows)]
pub mod view;
pub mod words;
pub mod worker;
