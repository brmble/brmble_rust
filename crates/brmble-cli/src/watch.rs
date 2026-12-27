//! Ends a check that has failed already. The time that a microphone in somebody's room may be open is
//! limited, so none of it goes to a run that proves nothing.

use std::time::Duration;

/// Longest time without sound at the other user while we send.
const NOTHING: Duration = Duration::from_secs(10);
const MINUTE: Duration = Duration::from_secs(60);
/// So many minutes in a row with dropouts are no accident.
const BAD_MINUTES: u32 = 3;

#[derive(Default)]
pub struct Watch {
    /// Samples that arrived at the other user, and when that number changed last.
    arrived: u64,
    changed: Duration,
    /// Dropouts at the start of this minute.
    dropouts: u64,
    minute: u32,
    bad: u32,
}

impl Watch {
    /// `time` since the start. `sending`: the other user has to hear us now. `running`: both devices
    /// do. Without a loudspeaker packets are still decoded, so their number alone proves nothing.
    pub fn look(
        &mut self,
        time: Duration,
        sending: bool,
        running: bool,
        arrived: u64,
        dropouts: u64,
    ) -> Result<(), String> {
        if (arrived != self.arrived && running) || !sending {
            self.arrived = arrived;
            self.changed = time;
        }
        if time.saturating_sub(self.changed) >= NOTHING {
            let seconds = NOTHING.as_secs();
            return Err(format!(
                "stopped early: no sound from the microphone to the loudspeaker for {seconds} s"
            ));
        }
        if time >= MINUTE * (self.minute + 1) {
            self.minute += 1;
            self.bad = match dropouts > self.dropouts {
                true => self.bad + 1,
                false => 0,
            };
            self.dropouts = dropouts;
        }
        if self.bad >= BAD_MINUTES {
            return Err(format!(
                "stopped early: dropouts in {BAD_MINUTES} minutes in a row"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second at which a run ends. The functions get the second and give the state then.
    fn end(
        sending: impl Fn(u64) -> bool,
        running: impl Fn(u64) -> bool,
        arrived: impl Fn(u64) -> u64,
        dropouts: impl Fn(u64) -> u64,
    ) -> Option<u64> {
        let mut watch = Watch::default();
        (0..3600).find(|second| {
            let time = Duration::from_secs(*second);
            let (sending, running) = (sending(*second), running(*second));
            let (arrived, dropouts) = (arrived(*second), dropouts(*second));
            watch
                .look(time, sending, running, arrived, dropouts)
                .is_err()
        })
    }

    #[test]
    fn a_good_run_goes_on() {
        assert_eq!(end(|_| true, |_| true, |second| second, |_| 0), None);
        // Now and then a dropout is a result, and no reason to stop.
        assert_eq!(
            end(|_| true, |_| true, |second| second, |second| second / 150),
            None
        );
        // Nobody holds the key.
        assert_eq!(end(|_| false, |_| true, |_| 0, |_| 0), None);
    }

    #[test]
    fn a_run_without_sound_stops() {
        assert_eq!(end(|_| true, |_| true, |_| 0, |_| 0), Some(10));
        assert_eq!(
            end(|_| true, |_| true, |second| second.min(500), |_| 0),
            Some(510)
        );
        // The loudspeaker is gone.
        assert_eq!(
            end(|_| true, |second| second < 100, |second| second, |_| 0),
            Some(109)
        );
        // From the moment that the key goes down.
        assert_eq!(
            end(|second| second > 100, |_| true, |_| 0, |_| 0),
            Some(110)
        );
    }

    #[test]
    fn a_run_with_dropouts_in_every_minute_stops() {
        assert_eq!(
            end(|_| true, |_| true, |second| second, |second| second / 30),
            Some(180)
        );
        let later = |second: u64| second.saturating_sub(600) / 30;
        assert_eq!(end(|_| true, |_| true, |second| second, later), Some(780));
    }
}
