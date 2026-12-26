//! Compiles Mumble's own `Mumble.proto` with `protox`, a protobuf compiler in Rust, so nobody needs
//! `protoc` installed.

use prost_types::{DescriptorProto, field_descriptor_proto::Type};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=proto/Mumble.proto");

    let mut files = protox::compile(["proto/Mumble.proto"], ["proto"])?;
    for file in &mut files.file {
        file.message_type.iter_mut().for_each(strings_to_bytes);
    }

    prost_build::Config::new()
        // These carry passwords, tokens or keys. `control.rs` gives them a `Debug` that hides them.
        .skip_debug([
            ".MumbleProto.Authenticate",
            ".MumbleProto.CryptSetup",
            ".MumbleProto.UserState",
        ])
        .compile_fds(files)?;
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
    message.nested_type.iter_mut().for_each(strings_to_bytes);
}
