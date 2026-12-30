# brmble-echo

Takes the echo of the loudspeaker out of the microphone, for frames of 10 ms at 48 kHz. **Phase 1 has no echo cancellation: this crate is not in the engine, and nothing uses it but the measurement** in [`brmble-testkit`](../brmble-testkit/README.md). [A rule](../brmble-testkit/echo/rule.md) that was written before decided that: on 2026-12-29 it [did not pass](../brmble-testkit/README.md#the-verdict-not-passed). It does not take enough echo away in the first 2 s, and after a jump of the delay from 80 to 20 ms it may take too long.

| Part | What it does |
|---|---|
| `search.rs` | Finds how much later the echo comes than the reference, up to 560 ms. **As long as it has found nothing, the microphone passes as it is.** So a headset costs the voice nothing |
| `again.rs` | Finds the echo again after the delay jumped, with what the filter already knows of the room. The search would have to learn it anew |
| `filter.rs` | The echo filter of Speex, which Mumble uses, in Rust. It learns what the room makes of the reference and says how the echo sounds. That is taken off the microphone. It gets the reference 5 ms before the echo |
| `suppressor.rs` | Turns down what is left, in 23 bands, as long as it is about as loud as an echo would be |

What comes out is `DELAY` samples late, 5 ms. After `Canceller::new` nothing asks for memory (`tests/no_alloc.rs`), and nothing locks or waits. No C and no `unsafe`.

`Parts` uses the decisions of the canceller again, on the voice and on the echo by themselves. So a measurement can tell how much of each is left.

## How it decides that there is an echo

1. **The search votes** every 5 ms. With more than 7 votes in the last 0.6 s of loud sound it believes itself.
2. **Or the filter proves it sooner.** With more than 3 votes the filter hears the last 100 ms again at that delay. If it then tells at least half of the last 50 ms before it has learned from them, the delay is right. Most of the echo that anybody hears is in the first loud word, so this counts.
3. **From then on the filter has to keep confirming it.** Where its estimate is not in the microphone, nothing is taken off and the suppressor waits. If it was right before and the delay jumped, `again.rs` looks for the place where the echo fits. After 1.5 s of loud sound without a match it lets go, and the microphone passes as it is.

**A loud game with a headset can still look like an echo for a moment.** In 400 pieces of 21 s that happened twice, for 2 and 3 s. The voice got at most 0.05 dB weaker in its worst second. [measured, with made game sound] Echo that begins while both talk without a pause may not be found until one of them pauses.

## Never assume an echo

Doubt always means: let the voice through. In particular it may never hold that there is an echo *until* a loud reference without an answer shows that there is none. On our test pieces that would look good, because in them the game is there a second before the voice. In real use it would mute somebody with a headset who speaks at once.

## What is not ours

- **The filter** is a port of `mdf.c` of [speexdsp](https://github.com/xiph/speexdsp), BSD-3-Clause, [text](LICENSE-speex.txt). What is not as there is at the top of the file. The test `our_port_of_the_filter_does_what_the_c_code_does` in `brmble-testkit` holds it against the C code.
- **The search** has the method and most of the numbers of AEC3 of [WebRTC](https://webrtc.googlesource.com/src/), BSD-3-Clause, [text](LICENSE-webrtc.txt). The code is new.
