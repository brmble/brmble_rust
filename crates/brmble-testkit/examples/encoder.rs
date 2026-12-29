//! The encoder of the program as a library for the harness.
//!
//! Two builds of the same version of Opus round differently now and then, and then a packet is not the same any more. So
//! what makes a packet again has to be the very build that is in the program: this links the same `opusic-sys`.

use std::ffi::c_int;

use opusic_sys as opus;

/// How many bytes the state of an encoder takes. It can be copied.
#[unsafe(no_mangle)]
pub extern "C" fn brmble_encoder_size() -> c_int {
    // SAFETY: only a number goes in.
    unsafe { opus::opus_encoder_get_size(1) }
}

/// A new encoder of 48 kHz mono, or null.
#[unsafe(no_mangle)]
pub extern "C" fn brmble_encoder_create(application: c_int) -> *mut opus::OpusEncoder {
    let mut error = 0;
    // SAFETY: `error` lives longer than the call.
    unsafe { opus::opus_encoder_create(48_000, 1, application, &raw mut error) }
}

/// # Safety
/// The encoder is from `brmble_encoder_create`, and nobody uses it after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brmble_encoder_destroy(encoder: *mut opus::OpusEncoder) {
    // SAFETY: as above.
    unsafe { opus::opus_encoder_destroy(encoder) }
}

/// Changes a setting that takes a whole number.
///
/// # Safety
/// The encoder is from `brmble_encoder_create`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brmble_encoder_set(
    encoder: *mut opus::OpusEncoder,
    setting: c_int,
    value: i32,
) -> c_int {
    // SAFETY: as above, and all these settings take one whole number.
    unsafe { opus::opus_encoder_ctl(encoder, setting, value) }
}

/// Gives the size of the packet, or an error below 0.
///
/// # Safety
/// The encoder is from `brmble_encoder_create`, `sound` has `samples` samples, and `packet` has room for `most` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brmble_encode(
    encoder: *mut opus::OpusEncoder,
    sound: *const f32,
    samples: c_int,
    packet: *mut u8,
    most: i32,
) -> i32 {
    // SAFETY: as above.
    unsafe { opus::opus_encode_float(encoder, sound, samples, packet, most) }
}

/// The weight of a fade, as in dsp/fifo.rs of the engine: the cosine of another system can be one bit different.
#[unsafe(no_mangle)]
pub extern "C" fn brmble_rise(n: c_int, length: c_int) -> f32 {
    let turn = std::f32::consts::PI * (n as f32 + 0.5) / length as f32;
    0.5 - 0.5 * turn.cos()
}
