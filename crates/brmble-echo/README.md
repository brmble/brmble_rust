# brmble-echo

Takes the echo of the loudspeaker out of the microphone, for frames of 10 ms at 48 kHz. **Nothing uses it yet but the measurement** in [`brmble-testkit`](../brmble-testkit/README.md). Whether it goes into the engine is decided there, by [a rule](../brmble-testkit/echo/rule.md) that was written before.

| Part | What it does |
|---|---|
| `search.rs` | Finds how much later the echo comes than the reference, up to 560 ms. **As long as it has found nothing, the microphone passes as it is.** So a headset costs the voice nothing |
| `filter.rs` | The echo filter of Speex, which Mumble uses, in Rust. It learns what the room makes of the reference and says how the echo sounds. That is taken off the microphone. It gets the reference 5 ms before the echo |
| `suppressor.rs` | Turns down what is left, in 23 bands, as long as it is about as loud as an echo would be |

What comes out is `DELAY` samples late, 5 ms. After `Canceller::new` nothing asks for memory (`tests/no_alloc.rs`), and nothing locks or waits. No C and no `unsafe`.

`Parts` uses the decisions of the canceller again, on the voice and on the echo by themselves. So a measurement can tell how much of each is left.

## Never assume an echo

Doubt always means: let the voice through. In particular it may never hold that there is an echo *until* a loud reference without an answer shows that there is none. On our test pieces that would look good, because in them the game is there a second before the voice. In real use it would mute somebody with a headset who speaks at once.

## What is not ours

- **The filter** is a port of `mdf.c` of [speexdsp](https://github.com/xiph/speexdsp), BSD-3-Clause, [text](LICENSE-speex.txt). What is not as there is at the top of the file. The test `our_port_of_the_filter_does_what_the_c_code_does` in `brmble-testkit` holds it against the C code.
- **The search** has the method and most of the numbers of AEC3 of [WebRTC](https://webrtc.googlesource.com/src/), BSD-3-Clause, [text](LICENSE-webrtc.txt). The code is new.
