# Parts of speexdsp

Unchanged files from [xiph/speexdsp](https://github.com/xiph/speexdsp) at commit `738e17905e1ca2a1fa932ddd9c2a85d089f4e845`. That is the commit that Mumble v1.5.939 builds. The licence is BSD-3-Clause, see [COPYING](COPYING).

| Files | For |
|---|---|
| `jitter.c` | The jitter buffer, in the model of how Mumble plays speech: `src/sim/mumble.rs` |
| `preprocess.c`, `filterbank.*`, `fftwrap.*`, `smallft.*`, `math_approx.h` | Noise suppression and volume control, in the model of Mumble's microphone: `src/suppression/mumble.rs` |
| `mdf.c`, `pseudofloat.h` | The echo canceller. Nothing uses it yet, but `preprocess.c` calls one function of it |

Only the testkit uses them. They never become part of the client: `tests/apart.rs` checks that no other crate needs the testkit for more than its tests.

`speex/speexdsp_config_types.h` was written for Brmble.
