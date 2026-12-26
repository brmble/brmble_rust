//! Signal processing without knowledge of packets or talkers.

mod fifo;
mod resample;

pub(crate) use fifo::{Fifo, MAX_PERIOD, MIN_PERIOD, rise};
pub(crate) use resample::{HALF, Kernel};
