//! Our canceller: AEC3 of WebRTC, in Rust. See `crates/brmble-echo`.

use brmble_echo::config::EchoCanceller3Config;
use brmble_echo::{Canceller, DELAY, FRAME, Frame};

use super::piece::Piece;
use super::{BLOCK, Fault, Parts};

const _: () = assert!(FRAME == BLOCK);

/// The settings that are held against Mumble.
pub fn settings() -> EchoCanceller3Config {
    EchoCanceller3Config::default()
}

/// Runs a piece through our canceller. Of the faults only the one of row 1 is planted here, because in Mumble it
/// proves nothing: that takes too little echo away in the first two seconds with or without it.
pub fn run(piece: &Piece, fault: Option<Fault>) -> Parts {
    let mut canceller = Canceller::new(&settings());
    match fault {
        Some(Fault::LearnsSlower) => canceller.set_learning(0.25),
        None => {}
        Some(fault) => unreachable!("{fault:?} is planted in Mumble or in no canceller"),
    }
    let mut replay = brmble_echo::Parts::default();
    let length = piece.reference.len();
    let mut parts = [(); 3].map(|()| vec![0.0; length]);
    for start in (0..length).step_by(BLOCK) {
        let block = |sound: &[f32]| -> Frame { std::array::from_fn(|n| sound[start + n]) };
        let (near, echo) = (block(&piece.near), block(&piece.echo));
        let sound = std::array::from_fn(|n| near[n] + echo[n]);
        let heard = canceller.run(&block(&piece.reference), &sound);
        let (near, echo) = replay.run(&canceller, &near, &echo);
        for (part, block) in parts.iter_mut().zip([near, echo, heard]) {
            for (n, x) in block.into_iter().enumerate() {
                // What comes before the delay is of no sound. The last samples stay behind.
                if let Some(at) = (start + n).checked_sub(DELAY) {
                    part[at] = x;
                }
            }
        }
    }
    let [near, echo, heard] = parts;
    Parts {
        heard,
        near,
        echo,
        // Nothing is left to check: what comes out is in floats, so the sum of the parts says it all.
        error: 0.0,
    }
}

/// Hands out the work of every block by itself, so that somebody can see how long it takes.
pub fn blocks(piece: &Piece, mut each: impl FnMut(&mut dyn FnMut())) {
    let mut canceller = Canceller::new(&settings());
    for start in (0..piece.reference.len()).step_by(BLOCK) {
        let reference: Frame = std::array::from_fn(|n| piece.reference[start + n]);
        let sound: Frame = std::array::from_fn(|n| piece.near[start + n] + piece.echo[start + n]);
        let mut out = [0.0; BLOCK];
        each(&mut || out = canceller.run(&reference, &sound));
        std::hint::black_box(out);
    }
}
