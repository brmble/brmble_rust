//! Development tools for automated audio tests. Never part of a release.
//!
//! The network impairment proxy and the headless peer: see the README of this crate. The rest is for
//! tests of the client: a small server and a router.

pub mod fake_server;
pub mod network;
pub mod peer;
pub mod profiles;
pub mod proxy;
pub mod relay;
pub mod trace;
