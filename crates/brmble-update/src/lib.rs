//! How Brmble finds a new version of itself, and knows that it is ours.
//!
//! | Module | Contents |
//! |---|---|
//! | [`version`] | The versions of our releases, and which one is higher |
//! | [`releases`] | Which release of GitHub's list is new for us, and where its files are |
//! | [`signed`] | The small signed file of a release |
//!
//! **Nothing that comes from the network counts before the signature is right.** The list of releases
//! only says where to look. The version, the name, the size and the hash come from the signed file.
//!
//! None of this does any input or output, and nothing uses it yet.

pub mod releases;
pub mod signed;
pub mod version;

pub use version::Version;
