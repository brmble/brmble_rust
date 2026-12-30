//! Development tools for automated audio tests. Never part of a release.
//!
//! The network impairment proxy, the headless peer and the simulator: see the README of this crate.
//! The rest is for tests of the client: a small server and a router.

pub mod echo;
pub mod fake_chat;
pub mod fake_server;
pub mod network;
pub mod official_server;
pub mod path;
pub mod peer;
pub mod profiles;
pub mod proxy;
pub mod relay;
pub mod sim;
pub mod suppression;
pub mod trace;
pub mod window;
