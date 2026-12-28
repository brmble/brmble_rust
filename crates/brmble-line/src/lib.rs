//! Measures which packets a real line loses, in both directions, with packets as large as our voice. See the README.
//!
//! Everything that decides something is here, and does no I/O and reads no clock: [`server`] and [`client`]. The two
//! programs in `src/bin` only have the sockets, the clock and the files.
//!
//! **No platform code, with one exception:** [`awake`].

pub mod awake;
pub mod client;
pub mod code;
pub mod packet;
pub mod record;
pub mod server;
