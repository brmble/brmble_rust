# brmble-noise

RNNoise in two parts that can hear different sound. The noise suppression of `brmble-engine` uses it, and [its README](../brmble-engine/README.md#noise-suppression) says why the parts have to be separate.

- `Ears` is the network. It hears everything and gives 22 gains for each 10 ms, but no sound.
- `Mouth` is the filter. It uses those gains on the sound that it is given, and gives it out 10 ms later.

With the same sound for both, the result is that of the crate to the last bit, except in digital silence. There the crate never stops: its filter against rumble gives smaller and smaller numbers, and the smallest cost a processor more time. Ours gives nothing but zeros after half a second. Per frame that is 39 µs instead of 90 in the second half of the first second, and 38 instead of 44 after that. [measured on a Ryzen 7 9850X3D; other processors can be slower with such numbers] Where they differ, both are below -360 dB of full scale (`tests/split.rs`).

## What is copied

[nnnoiseless](https://github.com/jneem/nnnoiseless) 0.5.2, which is RNNoise in Rust. BSD-3-Clause, [text](LICENSE-rnnoise.txt). The crate itself cannot be used, because the parts that have to be separated are private in it.

| File | |
|---|---|
| `denoise.rs`, `features.rs`, `pitch.rs`, `rnn.rs`, `util.rs`, `weights.rnn` | Unchanged |
| `lib.rs` | Without the modules for C and `dasp` and without its tests. Five lines more, each marked with `Brmble` |
| `split.rs` | Ours: the two parts |
| `fft.rs` | Ours: it takes the place of the crate `easyfft` |

`easyfft` makes its plans and its memory when a thread first asks for a transform. A state that was made on another thread therefore allocates on the audio thread: 52 calls to the allocator in the test, now 0 (`tests/no_alloc.rs`). [measured]

The network is the one of RNNoise v0.1: `weights.rnn` has the same 87,503 numbers in the same order as its `rnn_data.c`. [measured] It comes under the same licence. **What it was trained on was never published.** Its [author](https://jmvalin.ca/demo/rnnoise/) says how clean speech and noise were mixed, but not which recordings those were. [read]
