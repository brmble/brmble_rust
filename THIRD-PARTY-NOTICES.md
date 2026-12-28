# Third-party notices

Brmble is licensed under [Apache-2.0](LICENSE). Code and files copied or ported from elsewhere keep their own licence. List every such item here in the commit that adds it, with its source, licence and full licence text or a link to a copy in this repository.

Crates that are used as ordinary dependencies are not listed here; `cargo-deny` checks their licences. Every release has their texts, and those of the files below, in the folder `licences`.

| Item | Source | Licence | Where |
|---|---|---|---|
| Fonts in the design mockups | See the licence file next to each font | Open font licences | `design/mockups/assets/fonts/` |
| Mumble control protocol, `src/Mumble.proto` | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-proto/proto/Mumble.proto` |
| Code ported from Mumble: `CryptStateOCB2.cpp`, `TestCrypt.cpp`, `PacketDataStream.h`, `TestPacketDataStream.cpp`, `AudioInput.cpp` (bandwidth), `ServerUser.cpp` (rate limit, in tests) | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-proto/src/`, `crates/brmble-proto/tests/` |
| Code ported from Mumble: `AudioInput.cpp` (encoder settings, sample conversion) | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-engine/src/codec/encoder.rs`, `crates/brmble-engine/tests/mumble.rs` |
| Code ported from Mumble: `AudioOutputSpeech.cpp`, `AudioOutput.cpp` (receiving side, a model for comparison) | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-testkit/src/sim/mumble.rs` |
| Jitter buffer of speexdsp, for the same model | [xiph/speexdsp](https://github.com/xiph/speexdsp/tree/738e17905e1ca2a1fa932ddd9c2a85d089f4e845) | BSD-3-Clause, [text](crates/brmble-testkit/vendor/speexdsp/COPYING) | `crates/brmble-testkit/vendor/speexdsp/` |
| Font Atkinson Hyperlegible Next, converted from the WOFF2 file of the mockups to TTF | [googlefonts/atkinson-hyperlegible-next](https://github.com/googlefonts/atkinson-hyperlegible-next) | OFL-1.1, [text](crates/brmble-app/assets/LICENSE-atkinson-hyperlegible-next.txt) | `crates/brmble-app/assets/atkinson-hyperlegible-next.ttf` |
| The logo of Brmble, and the icon of the program that is made from it | The existing Brmble client | Apache-2.0, [text](LICENSE), with the agreement of those who made it | `crates/brmble-app/assets/logo.svg`, `crates/brmble-app/assets/brmble.ico` |
| Icons of Feather: `chevron-*`, `headphones*`, `mic*`, `phone-off`, `server` | [feathericons/feather](https://github.com/feathericons/feather) | MIT, [text](crates/brmble-app/assets/LICENSE-feather.txt) | `crates/brmble-app/assets/` |
| Icon of Lucide 0.300: `settings` | [lucide-icons/lucide](https://github.com/lucide-icons/lucide/tree/0.300.0) | ISC, [text](crates/brmble-app/assets/LICENSE-lucide.txt) | `crates/brmble-app/assets/` |
| Text field, ported from `examples/input.rs` of GPUI 0.3.0. Copyright 2022 - 2025 Zed Industries, Inc. | [crates.io/crates/gpui/0.3.0](https://crates.io/crates/gpui/0.3.0) | Apache-2.0, [text](LICENSE) | `crates/brmble-app/src/view/field.rs` |
| libopus 1.6.1, compiled into the program by the crate `opusic-sys` | [opus-codec.org](https://opus-codec.org) | BSD-3-Clause, [text](crates/brmble-engine/LICENSE-opus.txt) | Not in this repository, but every binary contains it |
| Speech for the test harness: CSTR VCTK Corpus 0.92, by Christophe Veaux, Junichi Yamagishi and Kirsten MacDonald, Centre for Speech Technology Research, University of Edinburgh | [Edinburgh DataShare](https://datashare.ed.ac.uk/handle/10283/3443) | [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/legalcode) | Not in this repository. `harness fetch` downloads the files that are listed, with their checksums, in `harness/corpus/` |
| libpulse, the client library of PulseAudio | [freedesktop.org](https://www.freedesktop.org/wiki/Software/PulseAudio/) | LGPL-2.1-or-later | Not in this repository and in no release. Only the program for the test rig, `brmble-pulse`, links to it, dynamically |
