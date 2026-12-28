//! Every call into libopus. This is the only file of the crate with `unsafe` code; what it offers to
//! the rest of the module is safe for any argument.
//!
//! All states are mono at 48 kHz, so one sample per channel is one `f32` or `i16`.

use std::ffi::c_int;
use std::ptr::{self, NonNull};

use opusic_sys as opus;

use super::{Error, SAMPLE_RATE};

const RATE: i32 = SAMPLE_RATE as i32;
const MONO: c_int = 1;

/// Encoder settings that take one integer. Other requests take pointers, so they stay in here.
#[derive(Clone, Copy)]
#[repr(i32)]
pub(super) enum EncoderSetting {
    Application = opus::OPUS_SET_APPLICATION_REQUEST,
    Bitrate = opus::OPUS_SET_BITRATE_REQUEST,
    Vbr = opus::OPUS_SET_VBR_REQUEST,
    Complexity = opus::OPUS_SET_COMPLEXITY_REQUEST,
    InbandFec = opus::OPUS_SET_INBAND_FEC_REQUEST,
    ExpectedLoss = opus::OPUS_SET_PACKET_LOSS_PERC_REQUEST,
}

/// An encoder state that this value alone owns.
pub(super) struct RawEncoder(NonNull<opus::OpusEncoder>);

// SAFETY: the state is one block of memory without references to a thread, and libopus is built
// with stack arrays, not with the shared pseudo-stack that `opus.h` names as the one exception.
unsafe impl Send for RawEncoder {}

impl RawEncoder {
    pub(super) fn new(application: c_int) -> Result<Self, Error> {
        let mut error = opus::OPUS_OK;
        // SAFETY: `error` is valid for the write. Bad arguments give a null pointer.
        let state = unsafe { opus::opus_encoder_create(RATE, MONO, application, &mut error) };
        NonNull::new(state).map(Self).ok_or(Error::Opus(error))
    }

    pub(super) fn set(&mut self, setting: EncoderSetting, value: i32) -> Result<(), Error> {
        // SAFETY: the state is valid, and every `EncoderSetting` takes exactly one 32-bit integer.
        check(unsafe { opus::opus_encoder_ctl(self.0.as_ptr(), setting as c_int, value) })
    }

    pub(super) fn reset(&mut self) -> Result<(), Error> {
        // SAFETY: the state is valid, and this request takes no argument.
        check(unsafe { opus::opus_encoder_ctl(self.0.as_ptr(), opus::OPUS_RESET_STATE) })
    }

    pub(super) fn look_ahead(&self) -> Result<i32, Error> {
        let mut samples = 0i32;
        let out: *mut i32 = &mut samples;
        // SAFETY: the state is valid and this request only reads it; `out` is valid for the write
        // of one 32-bit integer.
        let result = unsafe {
            opus::opus_encoder_ctl(self.0.as_ptr(), opus::OPUS_GET_LOOKAHEAD_REQUEST, out)
        };
        check(result).map(|()| samples)
    }

    /// Returns the number of bytes written to `out`.
    pub(super) fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize, Error> {
        let (samples, size) = (length(pcm.len())?, length(out.len())?);
        // SAFETY: the state is valid. libopus reads `samples` samples, refuses a number that is no
        // Opus frame, and writes at most `size` bytes.
        count(unsafe {
            opus::opus_encode_float(
                self.0.as_ptr(),
                pcm.as_ptr(),
                samples,
                out.as_mut_ptr(),
                size,
            )
        })
    }

    /// The same for 16-bit samples. libopus then also codes with 16 bits of resolution in mind, so
    /// the packets differ from those of the same samples as `f32`.
    pub(super) fn encode_i16(&mut self, pcm: &[i16], out: &mut [u8]) -> Result<usize, Error> {
        let (samples, size) = (length(pcm.len())?, length(out.len())?);
        // SAFETY: as in `encode`.
        count(unsafe {
            opus::opus_encode(
                self.0.as_ptr(),
                pcm.as_ptr(),
                samples,
                out.as_mut_ptr(),
                size,
            )
        })
    }
}

impl Drop for RawEncoder {
    fn drop(&mut self) {
        // SAFETY: the state came from `opus_encoder_create` and nothing uses it after this.
        unsafe { opus::opus_encoder_destroy(self.0.as_ptr()) }
    }
}

/// A decoder state that this value alone owns.
pub(super) struct RawDecoder(NonNull<opus::OpusDecoder>);

// SAFETY: as for `RawEncoder`.
unsafe impl Send for RawDecoder {}

impl RawDecoder {
    pub(super) fn new() -> Result<Self, Error> {
        let mut error = opus::OPUS_OK;
        // SAFETY: `error` is valid for the write. Bad arguments give a null pointer.
        let state = unsafe { opus::opus_decoder_create(RATE, MONO, &mut error) };
        NonNull::new(state).map(Self).ok_or(Error::Opus(error))
    }

    pub(super) fn set_complexity(&mut self, complexity: i32) -> Result<(), Error> {
        let request = opus::OPUS_SET_COMPLEXITY_REQUEST;
        // SAFETY: the state is valid, and this request takes exactly one 32-bit integer.
        check(unsafe { opus::opus_decoder_ctl(self.0.as_ptr(), request, complexity) })
    }

    pub(super) fn reset(&mut self) -> Result<(), Error> {
        // SAFETY: the state is valid, and this request takes no argument.
        check(unsafe { opus::opus_decoder_ctl(self.0.as_ptr(), opus::OPUS_RESET_STATE) })
    }

    /// Decodes a packet and returns the number of samples written to `out`.
    pub(super) fn decode(&mut self, packet: &[u8], out: &mut [f32]) -> Result<usize, Error> {
        self.run(packet.as_ptr(), length(packet.len())?, out, false)
    }

    /// Fills `out` with the copy of the preceding audio that `next` carries.
    pub(super) fn decode_fec(&mut self, next: &[u8], out: &mut [f32]) -> Result<usize, Error> {
        self.run(next.as_ptr(), length(next.len())?, out, true)
    }

    /// Fills `out` with concealment.
    pub(super) fn conceal(&mut self, out: &mut [f32]) -> Result<usize, Error> {
        self.run(ptr::null(), 0, out, false)
    }

    /// `data` is null with length 0, or valid for reading `len` bytes.
    fn run(
        &mut self,
        data: *const u8,
        len: i32,
        out: &mut [f32],
        fec: bool,
    ) -> Result<usize, Error> {
        let capacity = length(out.len())?;
        // SAFETY: the state is valid, and the callers above pass a slice or null as `data`.
        // libopus reads `len` bytes and writes at most `capacity` samples; it refuses a packet
        // that holds more.
        count(unsafe {
            opus::opus_decode_float(
                self.0.as_ptr(),
                data,
                len,
                out.as_mut_ptr(),
                capacity,
                c_int::from(fec),
            )
        })
    }
}

impl Drop for RawDecoder {
    fn drop(&mut self) {
        // SAFETY: the state came from `opus_decoder_create` and nothing uses it after this.
        unsafe { opus::opus_decoder_destroy(self.0.as_ptr()) }
    }
}

/// What libopus says about a packet without decoding it.
pub(super) struct PacketInfo {
    /// Samples in the whole packet, at most 120 ms.
    pub(super) samples: usize,
    /// Samples in each Opus frame of the packet.
    pub(super) frame_samples: usize,
    /// The packet carries a copy of audio before it that libopus will use.
    pub(super) has_fec: bool,
}

/// Checks the structure of a packet: the lengths in it add up and it lasts at most 120 ms.
pub(super) fn inspect(packet: &[u8]) -> Result<PacketInfo, Error> {
    if packet.is_empty() {
        return Err(Error::InvalidPacket);
    }
    let data = packet.as_ptr();
    let len = length(packet.len()).map_err(|_| Error::InvalidPacket)?;
    // The most frames a packet can hold, according to the documentation of `opus_packet_parse`.
    let mut sizes = [0i16; 48];
    // SAFETY: `data` is valid for `len` bytes and `len` is at least 1, which the calls that take no
    // length need. `sizes` has room for the 48 entries that libopus may write; it accepts null for
    // the other results.
    let (frames, samples, frame_samples, has_fec) = unsafe {
        (
            opus::opus_packet_parse(
                data,
                len,
                ptr::null_mut(),
                ptr::null_mut(),
                sizes.as_mut_ptr(),
                ptr::null_mut(),
            ),
            opus::opus_packet_get_nb_samples(data, len, RATE),
            opus::opus_packet_get_samples_per_frame(data, RATE),
            opus::opus_packet_has_lbrr(data, len),
        )
    };
    let positive = |value: c_int| usize::try_from(value).ok().filter(|&value| value > 0);
    match (positive(frames), positive(samples), positive(frame_samples)) {
        (Some(_), Some(samples), Some(frame_samples)) => Ok(PacketInfo {
            samples,
            frame_samples,
            // libopus conceals, without telling, when the first frame has fewer than 2 bytes.
            has_fec: has_fec == 1 && sizes[0] >= 2,
        }),
        _ => Err(Error::InvalidPacket),
    }
}

fn length(len: usize) -> Result<c_int, Error> {
    c_int::try_from(len).map_err(|_| Error::InvalidLength)
}

fn check(result: c_int) -> Result<(), Error> {
    count(result).map(|_| ())
}

fn count(result: c_int) -> Result<usize, Error> {
    usize::try_from(result).map_err(|_| Error::Opus(result))
}

/// The extensions that libopus itself finds in a packet of one frame: their numbers and what they hold.
#[cfg(test)]
pub(super) fn extensions(packet: &[u8]) -> Result<Vec<(c_int, Vec<u8>)>, Error> {
    use std::ffi::c_uchar;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Extension {
        id: c_int,
        frame: c_int,
        data: *const c_uchar,
        len: i32,
    }

    // SAFETY: these are the declarations in `opus_private.h` of the libopus that `opusic-sys` builds.
    unsafe extern "C" {
        fn opus_packet_parse_impl(
            data: *const c_uchar,
            len: i32,
            self_delimited: c_int,
            out_toc: *mut c_uchar,
            frames: *mut *const c_uchar,
            size: *mut i16,
            payload_offset: *mut c_int,
            packet_offset: *mut i32,
            padding: *mut *const c_uchar,
            padding_len: *mut i32,
        ) -> c_int;
        fn opus_packet_extensions_parse(
            data: *const c_uchar,
            len: i32,
            extensions: *mut Extension,
            nb_extensions: *mut i32,
            nb_frames: c_int,
        ) -> i32;
    }

    let mut sizes = [0i16; 48];
    let mut padding = ptr::null();
    let mut padding_len = 0;
    // SAFETY: `packet` is valid for its length, `sizes` has the 48 places that libopus may write, and it accepts
    // null for the results that are not needed.
    let frames = count(unsafe {
        opus_packet_parse_impl(
            packet.as_ptr(),
            length(packet.len())?,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            sizes.as_mut_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut padding,
            &mut padding_len,
        )
    })?;
    assert_eq!(frames, 1);
    let mut found = [Extension {
        id: 0,
        frame: 0,
        data: ptr::null(),
        len: 0,
    }; 256];
    let mut number = found.len() as i32;
    // SAFETY: `padding` is the part of `packet` that libopus just found, with its length, and `found` has room for
    // `number` extensions.
    check(unsafe {
        opus_packet_extensions_parse(padding, padding_len, found.as_mut_ptr(), &mut number, 1)
    })?;
    let found = &found[..number as usize];
    Ok(found
        .iter()
        .map(|extension| {
            assert_eq!(extension.frame, 0);
            // SAFETY: libopus sets both to a part of the padding, which is a part of `packet`.
            let content =
                unsafe { std::slice::from_raw_parts(extension.data, extension.len as usize) };
            (extension.id, content.to_vec())
        })
        .collect())
}
