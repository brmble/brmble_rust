// Ported from Mumble v1.5.939, src/crypto/CryptStateOCB2.cpp; tests from src/tests/TestCrypt.
// Copyright (C) 2005-2023 The Mumble Developers. BSD-3-Clause, see LICENSE-mumble.txt.

//! OCB2-AES128 as Mumble uses it for UDP packets.
//!
//! A packet is 4 bytes longer than its content: the lowest byte of the nonce and 3 bytes of the tag.

use std::fmt;

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use subtle::ConstantTimeEq;

const BLOCK: usize = 16;

/// Bytes that encryption adds to a packet.
pub const CRYPT_OVERHEAD: usize = 4;

/// Packets this far behind the newest one, or further, are refused.
const LATE_WINDOW: i32 = 30;

/// Packet counters in one direction, as exchanged in Mumble's `Ping`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CryptStats {
    pub good: u32,
    pub late: u32,
    pub lost: u32,
    pub resync: u32,
}

/// The packet is broken, forged, a repeat or too old.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecryptError;

impl fmt::Display for DecryptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("packet could not be decrypted")
    }
}

impl std::error::Error for DecryptError {}

/// Keys, nonces and replay window of one connection.
pub struct CryptState {
    cipher: Aes128,
    encrypt_nonce: [u8; BLOCK],
    decrypt_nonce: [u8; BLOCK],
    /// For each lowest nonce byte the second byte it was last seen with. Mumble starts with zeros,
    /// and so refuses some late packets it never saw.
    history: [Option<u8>; 256],
    stats: CryptStats,
}

impl fmt::Debug for CryptState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CryptState")
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

impl CryptState {
    pub fn new(key: &[u8; BLOCK], encrypt_nonce: [u8; BLOCK], decrypt_nonce: [u8; BLOCK]) -> Self {
        Self {
            cipher: Aes128::new(key.into()),
            encrypt_nonce,
            decrypt_nonce,
            history: [None; 256],
            stats: CryptStats::default(),
        }
    }

    pub fn stats(&self) -> CryptStats {
        self.stats
    }

    /// The nonce of the last packet we encrypted. The other side needs it to resync.
    pub fn encrypt_nonce(&self) -> [u8; BLOCK] {
        self.encrypt_nonce
    }

    /// Continues from a nonce the other side sent after we lost track of it.
    pub fn resync(&mut self, decrypt_nonce: [u8; BLOCK]) {
        self.decrypt_nonce = decrypt_nonce;
        self.stats.resync = self.stats.resync.wrapping_add(1);
    }

    pub fn encrypt(&mut self, plain: &[u8]) -> Vec<u8> {
        increment(&mut self.encrypt_nonce);
        self.seal(plain)
    }

    /// Encrypts one of `plains`: the first whose packet `fits`, or the last. The others got the same
    /// nonce, so nobody may ever see those.
    pub(crate) fn encrypt_one_of(
        &mut self,
        plains: impl IntoIterator<Item = Vec<u8>>,
        fits: impl Fn(&[u8]) -> bool,
    ) -> Vec<u8> {
        increment(&mut self.encrypt_nonce);
        let mut packet = Vec::new();
        for plain in plains {
            packet = self.seal(&plain);
            if fits(&packet) {
                break;
            }
        }
        packet
    }

    fn seal(&self, plain: &[u8]) -> Vec<u8> {
        let mut packet = vec![0; CRYPT_OVERHEAD];
        packet.extend_from_slice(plain);
        let (tag, _) = ocb_encrypt(
            &self.cipher,
            &self.encrypt_nonce,
            &mut packet[CRYPT_OVERHEAD..],
            true,
        );
        packet[0] = self.encrypt_nonce[0];
        packet[1..CRYPT_OVERHEAD].copy_from_slice(&tag[..3]);
        packet
    }

    pub fn decrypt(&mut self, packet: &[u8]) -> Result<Vec<u8>, DecryptError> {
        let (header, encrypted) = packet
            .split_first_chunk::<CRYPT_OVERHEAD>()
            .ok_or(DecryptError)?;
        let received = header[0];

        // Rebuild the full nonce from its lowest byte. The other bytes change only when that byte
        // wraps around, in either direction.
        let newest = self.decrypt_nonce;
        let mut nonce = newest;
        nonce[0] = received;
        // Distance to the newest packet, taking the shortest way around.
        let step = match i32::from(received) - i32::from(newest[0]) {
            step if step > 128 => step - 256,
            step if step < -128 => step + 256,
            step => step,
        };
        let (late, lost) = match step {
            1.. => {
                if received < newest[0] {
                    increment(&mut nonce[1..]);
                }
                (false, step.unsigned_abs() - 1)
            }
            _ if step < 0 && step > -LATE_WINDOW => {
                if received > newest[0] {
                    decrement(&mut nonce[1..]);
                }
                (true, 0)
            }
            _ => return Err(DecryptError),
        };
        if step != 1 && self.history[usize::from(received)] == Some(nonce[1]) {
            return Err(DecryptError);
        }

        let mut plain = encrypted.to_vec();
        let (tag, genuine) = ocb_decrypt(&self.cipher, &nonce, &mut plain);
        if !genuine || !bool::from(tag[..3].ct_eq(&header[1..])) {
            return Err(DecryptError);
        }

        self.history[usize::from(received)] = Some(nonce[1]);
        let stats = &mut self.stats;
        stats.good = stats.good.wrapping_add(1);
        if late {
            stats.late = stats.late.wrapping_add(1);
            // It was counted as lost before. Mumble leaves the last one standing; we do not.
            stats.lost = stats.lost.saturating_sub(1);
        } else {
            self.decrypt_nonce = nonce;
            stats.lost = stats.lost.wrapping_add(lost);
        }
        Ok(plain)
    }
}

/// Little-endian addition of one.
fn increment(nonce: &mut [u8]) {
    for byte in nonce {
        *byte = byte.wrapping_add(1);
        if *byte != 0 {
            break;
        }
    }
}

/// Little-endian subtraction of one.
fn decrement(nonce: &mut [u8]) {
    for byte in nonce {
        *byte = byte.wrapping_sub(1);
        if *byte != 0xff {
            break;
        }
    }
}

fn aes_encrypt(cipher: &Aes128, block: u128) -> u128 {
    let mut bytes = block.to_be_bytes().into();
    cipher.encrypt_block(&mut bytes);
    u128::from_be_bytes(bytes.into())
}

fn aes_decrypt(cipher: &Aes128, block: u128) -> u128 {
    let mut bytes = block.to_be_bytes().into();
    cipher.decrypt_block(&mut bytes);
    u128::from_be_bytes(bytes.into())
}

/// Multiplication by 2 in GF(2^128). Mumble calls it `S2`.
fn double(block: u128) -> u128 {
    (block << 1) ^ ((block >> 127) * 0x87)
}

/// Multiplication by 3 in GF(2^128). Mumble calls it `S3`.
fn triple(block: u128) -> u128 {
    block ^ double(block)
}

/// Splits into whole blocks and a last part of 1 to 16 bytes. Only empty data has an empty last part.
fn split_last(data: &mut [u8]) -> (&mut [[u8; BLOCK]], &mut [u8]) {
    let whole = data.len().saturating_sub(1) / BLOCK;
    let (blocks, last) = data.split_at_mut(whole * BLOCK);
    (blocks.as_chunks_mut().0, last)
}

/// Encrypts in place and returns the tag.
///
/// The second value is false when the content would allow the attack of section 4.1 of
/// <https://eprint.iacr.org/2019/311> and `change_vulnerable` is off. With it on, one bit of such
/// content is flipped instead. Digital silence produces it often, and there the bit is inaudible.
fn ocb_encrypt(
    cipher: &Aes128,
    nonce: &[u8; BLOCK],
    data: &mut [u8],
    change_vulnerable: bool,
) -> ([u8; BLOCK], bool) {
    let mut delta = aes_encrypt(cipher, u128::from_be_bytes(*nonce));
    let mut checksum = 0;
    let mut safe = true;

    let (blocks, last) = split_last(data);
    let count = blocks.len();
    for (index, block) in blocks.iter_mut().enumerate() {
        let mut plain = u128::from_be_bytes(*block);
        // Vulnerable is a second to last block that is zero except for its last byte.
        if index + 1 == count && plain >> 8 == 0 {
            if change_vulnerable {
                plain ^= 1 << 120;
            } else {
                safe = false;
            }
        }
        delta = double(delta);
        *block = (delta ^ aes_encrypt(cipher, delta ^ plain)).to_be_bytes();
        checksum ^= plain;
    }

    delta = double(delta);
    let pad = aes_encrypt(cipher, delta ^ (last.len() as u128 * 8)).to_be_bytes();
    let mut padded = pad;
    for ((byte, padded), pad) in last.iter_mut().zip(&mut padded).zip(pad) {
        *padded = *byte;
        *byte ^= pad;
    }
    checksum ^= u128::from_be_bytes(padded);

    let tag = aes_encrypt(cipher, triple(delta) ^ checksum);
    (tag.to_be_bytes(), safe)
}

/// Decrypts in place and returns the tag. The second value is false for a packet made with the
/// attack that [`ocb_encrypt`] guards against.
fn ocb_decrypt(cipher: &Aes128, nonce: &[u8; BLOCK], data: &mut [u8]) -> ([u8; BLOCK], bool) {
    let mut delta = aes_encrypt(cipher, u128::from_be_bytes(*nonce));
    let mut checksum = 0;

    let (blocks, last) = split_last(data);
    for block in blocks {
        delta = double(delta);
        let plain = delta ^ aes_decrypt(cipher, delta ^ u128::from_be_bytes(*block));
        *block = plain.to_be_bytes();
        checksum ^= plain;
    }

    delta = double(delta);
    let mut padded = aes_encrypt(cipher, delta ^ (last.len() as u128 * 8)).to_be_bytes();
    for (byte, padded) in last.iter_mut().zip(&mut padded) {
        *padded ^= *byte;
        *byte = *padded;
    }
    checksum ^= u128::from_be_bytes(padded);

    // In an attack this block equals `delta ^ length`, and the length only touches the last byte.
    let forged = padded[..BLOCK - 1].ct_eq(&delta.to_be_bytes()[..BLOCK - 1]);

    let tag = aes_encrypt(cipher, triple(delta) ^ checksum);
    (tag.to_be_bytes(), !bool::from(forged))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const KEY: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
    const NONCE: [u8; 16] = [
        0xff, 0xee, 0xdd, 0xcc, 0xbb, 0xaa, 0x99, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11, 0,
    ];
    const SECRET: &[u8] = b"abcdefghi\0";

    fn cipher() -> Aes128 {
        Aes128::new(&KEY.into())
    }

    /// Two ends of a connection whose sending side starts at the nonce Mumble's tests use.
    fn pair() -> (CryptState, CryptState) {
        let (sender, receiver) = ([0x55; 16], NONCE);
        (
            CryptState::new(&KEY, sender, receiver),
            CryptState::new(&KEY, receiver, sender),
        )
    }

    // `testvectors`: from draft-krovetz-ocb-00.
    #[test]
    fn mumble_test_vectors() {
        let (tag, safe) = ocb_encrypt(&cipher(), &KEY, &mut [], true);
        assert!(safe);
        assert_eq!(
            tag,
            [
                0xBF, 0x31, 0x08, 0x13, 0x07, 0x73, 0xAD, 0x5E, 0xC7, 0x0E, 0xC6, 0x9E, 0x78, 0x75,
                0xA7, 0xB0
            ]
        );

        let mut data: [u8; 40] = std::array::from_fn(|i| i as u8);
        let (tag, safe) = ocb_encrypt(&cipher(), &KEY, &mut data, true);
        assert!(safe);
        assert_eq!(
            tag,
            [
                0x9D, 0xB0, 0xCD, 0xF8, 0x80, 0xF7, 0x3E, 0x3E, 0x10, 0xD4, 0xEB, 0x32, 0x17, 0x76,
                0x66, 0x88
            ]
        );
        assert_eq!(
            data,
            [
                0xF7, 0x5D, 0x6B, 0xC8, 0xB4, 0xDC, 0x8D, 0x66, 0xB8, 0x36, 0xA2, 0xB0, 0x8B, 0x32,
                0xA6, 0x36, 0x9F, 0x1C, 0xD3, 0xC5, 0x22, 0x8D, 0x79, 0xFD, 0x6C, 0x26, 0x7F, 0x5F,
                0x6A, 0xA7, 0xB2, 0x31, 0xC7, 0xDF, 0xB9, 0xD5, 0x99, 0x51, 0xAE, 0x9C
            ]
        );
    }

    // `authcrypt`
    #[test]
    fn mumble_every_length_round_trips() {
        for length in 0..128u8 {
            let plain: Vec<u8> = (1..=length).collect();
            let mut data = plain.clone();
            let (tag, safe) = ocb_encrypt(&cipher(), &NONCE, &mut data, true);
            assert!(safe);
            assert_eq!(ocb_decrypt(&cipher(), &NONCE, &mut data), (tag, true));
            assert_eq!(data, plain);
        }
    }

    // `xexstarAttack`
    #[test]
    fn mumble_xex_star_attack_is_prevented_and_detected() {
        let mut plain = [42; 32];
        plain[..15].fill(0);
        plain[15] = 128;

        let mut data = plain;
        let (_, safe) = ocb_encrypt(&cipher(), &NONCE, &mut data, false);
        assert!(!safe, "the sender must notice the vulnerable content");

        // The attack: a valid tag for a packet that was never encrypted.
        data[15] ^= 128;
        let forged_tag: [u8; 16] = std::array::from_fn(|i| plain[16 + i] ^ data[16 + i]);
        let (tag, genuine) = ocb_decrypt(&cipher(), &NONCE, &mut data[..16]);
        assert_eq!(tag, forged_tag, "the attack must be a correct one");
        assert!(!genuine, "the receiver must notice the attack");

        let mut data = plain;
        let (tag, safe) = ocb_encrypt(&cipher(), &NONCE, &mut data, true);
        assert!(safe);
        assert_eq!(ocb_decrypt(&cipher(), &NONCE, &mut data), (tag, true));
        assert_eq!((plain[0], data[0]), (0, 1));
        assert_eq!(plain[1..], data[1..]);
    }

    // `ivrecovery`
    #[test]
    fn mumble_recovers_from_loss_and_resync() {
        let (mut sender, mut receiver) = pair();

        let packet = sender.encrypt(SECRET);
        assert_eq!(receiver.decrypt(&packet).unwrap(), SECRET);
        assert!(receiver.decrypt(&packet).is_err(), "same nonce twice");

        let mut skip = |count: u32| (0..count).map(|_| sender.encrypt(SECRET)).last().unwrap();
        assert!(receiver.decrypt(&skip(16)).is_ok());

        for _ in 0..128 {
            let lost = receiver.stats().lost;
            assert!(receiver.decrypt(&skip(15)).is_ok());
            assert_eq!(receiver.stats().lost - lost, 14);
        }

        assert!(receiver.decrypt(&skip(257)).is_err(), "wrapped too far");
        receiver.resync(sender.encrypt_nonce());
        assert!(receiver.decrypt(&sender.encrypt(SECRET)).is_ok());
        assert_eq!(sender.encrypt_nonce(), receiver.decrypt_nonce);
        assert_eq!(receiver.stats().resync, 1);
    }

    // `reverserecovery`
    #[test]
    fn mumble_accepts_late_packets_but_no_replays() {
        let (mut sender, mut receiver) = pair();

        let packets: Vec<_> = (0..128).map(|_| sender.encrypt(SECRET)).collect();
        for (age, packet) in packets.iter().rev().enumerate() {
            assert_eq!(receiver.decrypt(packet).is_ok(), age < 30, "age {age}");
        }
        for packet in &packets[128 - 30..] {
            assert!(receiver.decrypt(packet).is_err());
        }

        let packets: Vec<_> = (0..512).map(|_| sender.encrypt(SECRET)).collect();
        for packet in &packets {
            assert!(receiver.decrypt(packet).is_ok());
        }
        for packet in &packets {
            assert!(receiver.decrypt(packet).is_err());
        }
    }

    // `tamper`, over the header and the tag as well.
    #[test]
    fn mumble_every_changed_bit_is_noticed() {
        let message = b"It was a funky funky town!\0";
        let (mut sender, mut receiver) = pair();
        let mut packet = sender.encrypt(message);
        for bit in 0..packet.len() * 8 {
            packet[bit / 8] ^= 1 << (bit % 8);
            assert!(receiver.decrypt(&packet).is_err(), "bit {bit}");
            packet[bit / 8] ^= 1 << (bit % 8);
        }
        assert_eq!(receiver.decrypt(&packet).unwrap(), message);
        assert_eq!(receiver.stats().good, 1, "failures must not count");
    }

    #[test]
    fn late_packets_are_no_longer_lost() {
        let (mut sender, mut receiver) = pair();
        let packets: Vec<_> = (0..4).map(|_| sender.encrypt(SECRET)).collect();
        for index in [0, 3, 1] {
            receiver.decrypt(&packets[index]).unwrap();
        }
        let expected = CryptStats {
            good: 3,
            late: 1,
            lost: 1,
            resync: 0,
        };
        assert_eq!(receiver.stats(), expected);
        receiver.decrypt(&packets[2]).unwrap();
        assert_eq!(receiver.stats().lost, 0);
    }

    /// Late packets must also work when the nonce wrapped around in between.
    #[test]
    fn late_packets_survive_a_wraparound() {
        let start = [0xfd, 0xff, 0xff, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        let mut sender = CryptState::new(&KEY, start, NONCE);
        let mut receiver = CryptState::new(&KEY, NONCE, start);
        let packets: Vec<_> = (0..6).map(|_| sender.encrypt(SECRET)).collect();
        for index in [0, 5, 1, 4, 2, 3] {
            assert_eq!(receiver.decrypt(&packets[index]).unwrap(), SECRET);
            assert!(receiver.decrypt(&packets[index]).is_err());
        }
        assert_eq!(receiver.stats().lost, 0);
    }

    #[test]
    fn debug_output_hides_keys() {
        let text = format!("{:?}", pair().0);
        assert_eq!(
            text,
            "CryptState { stats: CryptStats { good: 0, late: 0, lost: 0, resync: 0 }, .. }"
        );
    }

    proptest! {
        #[test]
        fn round_trip(
            key: [u8; 16],
            nonce: [u8; 16],
            packets in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..1100), 1..8),
        ) {
            let mut sender = CryptState::new(&key, nonce, [0; 16]);
            let mut receiver = CryptState::new(&key, [0; 16], nonce);
            for plain in packets {
                let packet = sender.encrypt(&plain);
                prop_assert_eq!(packet.len(), plain.len() + CRYPT_OVERHEAD);
                let mut decrypted = receiver.decrypt(&packet).unwrap();
                // The XEX* countermeasure may have flipped one bit of a vulnerable block.
                if decrypted != plain {
                    let block = (plain.len() - 1) / 16 * 16 - 16;
                    prop_assert!(plain[block..block + 15].iter().all(|byte| *byte == 0));
                    decrypted[block] ^= 1;
                }
                prop_assert_eq!(decrypted, plain);
            }
        }

        #[test]
        fn garbage_never_decrypts(packets in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..64)) {
            let mut receiver = pair().1;
            for packet in packets {
                // 3 tag bytes: a guess succeeds once in 16 million times.
                prop_assert!(receiver.decrypt(&packet).is_err());
            }
            prop_assert_eq!(receiver.stats(), CryptStats::default());
        }
    }
}
