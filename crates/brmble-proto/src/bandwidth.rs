// Ported from Mumble v1.5.939, `adjustBandwidth` and `getNetworkBandwidth` in
// src/mumble/AudioInput.cpp.
// Copyright (C) 2005-2023 The Mumble Developers. BSD-3-Clause, see LICENSE-mumble.txt.

//! Staying under the bandwidth limit of the server.
//!
//! The server counts every packet as its Opus data plus 32 bytes and drops what goes over the limit
//! without saying so. Small packets therefore count heavily.

/// Lowest bitrate Mumble uses, even when the limit is below it.
const MIN_BITRATE: u32 = 8_000;
/// Highest bitrate Opus supports.
const MAX_BITRATE: u32 = 510_000;
/// From this bitrate on, shorter packets are worth more than a higher bitrate. Measured, see the
/// README of `brmble-engine`.
const ENOUGH_BITRATE: u32 = 24_000;
/// Longest Opus packet, 120 ms.
const MAX_FRAMES: u32 = 12;

/// Encoder settings that decide how much bandwidth voice takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    /// Opus bitrate in bits per second.
    pub bitrate: u32,
    /// Packet duration in units of 10 ms.
    pub frames_per_packet: u32,
}

impl AudioFormat {
    /// The best format within `limit` bits per second that is no better than `self`.
    ///
    /// Like Mumble, it makes packets longer at low limits first and then lowers the bitrate. Below
    /// about 16 kb/s nothing fits, and the smallest format comes back.
    pub fn within(self, limit: u32) -> Self {
        let mut format = Self {
            bitrate: self.bitrate.clamp(MIN_BITRATE, MAX_BITRATE),
            frames_per_packet: self.frames_per_packet.clamp(1, MAX_FRAMES),
        };
        if format.bandwidth() <= limit {
            return format;
        }
        format.frames_per_packet = match format.frames_per_packet {
            ..=4 if limit <= 32_000 => 4,
            1 if limit <= 64_000 => 2,
            2 if limit <= 48_000 => 4,
            frames => frames,
        };
        while format.bandwidth() > limit && format.bitrate > MIN_BITRATE {
            format.bitrate = (format.bitrate - 1000).max(MIN_BITRATE);
        }
        format
    }

    /// The format within `limit` bits per second with the least delay: the shortest packets, but no
    /// shorter than those of `self`, that leave enough for good speech.
    ///
    /// Mumble makes packets longer at higher limits already, see [`within`](Self::within). Below
    /// about 32 kb/s even packets of 40 ms leave less than enough. They get what there is.
    pub fn quickest_within(self, limit: u32) -> Self {
        let bitrate = self.bitrate.clamp(MIN_BITRATE, MAX_BITRATE);
        let with = |frames_per_packet: u32| {
            let least = Self {
                bitrate: 0,
                frames_per_packet,
            };
            let left = limit.saturating_sub(least.bandwidth());
            Self {
                bitrate: bitrate.min(left).max(MIN_BITRATE),
                frames_per_packet,
            }
        };
        let shortest = self.frames_per_packet.clamp(1, MAX_FRAMES);
        let mut choices = [1, 2, 4].into_iter().filter(|frames| *frames > shortest);
        let mut format = with(shortest);
        while format.bitrate < bitrate.min(ENOUGH_BITRATE)
            && let Some(frames) = choices.next()
        {
            format = with(frames);
        }
        format
    }

    /// Bits per second on the network by Mumble's estimate, which is slightly above what the server
    /// counts: headers of IP, UDP, encryption and voice (35 bytes), and one byte per frame.
    pub fn bandwidth(self) -> u32 {
        let overhead = (35 + self.frames_per_packet) * (800 / self.frames_per_packet);
        self.bitrate + overhead
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// What `processMsg` in the server counts, for packets of constant size.
    fn counted_by_server(format: AudioFormat) -> u32 {
        format.bitrate + 32 * 800 / format.frames_per_packet
    }

    fn within(bitrate: u32, frames_per_packet: u32, limit: u32) -> (u32, u32) {
        let wanted = AudioFormat {
            bitrate,
            frames_per_packet,
        };
        let format = wanted.within(limit);
        (format.bitrate, format.frames_per_packet)
    }

    #[test]
    fn follows_mumble() {
        assert_eq!(within(72_000, 1, 558_000), (72_000, 1));
        assert_eq!(within(64_000, 1, 72_000), (43_000, 1));
        assert_eq!(within(64_000, 1, 64_000), (49_000, 2));
        assert_eq!(within(40_000, 2, 48_000), (40_000, 4));
        assert_eq!(within(40_000, 1, 32_000), (24_000, 4));
        assert_eq!(within(40_000, 1, 0), (8_000, 4));
    }

    #[test]
    fn short_packets_stay_while_the_bitrate_is_enough() {
        let within = |bitrate, frames_per_packet, limit| {
            let wanted = AudioFormat {
                bitrate,
                frames_per_packet,
            };
            let format = wanted.quickest_within(limit);
            (format.bitrate, format.frames_per_packet)
        };
        assert_eq!(within(72_000, 1, 558_000), (72_000, 1));
        assert_eq!(within(72_000, 1, 72_000), (43_200, 1));
        // Here Mumble goes to 20 ms already.
        assert_eq!(within(72_000, 1, 64_000), (35_200, 1));
        assert_eq!(within(72_000, 1, 52_800), (24_000, 1));
        assert_eq!(within(72_000, 1, 52_000), (37_200, 2));
        assert_eq!(within(72_000, 1, 32_000), (24_200, 4));
        assert_eq!(within(72_000, 1, 0), (8_000, 4));
        // What the user asked for is never exceeded.
        assert_eq!(within(16_000, 1, 48_000), (16_000, 1));
        assert_eq!(within(72_000, 6, 64_000), (58_547, 6));
    }

    proptest! {
        #[test]
        fn the_quickest_format_fits_too(
            bitrate in 0..600_000u32,
            frames in prop::sample::select(vec![1, 2, 4, 6]),
            limit in 16_000..600_000u32,
        ) {
            let format = AudioFormat { bitrate, frames_per_packet: frames }.quickest_within(limit);
            prop_assert!(format.bandwidth() <= limit);
            prop_assert!(counted_by_server(format) <= limit);
            prop_assert!(format.bitrate <= bitrate.max(MIN_BITRATE));
            prop_assert!(format.frames_per_packet >= frames);
        }

        #[test]
        fn server_never_drops_what_fits(
            bitrate in 0..600_000u32,
            frames in prop::sample::select(vec![1, 2, 4, 6]),
            limit in 16_000..600_000u32,
        ) {
            let format = AudioFormat { bitrate, frames_per_packet: frames }.within(limit);
            prop_assert!(counted_by_server(format) <= limit);
            prop_assert!(format.bitrate <= bitrate.max(MIN_BITRATE));
        }

        #[test]
        fn any_input_ends(bitrate: u32, frames: u32, limit: u32) {
            let wanted = AudioFormat { bitrate, frames_per_packet: frames };
            prop_assert!(wanted.within(limit).bitrate >= MIN_BITRATE);
            prop_assert!(wanted.quickest_within(limit).bitrate >= MIN_BITRATE);
        }
    }
}
