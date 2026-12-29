# Parts of speexdsp

The files that the jitter buffer, the echo filter and the preprocessor need, unchanged, from
[xiph/speexdsp](https://github.com/xiph/speexdsp) at commit `738e17905e1ca2a1fa932ddd9c2a85d089f4e845`. That is the commit that Mumble v1.5.939 builds. The licence is BSD-3-Clause, see [COPYING](COPYING).

| Files | For |
|---|---|
| `jitter.c` | the model of official Mumble in the simulator, `src/sim/mumble.rs` |
| `mdf.c`, `preprocess.c`, `filterbank.*`, `fftwrap.*`, `smallft.*`, `math_approx.h`, `pseudofloat.h` | the echo cancellation of Mumble, `src/echo/mumble.rs` |

They never become part of the client. `echo/filter.c` and `echo/after.c` of this crate include `mdf.c` and `preprocess.c` as they are, and add what a test has to see of their inside.

`speex/speexdsp_config_types.h` was written for Brmble.
