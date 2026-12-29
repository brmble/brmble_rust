//! Compiles Mumble's own `Mumble.proto` with `protox`, a protobuf compiler in Rust, so nobody needs
//! `protoc` installed.

use prost_types::{
    DescriptorProto,
    field_descriptor_proto::{Label, Type},
};

/// The messages that `control.rs` uses.
const MESSAGES: [&str; 14] = [
    "Authenticate",
    "ChannelRemove",
    "ChannelState",
    "CodecVersion",
    "CryptSetup",
    "PermissionDenied",
    "Ping",
    "Reject",
    "ServerConfig",
    "ServerSync",
    "TextMessage",
    "UserRemove",
    "UserState",
    "Version",
];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/Mumble.proto");
    println!("cargo:rerun-if-changed=proto/MumbleUDP.proto");

    let mut files = protox::compile(["proto/Mumble.proto"], ["proto"])?;
    for file in &mut files.file {
        // Comments belong to a field by its position, and the positions change below.
        file.source_code_info = None;
        file.message_type
            .retain(|message| MESSAGES.contains(&message.name()));
        for message in &mut file.message_type {
            strings_to_bytes(message);
            match message.name() {
                // We only send this one.
                "Authenticate" => {}
                "TextMessage" => lists_to_fields(message),
                _ => remove_lists(message),
            }
        }
    }

    prost_build::Config::new()
        // These carry passwords, tokens, keys or what people write to each other. `control.rs` gives
        // them a `Debug` that hides it.
        .skip_debug([
            ".MumbleProto.Authenticate",
            ".MumbleProto.CryptSetup",
            ".MumbleProto.TextMessage",
        ])
        .compile_fds(files)?;

    // Only the tests use it, see `packet/protobuf.rs`.
    let mut voice = protox::compile(["proto/MumbleUDP.proto"], ["proto"])?;
    for file in &mut voice.file {
        file.source_code_info = None;
    }
    prost_build::Config::new().compile_fds(voice)?;
    Ok(())
}

/// Declares every string as bytes, which look the same on the wire.
///
/// prost refuses a whole message when one string is not valid UTF-8. Mumble's C++ code does not,
/// and the server passes text messages, comments and kick reasons on as it got them. With strings,
/// any user could make us close the connection by sending a broken one.
fn strings_to_bytes(message: &mut DescriptorProto) {
    for field in &mut message.field {
        if field.r#type() == Type::String {
            field.set_type(Type::Bytes);
        }
    }
}

/// Keeps only the last entry of each list. A text is for one user, one channel or one tree of channels;
/// we need no more than that to know what kind it is.
fn lists_to_fields(message: &mut DescriptorProto) {
    for field in &mut message.field {
        if field.label() == Label::Repeated {
            field.set_label(Label::Optional);
        }
    }
}

/// Removes the lists from a message that the server sends. Nothing uses them, and prost skips
/// fields it does not know.
///
/// An entry of 2 bytes takes up to 100 times as much memory, so a server could fill the memory with
/// one frame. Who needs a list has to limit it. `tests/memory.rs` checks this.
fn remove_lists(message: &mut DescriptorProto) {
    message
        .field
        .retain(|field| field.label() != Label::Repeated);
}
