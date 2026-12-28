# Jitter buffer of speexdsp

The files that the jitter buffer needs, unchanged, from
[xiph/speexdsp](https://github.com/xiph/speexdsp) at commit `738e17905e1ca2a1fa932ddd9c2a85d089f4e845`. That is the commit that Mumble v1.5.939 builds. The licence is BSD-3-Clause, see [COPYING](COPYING).

Only the simulator uses it, for the model of official Mumble in `src/sim/mumble.rs`. It never becomes part of the client.

`speex/speexdsp_config_types.h` was written for Brmble.
