//! The trace file: what the network does at each moment, as JSON.
//!
//! The format is described in the crate README. This module only reads, checks and writes it;
//! [`crate::network`] turns a trace into decisions.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "brmble-net-trace";
pub const VERSION: u32 = 1;

/// Longest delay, jitter or hold a trace may ask for. Bounds the packets waiting in the proxy.
pub const MAX_DELAY_MS: f64 = 5_000.0;
const MAX_DURATION_MS: u64 = 24 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub format: String,
    pub version: u32,
    pub name: String,
    pub description: String,
    pub seed: u64,
    /// Length of one time slot. All packets in a slot meet the same random decision.
    pub slot_ms: u32,
    pub duration_ms: u64,
    /// True: the path is a queue, so a late packet also holds up the ones behind it.
    /// False: every packet gets its own delay and may overtake others.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub keep_order: bool,
    /// Sorted, without overlap. Time that no period covers is a perfect network.
    pub periods: Vec<Period>,
}

/// Conditions during part of a trace. A field that is left out is zero.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Period {
    pub start_ms: u64,
    pub duration_ms: u64,
    /// Chance from 0 to 1 that a slot loses its packets.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub loss: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub delay_ms: f64,
    /// The delay varies evenly between `delay_ms - jitter_ms` and `delay_ms + jitter_ms`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub jitter_ms: f64,
    /// Chance that a slot holds its packets back so that later ones overtake them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reorder: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reorder_min_ms: f64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reorder_max_ms: f64,
    /// Chance that a slot sends its packets twice.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duplicate: f64,
    /// Also blocks UDP before the start signal, so from the first packet. Needs `loss` 1.
    #[serde(default, skip_serializing_if = "is_false")]
    pub before_start: bool,
    /// TCP stands still. What was sent goes on afterwards.
    #[serde(default, skip_serializing_if = "is_false")]
    pub tcp_stalled: bool,
    /// The server sees the clients somewhere else from the start of this period on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_source: Option<NewSource>,
}

/// What a router or another network can do to a client during a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewSource {
    /// Another port for UDP. TCP goes on.
    Port,
    /// Another IP address for UDP and TCP. No TCP connection survives that.
    Address,
}

fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &f64) -> bool {
    *value == 0.0
}

#[derive(Debug, Clone, PartialEq)]
pub struct TraceError(String);

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TraceError {}

impl TraceError {
    pub(crate) fn new(message: String) -> TraceError {
        TraceError(message)
    }
}

fn ensure(ok: bool, message: impl FnOnce() -> String) -> Result<(), TraceError> {
    if ok {
        Ok(())
    } else {
        Err(TraceError(message()))
    }
}

impl Trace {
    pub fn read(path: &Path) -> Result<Trace, TraceError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| TraceError(format!("{}: {e}", path.display())))?;
        Trace::parse(&text).map_err(|e| TraceError(format!("{}: {e}", path.display())))
    }

    pub fn parse(json: &str) -> Result<Trace, TraceError> {
        // Look at the version first, so a newer file says so instead of "unknown field".
        #[derive(Deserialize)]
        struct Header {
            format: String,
            version: u32,
        }
        let header: Header = serde_json::from_str(json).map_err(|e| TraceError(e.to_string()))?;
        ensure(header.format == FORMAT, || {
            format!("not a trace file: format is {:?}", header.format)
        })?;
        ensure(header.version == VERSION, || {
            format!(
                "trace version {} is not supported, only {VERSION}",
                header.version
            )
        })?;
        let trace: Trace = serde_json::from_str(json).map_err(|e| TraceError(e.to_string()))?;
        trace.check()?;
        Ok(trace)
    }

    /// Writes one period per line, so a changed trace gives a readable diff.
    pub fn to_json(&self) -> String {
        let header = Trace {
            periods: Vec::new(),
            ..self.clone()
        };
        let mut out = serde_json::to_string_pretty(&header).expect("a trace is plain data");
        if !self.periods.is_empty() {
            out.truncate(out.len() - "]\n}".len());
            for (i, period) in self.periods.iter().enumerate() {
                out.push_str(if i == 0 { "\n    " } else { ",\n    " });
                out.push_str(&serde_json::to_string(period).expect("a period is plain data"));
            }
            out.push_str("\n  ]\n}");
        }
        out.push('\n');
        out
    }

    /// Whether it does more than lose, delay and copy packets. Only the proxy can do that.
    pub fn changes_connection(&self) -> bool {
        let mut periods = self.periods.iter();
        periods.any(|p| p.before_start || p.tcp_stalled || p.new_source.is_some())
    }

    pub(crate) fn check(&self) -> Result<(), TraceError> {
        let slot = u64::from(self.slot_ms);
        ensure((5..=1000).contains(&slot), || {
            format!("slot_ms {slot} is not between 5 and 1000")
        })?;
        ensure(
            (slot..=MAX_DURATION_MS).contains(&self.duration_ms)
                && self.duration_ms.is_multiple_of(slot),
            || {
                format!(
                    "duration_ms {} is not a multiple of the slot, or above 24 hours",
                    self.duration_ms
                )
            },
        )?;
        let mut previous_end = 0;
        for (i, period) in self.periods.iter().enumerate() {
            let at = |message: &str| format!("period {i} at {} ms: {message}", period.start_ms);
            ensure(
                period.start_ms.is_multiple_of(slot) && period.duration_ms.is_multiple_of(slot),
                || at("start and duration must be multiples of slot_ms"),
            )?;
            ensure(period.duration_ms > 0, || at("duration is zero"))?;
            ensure(period.start_ms >= previous_end, || {
                at("overlaps the previous period or is out of order")
            })?;
            previous_end = period
                .start_ms
                .checked_add(period.duration_ms)
                .filter(|end| *end <= self.duration_ms)
                .ok_or_else(|| TraceError(at("runs past duration_ms")))?;
            period.check().map_err(|message| TraceError(at(message)))?;
            ensure(!period.before_start || i == 0, || {
                at("only the first period can hold before_start")
            })?;
        }
        Ok(())
    }
}

impl Period {
    fn check(&self) -> Result<(), &'static str> {
        let chance = |value: f64| (0.0..=1.0).contains(&value);
        let time = |value: f64| (0.0..=MAX_DELAY_MS).contains(&value);
        if !(chance(self.loss) && chance(self.reorder) && chance(self.duplicate)) {
            return Err("loss, reorder and duplicate must be between 0 and 1");
        }
        if !(time(self.delay_ms) && time(self.jitter_ms) && time(self.reorder_max_ms)) {
            return Err("delay, jitter and reorder_max_ms must be between 0 and 5000 ms");
        }
        if self.jitter_ms > self.delay_ms {
            return Err("jitter_ms is larger than delay_ms, which would need negative delay");
        }
        if !(0.0..=self.reorder_max_ms).contains(&self.reorder_min_ms) {
            return Err("reorder_min_ms must be between 0 and reorder_max_ms");
        }
        if self.reorder > 0.0 && self.reorder_max_ms == 0.0 {
            return Err("reorder needs reorder_max_ms");
        }
        if self.before_start && (self.start_ms > 0 || self.loss < 1.0) {
            return Err("before_start needs start_ms 0 and loss 1");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(periods: &str) -> String {
        format!(
            r#"{{"format":"brmble-net-trace","version":1,"name":"t","description":"","seed":1,
               "slot_ms":20,"duration_ms":1000,"periods":[{periods}]}}"#
        )
    }

    fn error(json: &str) -> String {
        Trace::parse(json).unwrap_err().to_string()
    }

    #[test]
    fn written_trace_reads_back_the_same() {
        let json = trace(
            r#"{"start_ms":0,"duration_ms":20,"loss":1.0},
               {"start_ms":40,"duration_ms":60,"delay_ms":12.5,"jitter_ms":3},
               {"start_ms":100,"duration_ms":20,"loss":1,"tcp_stalled":true},
               {"start_ms":120,"duration_ms":20,"new_source":"address"}"#,
        );
        let parsed = Trace::parse(&json).unwrap();
        assert!(parsed.periods[2].tcp_stalled);
        assert_eq!(parsed.periods[3].new_source, Some(NewSource::Address));
        assert_eq!(parsed.periods[1].delay_ms, 12.5);
        assert!(parsed.keep_order);
        assert_eq!(Trace::parse(&parsed.to_json()).unwrap(), parsed);

        let empty = Trace::parse(&trace("")).unwrap();
        assert_eq!(Trace::parse(&empty.to_json()).unwrap(), empty);
    }

    #[test]
    fn a_mistake_in_a_trace_is_an_error() {
        let cases = [
            (r#"{"start_ms":10,"duration_ms":20}"#, "multiples of slot"),
            (r#"{"start_ms":0,"duration_ms":0}"#, "duration is zero"),
            (r#"{"start_ms":980,"duration_ms":40}"#, "past duration"),
            (
                r#"{"start_ms":20,"duration_ms":20},{"start_ms":20,"duration_ms":20}"#,
                "overlaps",
            ),
            (r#"{"start_ms":0,"duration_ms":20,"loss":2}"#, "0 and 1"),
            (r#"{"start_ms":0,"duration_ms":20,"loss":-0.1}"#, "0 and 1"),
            (r#"{"start_ms":0,"duration_ms":20,"delay_ms":9000}"#, "5000"),
            (
                r#"{"start_ms":0,"duration_ms":20,"jitter_ms":1}"#,
                "negative delay",
            ),
            (
                r#"{"start_ms":0,"duration_ms":20,"reorder":0.1}"#,
                "reorder_max_ms",
            ),
            (r#"{"start_ms":0,"duration_ms":20,"los":0.1}"#, "los"),
            (
                r#"{"start_ms":0,"duration_ms":20,"loss":0.5,"before_start":true}"#,
                "loss 1",
            ),
            (
                r#"{"start_ms":20,"duration_ms":20,"loss":1,"before_start":true}"#,
                "start_ms 0",
            ),
            (
                r#"{"start_ms":0,"duration_ms":20,"new_source":"planet"}"#,
                "planet",
            ),
        ];
        for (periods, expected) in cases {
            let message = error(&trace(periods));
            assert!(message.contains(expected), "{periods}: {message}");
        }
    }

    #[test]
    fn another_format_or_version_is_refused_by_name() {
        assert!(error(&trace("").replace("\"version\":1", "\"version\":2")).contains("version 2"));
        assert!(error(&trace("").replace("brmble-net-trace", "other")).contains("not a trace"));
    }
}
