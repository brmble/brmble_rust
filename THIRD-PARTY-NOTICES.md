# Third-party notices

Brmble is licensed under [Apache-2.0](LICENSE). Code and files copied or ported from elsewhere keep their own licence. List every such item here in the commit that adds it, with its source, licence and full licence text or a link to a copy in this repository.

Crates that are used as ordinary dependencies are not listed here; `cargo-deny` checks their licences.

| Item | Source | Licence | Where |
|---|---|---|---|
| Fonts in the design mockups | See the licence file next to each font | Open font licences | `design/mockups/assets/fonts/` |
| Mumble control protocol, `src/Mumble.proto` | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-proto/proto/Mumble.proto` |
| Code ported from Mumble: `CryptStateOCB2.cpp`, `TestCrypt.cpp`, `PacketDataStream.h`, `TestPacketDataStream.cpp`, `AudioInput.cpp` (bandwidth), `ServerUser.cpp` (rate limit, in tests) | [Mumble v1.5.939](https://github.com/mumble-voip/mumble/tree/v1.5.939) | BSD-3-Clause, [text](crates/brmble-proto/LICENSE-mumble.txt) | `crates/brmble-proto/src/`, `crates/brmble-proto/tests/` |
