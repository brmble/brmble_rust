//! The canceller for frames of 10 ms at 48 kHz, and its decisions on parts of a sound. Ours, and not part of
//! the copy. The loop over the blocks does what `echo_canceller3.rs` of `sonora` does.

use crate::aec3_fft::{Aec3Fft, Window};
use crate::block::Block;
use crate::block_framer::BlockFramer;
use crate::block_processor::BlockProcessor;
use crate::common::{BLOCK_SIZE, SUB_FRAME_LENGTH};
use crate::config::EchoCanceller3Config;
use crate::decisions::Decisions;
use crate::fft_data::FftData;
use crate::frame_blocker::FrameBlocker;
use crate::suppression_filter::SuppressionFilter;
use crate::three_band_filter_bank::{NUM_BANDS, SPLIT_BAND_SIZE, ThreeBandFilterBank};

/// 10 ms at 48 kHz.
pub const FRAME: usize = 480;
/// Samples from -1 to 1.
pub type Frame = [f32; FRAME];
/// How much later the sound comes out, in samples: two blocks of 4 ms, and the filters that split it into bands.
pub const DELAY: usize = 2 * 3 * BLOCK_SIZE + 46;

const RATE: usize = 48_000;
/// The canceller counts as if samples had 16 bits.
const FULL: f32 = 32_768.0;
/// As in `echo_canceller3.rs`.
const SATURATED: f32 = 32_700.0;
/// A frame has two or three blocks.
const BLOCKS: usize = 3;

/// A sound on its way through the blocks.
#[derive(Debug)]
struct Path {
    bank: ThreeBandFilterBank,
    bands: [[f32; SPLIT_BAND_SIZE]; NUM_BANDS],
    half: Vec<Vec<Vec<f32>>>,
    blocker: FrameBlocker,
    block: Block,
    framer: BlockFramer,
}

impl Path {
    fn new() -> Self {
        Self {
            bank: ThreeBandFilterBank::new(),
            bands: [[0.0; SPLIT_BAND_SIZE]; NUM_BANDS],
            half: vec![vec![vec![0.0; SUB_FRAME_LENGTH]]; NUM_BANDS],
            blocker: FrameBlocker::new(NUM_BANDS, 1),
            block: Block::new(NUM_BANDS, 1),
            framer: BlockFramer::new(NUM_BANDS, 1),
        }
    }

    /// Hands out every block of a frame, and gives back what became of them. That is one block late, and what
    /// the filters of the bands take.
    fn run(&mut self, frame: &Frame, mut each: impl FnMut(usize, &mut Block)) -> Frame {
        self.bank
            .analysis(&frame.map(|x| x * FULL), &mut self.bands);
        for n in 0..2 {
            let part = n * SUB_FRAME_LENGTH..(n + 1) * SUB_FRAME_LENGTH;
            for (half, band) in self.half.iter_mut().zip(&self.bands) {
                half[0].copy_from_slice(&band[part.clone()]);
            }
            self.blocker
                .insert_owned_sub_frame_and_extract_block(&self.half, &mut self.block);
            each(n, &mut self.block);
            self.framer
                .insert_block_and_extract_sub_frame(&self.block, &mut self.half);
            for (half, band) in self.half.iter().zip(&mut self.bands) {
                band[part.clone()].copy_from_slice(&half[0]);
            }
        }
        if self.blocker.is_block_available() {
            self.blocker.extract_block(&mut self.block);
            each(2, &mut self.block);
            self.framer.insert_block(&self.block);
        }
        let mut out = [0.0; FRAME];
        self.bank.synthesis(&self.bands, &mut out);
        out.map(|x| x / FULL)
    }
}

/// Takes the echo of one sound out of another. No comfort noise: what is suppressed becomes silent.
#[derive(Debug)]
pub struct Canceller {
    processor: BlockProcessor,
    reference: Path,
    sound: Path,
    decisions: [Decisions; BLOCKS],
}

impl Canceller {
    /// # Panics
    ///
    /// If the delay has to come from outside. Nobody can give it here, and then nothing would be taken away.
    pub fn new(config: &EchoCanceller3Config) -> Self {
        assert!(
            !config.delay.use_external_delay_estimator,
            "this canceller finds the delay itself"
        );
        let mut processor = BlockProcessor::new(config, RATE, 1, 1);
        processor.set_comfort_noise(false);
        Self {
            processor,
            reference: Path::new(),
            sound: Path::new(),
            decisions: Default::default(),
        }
    }

    /// How much of what the filters learn counts. Only for the faults that a measurement has to see.
    pub fn set_learning(&mut self, part: f32) {
        self.processor.set_learning(part);
    }

    /// Takes the echo of `reference` out of `sound`. The frame that comes out is [`DELAY`] samples late.
    pub fn run(&mut self, reference: &Frame, sound: &Frame) -> Frame {
        let processor = &mut self.processor;
        // What comes back from the blocks of the reference is of no use.
        self.reference
            .run(reference, |_, block| processor.buffer_render(block));
        let saturated = sound.iter().any(|x| (x * FULL).abs() >= SATURATED);
        let decisions = &mut self.decisions;
        self.sound.run(sound, |n, block| {
            processor.process_capture(false, saturated, None, block);
            decisions[n].clone_from(processor.decisions());
        })
    }
}

/// Uses the decisions of a [`Canceller`] on the two parts of the sound that it got.
#[derive(Debug)]
pub struct Parts {
    near: Part,
    echo: Part,
}

impl Default for Parts {
    fn default() -> Self {
        Self {
            near: Part::new(),
            echo: Part::new(),
        }
    }
}

impl Parts {
    /// What the frame that `canceller` just gave has of each part. The estimate of the echo comes off the echo.
    pub fn run(&mut self, canceller: &Canceller, near: &Frame, echo: &Frame) -> (Frame, Frame) {
        let decisions = &canceller.decisions;
        (
            self.near.run(near, decisions, false),
            self.echo.run(echo, decisions, true),
        )
    }
}

#[derive(Debug)]
struct Part {
    path: Path,
    fft: Aec3Fft,
    filter: SuppressionFilter,
    before: [[f32; BLOCK_SIZE]; 2],
}

impl Part {
    fn new() -> Self {
        let mut filter = SuppressionFilter::new(RATE, 1);
        // The canceller cuts off what is too loud in the sum. A part can be louder than that sum, and then
        // cutting it off would hide in both parts at once. If the canceller did cut something off, the parts do
        // not add up to what came out, and whoever adds them up sees it.
        filter.clamp = false;
        Self {
            path: Path::new(),
            fft: Aec3Fft::new(),
            filter,
            before: [[0.0; BLOCK_SIZE]; 2],
        }
    }

    fn run(&mut self, frame: &Frame, decisions: &[Decisions; BLOCKS], subtract: bool) -> Frame {
        let (fft, filter, before) = (&self.fft, &mut self.filter, &mut self.before);
        self.path.run(frame, |n, block| {
            let Decisions {
                estimate,
                linear,
                gains,
                high_gain,
            } = &decisions[n];
            // The canceller keeps the block before with and without the estimate, and takes one of the two.
            let whole: [f32; BLOCK_SIZE] = std::array::from_fn(|k| block.view(0, 0)[k]);
            let less = if subtract {
                std::array::from_fn(|k| whole[k] - estimate[k])
            } else {
                whole
            };
            let mut spectrum = [FftData::default()];
            for (n, now) in [whole, less].into_iter().enumerate() {
                if *linear == (n == 1) {
                    fft.padded_fft(&now, &before[n], Window::SqrtHanning, &mut spectrum[0]);
                }
                before[n] = now;
            }
            let silence = [FftData::default()];
            filter.apply_gain(&silence, &silence, gains, *high_gain, &spectrum, block);
        })
    }
}
