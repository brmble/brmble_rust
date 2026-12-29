# brmble-echo

AEC3, the echo canceller of WebRTC, for frames of 10 ms at 48 kHz. **Nothing uses it yet but the measurement** in [`brmble-testkit`](../brmble-testkit/README.md). Whether it goes into the engine is decided there, by [a rule](../brmble-testkit/echo/rule.md) that was written before the first number.

- `Canceller` takes the echo of one sound out of another. What comes out is `DELAY` samples late, 9.0 ms. [measured, `tests/copy.rs`]
- `Parts` uses the decisions of the canceller again, on the voice and on the echo by themselves. So a measurement can tell how much of each is left.

## Why a copy

The crate itself cannot do two things that are needed:

- **No comfort noise.** It puts noise in the place of what it suppresses, and has no switch for that. That noise belongs neither to the voice nor to the echo, so the parts would never add up. It would also go to everybody in the channel.
- **What was decided.** The estimate of the echo and the gains are private.

## What is copied

[sonora-aec3](https://github.com/dignifiedquire/sonora) 0.3.0, a port of AEC3 to Rust. BSD-3-Clause, [text](LICENSE-sonora.txt).

| File | |
|---|---|
| `block_processor.rs`, `comfort_noise_generator.rs`, `echo_remover.rs`, `subtractor.rs`, `suppression_filter.rs`, `fft_data.rs` | Changed. Each change is marked with `Brmble` |
| `three_band_filter_bank.rs` | Unchanged, from `sonora` 0.3.0 |
| `lib.rs`, `canceller.rs`, `decisions.rs` | Ours. The loop in `canceller.rs` does what `echo_canceller3.rs` of `sonora` does |
| All others | Unchanged. `api_call_jitter_metrics.rs` and `multi_channel_content_detector.rs` are left out, because nothing here calls them |

The changes are six:

1. Comfort noise can be switched off. `Canceller` does that. What it knows about the noise still counts for the gains.
2. The estimate and the gains of the last block are kept.
3. What the filters learn can count for less. That is only for the planted faults of the measurement.
4. After four seconds it frees the memory of its first estimate of the noise. That is now kept, because an audio thread may not do that. It was the only call to the allocator after construction (`tests/no_alloc.rs`). [measured]
5. The replay on the parts does not cut off what is louder than 16 bits. The canceller itself does, as before.
6. `with_backend` is not public any more. It took instructions that a processor may not have, and it is not `unsafe`.

As long as nobody asks for one of the first three, every sample of the canceller is that of the crate, to the last bit (`tests/copy.rs`).

Left as it is in the original: a counter of 32 bits runs over after 99 days without any sound in the reference. [read] Release builds do not check for that, and debug builds stop.

It has no high-pass: `sonora` puts one before its canceller, and this copy leaves that out.
