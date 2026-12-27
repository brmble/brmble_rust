//! Signal processing without knowledge of packets or talkers.

mod fifo;
mod resample;

pub(crate) use fifo::{Cut, FADE, Fifo, MAX_PERIOD, MIN_PERIOD, best_period, quiet_start, rise};
pub(crate) use resample::{HALF, Kernel};
