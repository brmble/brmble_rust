# 01. Existing Brmble: what is there and what the Rust client must be compatible with

Date: 2026-12-26. Source: `C:\dev\brmble\brmble` at `64842528` (main), plus the prototype `C:\dev\brmble\dot-net-test`.
Paths below are relative to `C:\dev\brmble\brmble` unless stated otherwise.

Evidence labels:

- **[code]** read in the source at the given line.
- **[measured]** I ran it (section 7 describes how).
- **[doc]** only read in a document, issue or commit message.
- **[inferred]** conclusion from the above or from general knowledge, not proven here.

- **[mumble]** read in the official Mumble source, tag `v1.5.939`, paths under `src/`.

## 0. Conclusions

1. **The server can stay unchanged for phase 1.** Voice runs over an unmodified, stock Mumble server. The Brmble server is a sidecar for chat, screen share and games and is not on the voice path. A plain Mumble protocol client can connect, authenticate with a self-signed certificate and talk. [code, measured]
2. **The minimal Rust client is a standard Mumble client**: TLS control channel, `Version`, `Authenticate`, `CryptSetup`, `ServerSync`, then OCB2-AES128 UDP. No Brmble API call is needed for voice.
3. **Pick the protocol generation deliberately.** Today's client announces version 1.2.0 and uses the legacy UDP format. Announcing 1.5 without implementing the protobuf UDP format broke voice before.
4. **The current receive path is the weakest part.** What is called NetEQ is a FIFO: the adaptive target delay is computed but never used, a lost packet is spliced out without concealment, and delay added by one network stall never goes away.
5. **The default gain is wrong.** Input and output volume both default to 250 %, with hard clipping, on top of a 1.5x post-APM gain.
6. **There is no end-to-end audio quality test.** Existing tests are unit tests with synthetic signals. Quality was judged by ear, which explains much of the trial and error in the history.

## 1. Audio path today

### 1.1 Capture and send

| Step | What happens | Evidence |
|---|---|---|
| Device | NAudio `WasapiCapture`, shared mode, event driven, 20 ms buffer. Default device is the *Communications* role. Fallback setting: `WaveInEvent`, 48 kHz/16-bit/mono, 20 ms | [code] `src/Brmble.Client/Services/Voice/AudioManager.cs:610-636`, `:1571` |
| Thread | NAudio's capture thread; priority raised to `Highest` on the first callback. No MMCSS registration in Brmble code | [code] `AudioManager.cs:764-769` |
| Format | Device mix format, float; all channels averaged to mono | [code] `AudioManager.cs:774-803` |
| Resampling | r8brain (24-bit) to 48 kHz, only if the device is not already 48 kHz | [code] `AudioManager.cs:808-865` |
| Conversion | float to int16 (first quantisation) | [code] `AudioManager.cs:876-882` |
| Mute / PTT gate | Drops the buffer here | [code] `AudioManager.cs:887-888` |
| WebRTC APM | 10 ms frames, int16 to float to int16. High-pass on, noise suppression default High, AGC2 on, AGC1 off, **echo cancellation off** | [code] `src/Brmble.Audio/Processing/WebRtcApmProcessor.cs:44-50` |
| Post gain | 1.5x with a tanh soft limiter above 0.85 | [code] `WebRtcApmProcessor.cs:35-38`, `:145-152`, `:160` |
| VAD | libfvad on 10 ms frames AND an RMS threshold with hysteresis, 300-350 ms hangover, 30 ms look-back. Runs *after* AGC and noise suppression | [code] `src/Brmble.Audio/VadGate.cs:43-90`, `VadGateConfig.cs:15-26` |
| Input volume | Multiplier 0-2.5 with **hard clamp**, applied after the limiter | [code] `lib/MumbleVoiceEngine/Pipeline/EncodePipeline.cs:163-179` |
| Opus | libopus **1.3.1**, 48 kHz mono, 72 kbit/s default (24-128 selectable), VBR, complexity 10, signal=voice, fullband, in-band FEC on, expected loss 3 % initially, then observed + 5 (5-25 %). Application `Audio` from 32 kbit/s, else `Voip` | [code] `EncodePipeline.cs:46-57`, `:80-84`; version [measured] |
| DTX | On for VAD and continuous, off for PTT and PTT+ | [code] `src/Brmble.Client/Services/Voice/MumbleAdapter.cs:1014-1017` |
| Framing | One Opus frame per packet, 20 ms default (10/20/40/60 selectable). Sequence counts 10 ms units, so +2 per 20 ms packet | [code] `EncodePipeline.cs:41`, `:199-202` |
| Packet | Legacy Mumble audio: header `(4<<5)\|target`, varint sequence, varint size with `0x2000` as terminator bit, payload. No positional data | [code] `lib/MumbleVoiceEngine/Protocol/VoicePacketBuilder.cs:13-29` |
| Transport | UDP with OCB2-AES128 if crypt is ready and UDP was proven alive in the last 12 s, else `UDPTunnel` over TLS | [code] `lib/MumbleSharp/MumbleSharp/MumbleConnection.cs:226-247` |

Everything from capture to `UdpClient.Send` runs **synchronously on the capture thread**. There is no encoder or network thread in between.

Transmission modes: `Continuous`, `VoiceActivity` (default), `PushToTalk`, `PushToTalkPlus` (`AudioManager.cs:18`, `AppSettings.cs:10`). Plain PTT starts and stops the capture device per press, with a 200 ms hold (`AudioManager.cs:1312-1361`). PTT+ keeps the device running and gates in software.

### 1.2 Receive and playback

| Step | What happens | Evidence |
|---|---|---|
| Socket loop | One `MumbleProcess` thread polls TCP and UDP in turn, one packet each, with `Thread.Sleep(1)` when idle. Normal thread priority | [code] `MumbleAdapter.cs:637-663`, `MumbleConnection.cs:170-185` |
| Decrypt | OCB2 with replay history, late and lost counters; resync request after 10 consecutive failures, at most once per 5 s | [code] `lib/MumbleSharp/MumbleSharp/CryptState.cs`, `MumbleConnection.cs:249-284` |
| Parse | Legacy format only; terminator bit is masked off and **ignored** | [code] `MumbleConnection.cs:329-358` |
| Jitter buffer | One per speaker. Sorted packet list, at most 25 packets. Playout starts after 3 *packets* | [code] `src/Brmble.Audio/NetEQ/JitterBuffer.cs:54`, `:108-117`, `PacketBuffer.cs:21` |
| Decode | On the player's thread, in 20 ms units; int16 output | [code] `JitterBuffer.cs:122-146` |
| PLC | Opus PLC only when the buffer is empty; reset after 25 empty frames (500 ms) | [code] `JitterBuffer.cs:151-167`, `:191-201` |
| FEC decode | **None** | [code] see D3 |
| Volume | 0-2.5 per speaker, hard clamp. A per-user volume *replaces* the master volume | [code] `JitterBuffer.cs:141-144`, `AudioManager.cs:501-523` |
| Mixing | **None in the app**: every speaker has its own output stream, mixed by Windows | [code] `AudioManager.cs:1138-1154` |
| Output device | Default: `WaveOutEvent`, 80 ms, 4 buffers. Specific device: `WasapiOut`, shared, *not* event driven, 80 ms | [code] `AudioManager.cs:1574-1594` |
| Resampling | Left to Windows / NAudio | [inferred] |

Rough mouth-to-ear budget from these settings, without the network: 20 ms capture buffer + 20 ms frame + about 60 ms start buffer + up to 80 ms output, so about **150-180 ms**, plus any delay ratcheted up by D2. [inferred, not measured]

### 1.3 Device handling

- Devices are chosen by MMDevice id. A missing device falls back to default, and settings are repaired on apply (`AudioManager.cs:1557-1572`, `MumbleAdapter.cs:1079-1101`). [code]
- There is no `IMMNotificationClient` anywhere in `src` or `lib`, so no hot-plug or default-device-change handling. [code, searched]

## 2. Audio defects

### 2.1 Defects in the current code

Ordered by expected audible impact. "Rule" is what the rewrite should do instead.

**D1. A lost packet is spliced out, not concealed.** `TryPopFirst` takes the next packet whatever its sequence number (`PacketBuffer.cs:89-99`, called at `JitterBuffer.cs:124`). Gaps are never checked. In a test with one lost packet and a healthy buffer, `ExpandFrames` stayed **0**: 20 ms of speech vanished and the decoder ran over the hole. [code, measured]
*Rule:* schedule by timestamp; for a gap use FEC from the next packet, else PLC.

**D2. The jitter buffer does not adapt, and delay only grows.** `DelayManager.TargetLevel` is used solely for statistics (`JitterBuffer.cs:104`). `DecisionLogic` is constructed but `Decide` is never called, and `CrossFade` and `DecodeToOutput` are dead code. After one 200 ms stall the level rose from 3 to **11 packets and was still 11 after 40 s** of perfect network, while the computed target was 1. The cap is 25 packets (500 ms), after which the oldest are dropped. [code, measured]
*Rule:* act on the target delay, by time-stretching or by skipping in quiet passages, and test for recovery after a stall.

**D3. FEC is sent but never used.** The encoder enables in-band FEC and adapts it to loss. The decoder always passes `decode_fec = 0` when it has data (`lib/MumbleSharp/MumbleSharp/Audio/Codecs/Opus/OpusDecoder.cs`, `Decode`). Brmble listeners pay the bits and get no benefit. At 24-72 kbit/s the encoder chose hybrid mode, which can carry FEC data; I did not confirm that it was present in the packets. [code, measured mode only]

**D4. Default gain of 250 % in both directions, with hard clipping.** `InputVolume = 250, OutputVolume = 250` (`src/Brmble.Client/Services/AppConfig/AppSettings.cs:8-9`; same defaults in `AudioSettingsTab.tsx:56-57`). The 1.5x soft limiter was added to stop clipping (#597), but the 2.5x hard clamp comes *after* it. With the synthetic `noise_speech.wav` at about -20 dBFS, 0.4 % of samples clipped at the sender and **12.4 % at the receiver**. Louder real speech should be worse. Introduced in `d8499920`. [code, measured]
*Rule:* unity gain default, float throughout, one limiter as the last step.

**D5. Silence gaps when a specific output device is selected.** `JitterBufferWaveProvider.Read` serves whole 960-sample frames and **zero-fills the remainder** (`AudioManager.cs:556-581`). That is safe for `WaveOutEvent` (exact 20 ms buffers). `WasapiOut` asks for whatever space is free: I measured requests of 2400, 1920 and 2880 samples, which makes **12.4 % of the output zeros**. [code, measured]
*Rule:* a sample-accurate FIFO between 10/20 ms processing and the device callback.

**D6. PLC runs the decoder too far ahead.** `DecodePlc` passes the full 5760-sample buffer (`src/Brmble.Audio/Codecs/MumbleOpusDecoder.cs:39-52`), so each call synthesises **120 ms**, of which at most 20 ms is played. Consecutive concealment frames are therefore not continuous, and the decoder state is wrong when speech resumes. [code, measured]

**D7. Sequence restarts at 0 on every PTT press.** `StopMicLocked` sets the pipeline to null; the next start falls back to `CurrentSequence ?? 0` (`AudioManager.cs:339`, `:736-737`). A Brmble receiver rejects packets more than 100 ms behind the last one played (`PacketBuffer.cs:50-52`), unless the jump back exceeds 100 units (`JitterBuffer.cs:41`, `:70-77`). With 0.8 s of talk, a 300 ms pause and a new press, **12 of 40 packets (240 ms) of the new sentence were rejected**. After an 800 ms pause: none. [code, measured]
*Rule:* a new press continues the running frame counter, like official Mumble. Mumble lets the counter run through silence and resets it to 0 after 5 s of silence (`mumble/AudioInput.cpp:864`, `:1003-1004` [mumble]), so a receiver must accept both. See 02, section D.4.

**D8. Locks and blocking work on real-time threads.**

- One `_lock` guards capture state, all speakers and device changes. In VAD mode encoding, encryption and the socket send all happen while holding it (`AudioManager.cs:949-975`).
- `FeedVoice` creates and starts a playback device under the same lock on the network thread at a user's first packet (`AudioManager.cs:1103-1157`). That stalls all packet reception and can stall capture.
- The TCP send lock is held while handling every incoming control message (`TcpSocket.cs:215-219`); tunnelled voice from the capture thread needs that lock (`:121-133`).

All [code]; audible effect [inferred].

**D9. Polling receive loop.** `Thread.Sleep(1)` depends on the Windows timer period, and Brmble never calls `timeBeginPeriod`. Measured UDP ping over **loopback averaged 15.4 ms**, consistent with timer granularity in the poll loop rather than network time. [code, measured; cause inferred]
*Rule:* blocking or async receive on a dedicated thread, timestamp at arrival.

**D10. Garbage on the audio paths.** Per packet or frame: `new byte[1275]` plus copies (`EncodePipeline.cs:193-199`), `new double[]` per resampler call (`R8BrainResampler.cs:56`), several arrays and AES transform objects per crypt operation (`OcbAes.cs`, `CryptState.cs`), `ToArray` per decode (`MumbleOpusDecoder.cs:25`), VAD decision objects per 10 ms (`VadGate.cs`). A GC pause hits capture and playback together. [code; effect inferred]

**D11. No clock-drift compensation.** With the sender 0.1 % fast, the buffer grew from 3 to 5 packets in 58 s and would keep growing to the cap. A slow sender runs the buffer dry and triggers PLC. [measured for fast, inferred for slow]

**D12. A lost capture device leaves the mic dead.** `RecordingStopped` only logs (`AudioManager.cs:619-625`) and `_micStarted` stays true, so later `StartMic` calls return early (`:599`). [code; not reproduced with real hardware]

**D13. Clipped PTT onset.** Plain PTT opens the capture device after the key press, and there is no pre-roll. [code; delay not measured]

**D14. No echo cancellation.** Speaker users will echo. Not a regression against headphones-only use, but Mumble offers it. [code]

**D15. Start buffer counts packets, not time.** Three packets is 30 ms for a 10 ms sender and 180 ms for a 60 ms sender (`JitterBuffer.cs:110`). [code]

**D16. Displayed packet loss is wrong for non-20 ms senders.** The gap calculation hard-codes 2 units per packet and the totals are cumulative for the whole session (`AudioManager.cs:1118-1136`, `:1174-1180`). A 60 ms sender would look like about 66 % loss. Display only. [code; percentage calculated]

**D17. Teardown race.** Players are stopped and the decoder is destroyed immediately after (`AudioManager.cs:1186-1195`, `:1224-1234`), while the player thread may still be decoding. [inferred]

### 2.2 History: tried, reverted, learned

| When | What | Outcome and lesson |
|---|---|---|
| Feb 2026, prototype | OCB2 in MumbleSharp was really OCB1; then a checksum bug on partial last blocks dropped about 94 % of packets | Rewritten. **Test crypto against official vectors and all lengths, not only multiples of 16.** [doc] `dot-net-test/docs/plans/2026-02-14-real-audio-io-report.md` |
| Feb 2026, prototype | Opus frames split at 480 bytes; mixed 20/40/60 ms frames | Robotic, uneven audio. One whole frame per packet, fixed duration. [doc] same report |
| Feb 2026, prototype | MumbleSharp's unbounded encode queue | Jitter growing after about 30 s; bypassed (`aa2762d`). **Bound every queue.** [doc] |
| Feb 2026, prototype | SpeexDSP jitter buffer: clock runaway, pre-fill, 50 Hz buzz; fixed, restored and reverted several times | Abandoned (`83a1fee`, `511cd03`, `a23ce96`). The device pre-fill advanced the playout clock before any packet arrived. [doc] |
| 2026-02-17 | Protocol version raised to 1.5.0, server stopped sending usable voice | Reverted to 1.2.0 (`5acaf9c6`). See section 3.3. [doc] |
| 2026-02-23/24 | Protobuf/legacy fallback parser (PR #124) | Reverted the next day for a voice regression (`df6a6eac`). [doc] |
| 2026-03-05 | Delay-based jitter buffer setting (PR #208) | Reverted (`49c23d05`); no reason recorded. [doc] |
| 2026-03-18/19 | NetEQ-style buffer. The timer-driven mixer and ring buffer were choppy and were replaced the same day by device-pull (`f8a7a013`) | **Let the device clock drive playout.** `AudioMixer`, `PlayoutTimer` and `RingBuffer` remain as unused code. [doc, code] |
| 2026-03-19 | Timestamp lookup missed packets from other clients; replaced by "pop whatever is first" (`a41514c5`) | This fixed interop but **created D1**. The real cause was wrong sequence units, fixed only in July (`8f3f7571`). [doc, code] |
| Mar-May 2026 | RNNoise, GTCRN, SpeexDSP and a home-grown AGC, one after another | All removed in favour of WebRTC APM only (`5dbd3b6a`). The home-grown AGC caused artefacts (#457). [doc] |
| 2026-04-17 | 60 ms capture buffer and synchronous log writes in the capture callback caused bursts (#461) | 20 ms buffer, background log thread (`90bfe803`, `122c45c5`). **Never do I/O in the callback.** [doc] |
| 2026-04-17 to 07-18 | PTT debounce added, then removed because it could leave a held key dead | `5785d031`, `6c916236`. Starting and stopping the device per press caused most of these races. [doc] |
| 2026-05-02 | Silence tail replaced by the Mumble terminator bit | `ac3ff90c`. The Brmble receiver still ignores that bit. [doc, code] |
| 2026-07-18 | **Sequence advanced by 1 instead of 2 per 20 ms packet for five months** | `8f3f7571`. Half-speed timeline for classic Mumble receivers. An interop test would have caught it. [doc] |
| 2026-07-18 | Resampler recreated mid-stream, garbage samples, stale leftovers across PTT | `c68ed88c`. Keep DSP state for the life of the stream. [doc] |
| 2026-07-20 | UDP had no liveness check, fallback, resync or stats; adaptive FEC was never connected | `ca100e38`, `442c6dcd`, issue #595. An earlier session wrongly concluded that all voice used TCP, because the client reported zeros. **Report statistics correctly from day one.** [doc] |

### 2.3 Work that never landed

- `.worktrees/neteq-phase3-receive-quality` (PR #458, still open): calls the decision logic and adds SoundTouch time-stretching, configurable delay and per-second telemetry. It would address D2, but still pops packets without checking gaps, has no FEC decode and keeps the 120 ms PLC call, so **D1, D3 and D6 remain**. Its stretcher starts cold and falls back to a 2 ms cross-fade. Comfort noise was removed after audible hiss. SoundTouch is LGPL-2.1. [code, doc]
- `.worktrees/apm-spike`: no commits ahead of main; it was merged. [code]

## 3. Server side

### 3.1 What it is

| Component | Detail | Evidence |
|---|---|---|
| Voice | Image `mumblevoip/mumble-server:latest`, unmodified. On 2026-12-26 that resolves to **1.5.939** | [code] `docker-local/docker-compose.yml`; version [measured] |
| Brmble server | ASP.NET (.NET 10), HTTPS on 8080 with a self-signed certificate; accepts any client certificate and identifies users by its SHA-1 hash | [code] `src/Brmble.Server/Program.cs:24-36`, `Auth/CertificateHasher.cs` |
| Matrix | Continuwuity v0.4.6, inside the Brmble container; chat only | [code] `src/Brmble.Server/Dockerfile` |
| LiveKit | v1.9.11, inside the Brmble container; **screen share only, not voice** | [code] same file |
| Link to Mumble | ZeroC Ice on TCP 6502: callbacks, user registration, ACL. No Ice authenticator is installed | [code] `src/Brmble.Server/Mumble/MumbleIceService.cs:128-170`; authenticator [searched] |

`:latest` is not pinned, so the voice server can change underneath the tests. The Rust tests pin 1.5.939. Production follows `:latest` too and updates itself, according to the owner; on 2026-12-26 that was 1.5.939. A scheduled workflow therefore tests our client against that tag every night.

Local Mumble settings: port 1911 (not the default 64738), HTML allowed, no message length limits, Ice on all interfaces, and a `brmble` marker in the welcome text. No bandwidth or Opus setting is configured, and no server password key is present in the files I read. [code]

### 3.2 Authentication

- Identity is a self-signed **ECDSA P-256** certificate valid for 100 years, stored as an unencrypted PFX per profile (`src/Brmble.Client/Services/Certificate/CertificateService.cs:852-868`; open issue #355). [code]
- Mumble gets a username, usually an empty password, stored channel access tokens, and the certificate over mTLS (`MumbleAdapter.cs:503-504`). [code]
- After `ServerSync` the client finds the API URL in the welcome text and calls `POST /auth/token` with the same certificate. That yields Matrix credentials and may register the user in Mumble. **Voice does not depend on it.** [code] `MumbleAdapter.cs:4314-4362`, `src/Brmble.Server/Auth/AuthEndpoints.cs:16-130`
- To keep a user's existing identity, the Rust client must load the same PFX. A new certificate is a new user, and a registered name will then be refused by Mumble. [inferred for the refusal]
- The .NET client accepts every server certificate (`BrmbleTlsClient.cs:73-76`). The rewrite pins on first use. [code]
- The .NET client is limited to TLS 1.2 by its library (`BrmbleTlsClient.cs:46-52`). The server also lists TLS 1.3 ciphers, so Rust can use 1.3. rustls presents this kind of certificate and accepts a self-signed server: `brmble-client` logs in at server 1.5.939. The server negotiates TLS 1.3, also with the post-quantum key exchange X25519MLKEM768. [code, measured]

### 3.3 UDP format: legacy or protobuf

- Encryption is standard Mumble **OCB2-AES128** with a 4-byte header: nonce byte plus 3 tag bytes. [code, measured]
- A 1.5 server supports both audio formats and chooses per client from the announced version. Clients below 1.5 get the legacy format. [mumble: `MumbleProtocol.h:111`; consistent with commits `5acaf9c6` and `ccd0c031` and with my test]
- The existing client sends `version_v1 = 1.2.0` (`TcpSocket.cs:72-78`) and receives legacy packets from server 1.5.939. [measured]

**Recommendation:** milestone 2 announces **1.4.x** and uses only the legacy format. The legacy format is proven here with announced version 1.2.0; 1.4.x avoids the warning text that the server sends to clients below 1.4 when channel listeners are enabled (`murmur/Messages.cpp`, after `SuggestConfig` [mumble]). 1.4.0 behaves the same for voice: 1800 of 1800 packets arrived at server 1.5.939 with `crates/brmble-proto`, over UDP and through the tunnel. [measured] The packet codec sits behind an interface; protobuf UDP with version 1.5 is a separate item in milestone 5. Never announce 1.5 or higher before the protobuf format works in both directions.

**A 1.5 server loses one of 256 legacy packets.** It looks for unencrypted pings before it decrypts. An encrypted datagram whose first byte, the nonce, is 1 looks like a ping in the new format; the server then also expects the new format inside and drops the voice after decrypting it, without counting a loss (`MumbleProtocol.cpp`, `UDPDecoder::decode`). [mumble] Before the workaround exactly the packets with nonce byte 1 were missing, 7 of 1800. [measured] The Rust client puts a ping without meaning in that place. The encrypted bytes of one in 13 happen to be a valid ping; the server then stops before decrypting and counts one packet as lost, although no voice is missing. [mumble] With server 1.5.939 on one PC that was 4, 5 and 7 of 18,000 packets. [measured] So the client encrypts another ping if that happens, before anything leaves; then it was 0 in the same three minutes. [measured] The existing client must have the same loss. [inferred]

### 3.4 Connection checklist for the Rust client

Framing on TCP: 2-byte type, 4-byte length, both big-endian, then protobuf. `UDPTunnel` carries a raw voice packet instead of protobuf. Every line below is a test case for milestone 2. The numbers marked [proposal] are ours and can be tuned; the rule behind them stays.

**Limits on what the server sends**, checked before any memory is allocated:

- A TCP length above 8,388,607 bytes (`0x7fffff`, Mumble's own limit, `Connection.cpp:153` [mumble]) closes the connection. Read the length as unsigned.
- A `UDPTunnel` or UDP packet above 1024 bytes (`MAX_UDP_PACKET_SIZE`, `MumbleProtocol.h:68` [mumble]) is dropped.
- A voice packet with a truncated number, or with a payload length that does not match the packet, is dropped whole and counted.
- A control message of a type that the client uses and that does not parse closes the connection. All other types are skipped without decoding them, and lists that nothing reads are left out: a list of empty entries takes up to 135 times its size in memory, so one ban list of 8 MB would take 1.1 GB. [measured at 100 KB]
- *Negative tests:* a header announcing 2 GB, a truncated frame, a truncated and an inconsistent voice packet, a broken `CryptSetup`. No crash, no large allocation, no sound.

**Connect**

1. Resolve the host, open TCP, start TLS with the client certificate. Pin the server certificate on first use. **A different certificate later stops the connection before `Authenticate`**: no username, password or token is sent, the old pin stays, and automatic reconnecting ends. Only an explicit choice by the user replaces the pin; without a user present the answer is no. The existing client accepts every certificate (`BrmbleTlsClient.cs:75` [code]). *Negative test:* a headless client reconnects to a server with another certificate and sends nothing after the TLS handshake.
2. Send `Version` (1.4.x, see 3.3), then `Authenticate` (`username`, optional `password` and `tokens`, `opus = true`).
3. Receive `Version`, `CryptSetup` (key, client nonce, server nonce), `CodecVersion`, `ChannelState` and `UserState` messages, `ServerSync` (own session id, **`max_bandwidth`**), `ServerConfig`, optionally `SuggestConfig`. The server sends them in this order, parents before their channels and our own `UserState` before `ServerSync` (`murmur/Messages.cpp:340-563`, `msgAuthenticate` [mumble]). Only that last rule matters to us: a `ServerSync` for a user that was never announced closes the connection, as in Mumble (`mumble/Messages.cpp`, `msgServerSync` [mumble]). `CryptSetup` and `CodecVersion` may also come later. Ignore unknown types instead of failing.
4. **`Reject` is final by default**, also for unknown types, and overrules the network-loss rule in 16. Show the reason and wait for the user. The existing client never retries after a `Reject` either (`MumbleAdapter.cs:691-699` [code]). Two exceptions, only during an automatic reconnect: `ServerFull`, because our own lost session may still count, and `AuthenticatorFail`, which means "try again later". At most 5 attempts with the pauses of 16, then stop. [proposal] *Negative test:* a wrong password leads to exactly one attempt.

**Voice transport**

5. Open UDP to the same host and port. Send an encrypted ping at once, then every 5 s, **every second until 10 s after the last voice that we sent or received, and every 250 ms while we talk ourselves** [proposal]. Voice of others shows by itself that UDP works, but only an answer shows that our own voice arrives; the server has no limit on pings, only on voice bandwidth (`murmur/Server.cpp`, `run` and `processMsg` [mumble]). Also send a TCP `Ping` every 5 s, including good/late/lost/resync counters. The server drops a client after 30 s without a **control message** (`murmur/Meta.cpp:86`); UDP traffic does not count (`murmur/Server.cpp:1735`), so the TCP ping keeps the session alive. [mumble]
6. Until an encrypted UDP ping echo or voice packet arrives, send voice through `UDPTunnel`. After that, use UDP. Repeat a ping every 50 ms when its echo is 100 ms later than the last one, or when voice of others stops for 150 ms without an end. **UDP is dead when no ping was answered for 0.8 s on top of a round trip, and TCP has just answered one**: switch to the tunnel. [proposal] TCP crosses the same network, so if that is silent too, UDP is not the problem, and speech through the tunnel gets there later or not at all. [measured] So just before those 0.8 s are over, send the next TCP `Ping` early. It takes the place of the regular one: every packet more in a network that loses nearly everything is one more chance that TCP stands still. Until its answer comes, voice stays on UDP with a ping every 50 ms, and the first way that answers gets it. An answer that took over 0.2 s more than a round trip over UDP may have been stuck in TCP. So ask once more, and then any answer counts. Only the first answer to the latest TCP `Ping` counts. Keep the exact time at which that one left: the echo is rounded to microseconds, and the first lost ping over UDP often leaves at the same moment. The TCP `Ping` does not move the voice of the server, only a packet in the tunnel does (`murmur/Messages.cpp`, `msgPing` [mumble], [measured]). A dead UDP costs 0.8 to 1.1 s of a conversation. If UDP died in a silence and somebody else starts to talk, it is up to 1.8 s, and up to 5.8 s after a silence of 10 s. [simulated] A shorter limit leaves UDP for losses that pass: on N4 0.01 times per hour with 0.8 s, 0.3 times with 0.6 s and 5 times with 0.4 s. [simulated] If a ping leaves more than 100 ms too late, the client itself stood still: count from there again, because the echoes of that time can still be in the socket. An echo that took more than 3 s never counts, and that is the only limit for the round trip. With two limits, a steady round trip between them makes voice change its way for ever. [simulated] **Back to UDP** when echoes came for 1.5 s without a break of 1.2 s, and at least 2 s after the switch. Ask every 500 ms for that. The 2 s double, up to 60 s, each time that UDP dies again within 10 minutes, so that voice does not swing. [proposal] Do not send our last second of speech again through the tunnel: Mumble keeps the delay of such a burst, a second, long after it. [simulated] Accept voice from both at any time. On switching, send one packet through the tunnel **even when the user is silent or muted**: the server keeps sending to the old UDP address until it receives something through the tunnel (`murmur/Server.cpp:1748` [mumble]); a ping is enough. **The way back needs voice:** only a voice packet over UDP makes the server use UDP again, a ping does not (`murmur/Server.cpp:994` [mumble]). A listener therefore sends one voice packet without sound to a whisper target that is not registered, which reaches nobody. [measured] The server handles TCP and UDP apart from each other. When it gets to our ping through the tunnel only after that packet, it stays on the tunnel until the client repeats the packet. The client does that when voice still comes through the tunnel: at most every second in the first 10 s after its change to UDP, and at most every 5 s after that. [measured with our own test server, inferred for Mumble] Mumble's own rule is no example here: it only falls back when UDP never worked in this connection, because it looks at totals since the start (`mumble/ServerHandler.cpp:659` [mumble]).
7. **A session can be linked to a UDP address only once.** The server looks for an unknown address among users from the same IP address, and takes a user off that list at the first match (`murmur/Server.cpp:952-966`); only a login puts a user on it (`murmur/Messages.cpp:216`). [mumble] After a new port from the router, or a new IP address, UDP therefore stays dead for this session. Use the tunnel at once (6) and keep pinging from the same socket, in case UDP was only blocked. No echo after 30 s: reconnect **once** to get UDP back, preferably in a pause, and close the old connection first. If UDP still fails, stay on the tunnel and do not reconnect for this reason again. [proposal] *Test:* the proxy changes the source port during a call. Voice continues through the tunnel for a talker and for a silent listener, and UDP is back after one reconnect. With UDP blocked for good there is no second reconnect.
8. Resync: a `CryptSetup` with only `server_nonce` replaces the receive nonce; an empty one asks for our client nonce. After at least 10 decrypt failures in a row, or at the first failure when no good packet came for 5 s (Mumble's own rule, `mumble/ServerHandler.cpp:247` [mumble]; after an outage only pings arrive, so 10 failures take 10 s), send an empty `CryptSetup`, **at most once every 5 s**, as the existing client does (`MumbleConnection.cs:274-282` [code]). One good packet resets the count. Ignore datagrams from other addresses than the server's, and nonces of the wrong length. *Negative test:* a steady stream of invalid datagrams never gives more than one request per 5 s, and voice continues through the tunnel.

**Sending**

9. Join a channel with `UserState { session, channel_id }`, **in its own message**: the server drops the whole message, mute state included, if we are in that channel already, may not enter it, or it does not exist (`murmur/Messages.cpp`, `msgUserState` [mumble]). **Send the user's own `self_mute` and `self_deaf`; never clear them on the user's behalf.** Mute, deafen and transmit mode belong to the client, not to the session, and survive every reconnect. After a connect or reconnect a muted or deafened user sends this state directly behind `Authenticate`, without a session id: the server shows a user to the others as soon as it has the login, and this message is the first that can correct it (`msgAuthenticate`, `VICTIM_SETUP` in `murmur/Messages.cpp` [mumble]). No audio leaves the client until the state is applied locally, sent to the server, and the channel is rejoined; push-to-talk then follows the key as it is at that moment. Server mute and suppress also silence us, without an error. *Negative test:* a muted user with continuous transmission loses the network and reconnects. The proxy sees no voice packet, and the server shows the user as muted. The same for deafen.
10. Send voice with target 0 and a sequence in 10 ms units; set the terminator bit on the last frame of an utterance.
11. **Stay under `max_bandwidth`.** The server counts 32 bytes of overhead plus the Opus payload per packet and drops the excess without telling us (`murmur/Server.cpp`, `processMsg`; `murmur/ServerUser.cpp`, `addFrame` [mumble]). At 10 ms per packet that overhead is 25.6 kb/s, against 12.8 kb/s at 20 ms. Example: 64 kb/s in 10 ms packets counts as 89.6 kb/s, so a 72 kb/s limit would drop part of it. Follow Mumble's approach: first use longer packets, then lower the bitrate (`mumble/AudioInput.cpp:666-690` [mumble]). The default limit is 558 kb/s; the production value is unknown. A `ServerConfig` can change it during the session. Until 360 packets have arrived, the server divides by the age of the connection, so it also drops a packet that comes too soon after the login: with a limit of 96 kb/s and 20 ms packets, during about the first 10 ms (`addFrame` [mumble]; how often [measured]: [README of the testkit](../../crates/brmble-testkit/README.md#a-call-while-the-network-changes-n10-and-n12)).
12. The server limits control messages to 1 per second with a burst of 5 (`murmur/Meta.cpp:138-139` [mumble]). It drops the rest without an answer. `Version` and our own `UserState` count, `Ping` and `CryptSetup` do not. It counts whole seconds and forgets the remainder (`murmur/ServerUser.cpp`, `LeakyBucket`), so one message per second is slightly too fast. [mumble] Combine rapid changes, but mute and channel separately (9), and send the final state.

**Leaving and errors**

13. `PermissionDenied`: show it and keep the old state.
14. `UserRemove` for our own session: kick or ban, with reason. Never reconnect automatically after either.
15. "You connected to the server from another device" is also a `UserRemove`: the server removes the older session when the same user logs in again (`murmur/Messages.cpp`, "Kick ghost" [mumble]). Reconnecting automatically would make two clients push each other out in turn, so do not.
16. Network loss: reconnect after 2, 4, 8, 16 and then every 30 s until the user cancels, as the existing client does (`MumbleAdapter.cs`, `ReconnectLoop` [code]). Restore the state of item 9 and rejoin the last channel. Start again at 2 s only after a connection that lasted 30 s. **At most 6 automatic attempts in any 120 s** [proposal], whatever their reason, the reconnect for UDP (7) included; attempts by the user count but never wait. More than 10 connections in 120 s, successful ones included, ban the address for 300 s, with everybody behind the same router (`murmur/Meta.cpp:121-124`, `banCheck` [mumble]). This rule never applies after a changed certificate (1), a `Reject` (4), a kick or ban (14) or a login elsewhere (15).

One behaviour to know: the existing client mutes and deafens itself when it lands in the root channel ("leave voice", `ActivateLeaveVoice` in `MumbleAdapter.cs`). That is client policy, not a server rule. [code]

I ran the basic sequence (connect, UDP, join, send) with the existing C# library against a clean stock 1.5.939 container, without any Brmble server: both clients authenticated with fresh self-signed certificates, UDP was proven within 7 s, and **150 of 150 voice packets arrived** with sequences 0, 2, 4, ... [measured]. The local compose file was not run; `README.md:13-19` documents standard clients as supported. The official client was tested later, with the Rust client: voice goes both ways with 1.5.857 and 1.5.939 (`crates/brmble-testkit/official/check.sh`). [measured]

### 3.5 Moving an existing user to the Rust client

- **Certificate:** `cert.Export(X509ContentType.Pfx)` without a password (`CertificateService.cs:864`). [code] rustls does not read PKCS#12 itself. The crate `p12-keystore` reads a file made by this exact .NET call, `ring` accepts the key, and the server sees the same certificate hash. [measured]
- **Settings:** `config.json` in the Brmble application data folder; stored server passwords are encrypted with Windows DPAPI for the current user, plus an extra entropy value (`src/Brmble.Client/Services/Security/SecurePasswordStorage.cs:18`, `:44`). [code]
- **Files of the first versions:** `servers.json` instead of `config.json`, with names that start with a capital, and one certificate for everything in `identity.pfx`. The old client converts both when it starts, the certificate only while there are no profiles (`Load` and `MigrateIdentityPfx` in `AppConfigService.cs` [code]). The import reads them under the same conditions, as a profile "Default", and leaves them where they are.
- **Passwords stay encrypted.** The import decrypts saved server and channel passwords in memory and stores them only encrypted with DPAPI. An entry that cannot be decrypted, because it is damaged or from another Windows account, is skipped and the user is asked at the next connect; the encrypted text is never used as a password. If encrypting fails, the password is kept for this session only. The old client writes plain text in that case (`AppConfigService.cs`, `TryEncryptPassword` [code]), so the import may also find plain-text passwords and must encrypt those. *Negative tests:* a damaged entry, and a failing encryption; neither leaves a readable password on disk. Both are in `crates/brmble-client/tests`.
- **Import is read-only.** The Rust client copies what it needs, never changes or deletes the old files, and stores its own copy of the private key encrypted with DPAPI. The current PFX is not encrypted (issue #355). A folder written by the original `AppConfigService.cs`, with test data, was imported completely and stayed unchanged. [measured]
- **User name:** the old client uses the registered name of a server, unless that server has a profile of its own (`Brmble.Web/src/App.tsx:3518` [code]). The import does the same, so that a registered user keeps the name.
- **Not at the same time:** old and new client with the same certificate remove each other, see 3.4 item 15. The old client has a reconnect loop; whether the two would keep alternating was not tested.

### 3.6 Security points

- The local compose file binds Ice to all interfaces inside the container without an Ice secret, and does not publish port 6502 to the host. [code] On the production server the port is not reachable from outside, according to the owner (2026-12-26, not checked by us). Keep it that way: anyone who can reach an unprotected Ice port controls the server.
- The API address comes from the server's welcome text. Later phases must pin that certificate as well, because the old client accepts any.

### 3.7 Running the server locally

Voice only, enough for phase 1:

```bash
docker compose -f docker-local/docker-compose.yml up -d mumble   # TCP and UDP 1911
```

The compose file parses with the existing `docker-local/.env`; I did not start it. A direct alternative, which is what I used:

```bash
docker run -d --rm --name mumble-test -p 127.0.0.1:64799:64738/tcp -p 127.0.0.1:64799:64738/udp mumblevoip/mumble-server:latest
```

Full stack: copy `docker-local/.env.example` to `docker-local/.env`, fill in `MATRIX_SERVER_NAME` and `MATRIX_APPSERVICE_TOKEN`, then run `docker compose -f docker-local/docker-compose.yml up -d --build`. The API is on 1912. [doc; not run]

## 4. Tests, benchmarks and audio worth reusing

| Item | Use for the rewrite |
|---|---|
| `tests/MumbleVoiceEngine.Tests/Crypto/*`, `Protocol/*` | **Port.** OCB2, nonce handling, varints, packet build and parse |
| `lib/MumbleSharp/MumbleSharpTest` (`UdpPacketReaderTest`, `CryptStateTest`, `OcbAesTest`) | Port the vectors |
| `tests/MumbleVoiceEngine.Tests/Pipeline/EncodePipelineTest.cs` | Port the sequence-stride and terminator cases |
| `tests/Brmble.Audio.Tests/NetEQ/*` | Ideas only. They use a fake decoder and did not catch D1, D2 or D6 |
| `tests/Brmble.Audio.Tests/VadGateTests.cs` and `fixtures/vad-realtalk-2026-05-02.csv` | Small regression trace of RMS values from a real conversation; contains no audio |
| `tools/ApmBench` | WAV in, APM, WAV out, with RMS/peak/clip metrics. Good shape for a Rust tool, but it has no perceptual metric and covers no codec, network or latency |
| `tests/Brmble.Audio.Tests/fixtures/apm/*.wav` | Three 5 s files, 48 kHz mono. They are **sine mixtures, not speech**, so unsuitable for PESQ, POLQA or ViSQOL. Real speech is still needed |
| `FixtureWaveProvider` (added `79a011eb`, removed `6e070cb0`) | Virtual microphone from a WAV. The idea is exactly what automated end-to-end tests need |
| `[JB]` and `[Loss]` lines in `%LocalAppData%\Brmble\audio.log` | Ad hoc diagnostics; design structured metrics instead |
| CI `.github/workflows/tests.yml` | Runs unit tests on Windows; no audio quality gate |

Missing entirely: end-to-end latency measurement, packet loss and jitter simulation, a reference comparison with the official client, perceptual scores, long-run drift tests and hot-plug tests.

First regression tests to write, each derived from a defect above: single loss is concealed (D1), delay recovers after a stall (D2), FEC recovers a loss (D3), a full-scale signal does not clip at default settings (D4), arbitrary callback sizes give identical output (D5), PTT re-press loses nothing (D7), consecutive concealed frames are continuous and the decoder recovers cleanly (D6), the start of speech survives a PTT press (D13), senders with 10, 20, 40 and 60 ms packets start with the same delay (D15), 0.1 % clock drift for 30 minutes stays stable (D11).

## 5. Non-audio features for later phases

Derived from bridge message names, component folders and server endpoints; not reviewed in depth.

- **Shell:** Win32 window with a WebView2 React UI, tray icon, single instance, close behaviour, zoom, notification badge.
- **Updates:** check, apply and dismiss, with a GitHub release workflow.
- **Startup:** native splash and onboarding wizard.
- **Servers:** saved server list, auto-connect, reconnect loop, import of servers from an installed Mumble.
- **Identity:** certificate generate, import, export and recovery; multiple profiles; default profile per server.
- **Channels:** tree, join, move, leave and rejoin; add, edit, remove, reorder; passwords; channel requests with admin approval.
- **Users:** kick, ban and unban, mute, priority speaker, comments, local mute, per-user volume, registered users.
- **Permissions:** ACL and group editor.
- **Input:** global PTT and shortcut keys, suspended while capturing keys. The keyboard is asked every 50 ms (`GetAsyncKeyState`), the mouse goes through a hook ([05](05-talk-key.md)).
- **Chat:** persistent channel chat over Matrix, bridged with Mumble text messages; message deletion.
- **Direct messages:** Matrix rooms, or Mumble private messages for standard clients.
- **Media in chat:** images, link previews.
- **Notifications:** desktop notifications and text-to-speech.
- **Avatars:** upload, editor and source selection.
- **Screen share:** LiveKit, with audio, quality settings and an in-app viewer.
- **Overlay:** companion overlay with active speakers and messages; custom companion gallery.
- **Games:** rock-paper-scissors, deathroll, a realtime arena, duel queue, spectators and statistics.
- **Paint:** shared drawing sessions on images.
- **Presence:** idle status from Mumble, app and system activity.
- **Other:** themes, Brmblegotchi, service status with packet loss, admin settings.

## 6. Not determined

- Production server configuration, such as `bandwidth`. I did not connect to it. That UDP is open and the Ice port is closed to the outside comes from the owner, not from a check.
- Whether 48 kHz mono at 72 kbit/s sounds equal to the official client; no perceptual comparison was made.
- Real mouth-to-ear latency, for Brmble or for Mumble.
- Whether FEC data is really present in the packets (D3), and how the official client uses it.
- Why PR #208 was reverted, and the exact regression caused by PR #124.
- Behaviour on Bluetooth headsets, on device removal and on non-48 kHz devices.
- Effect of the defects on official Mumble receivers. D4 (sender side), D7 and burstiness can affect them; the other receive defects affect only Brmble listeners.

## 7. How the measurements were made

I copied `src/Brmble.Audio`, `lib/MumbleSharp` and `lib/MumbleVoiceEngine` to a temporary folder and called the unmodified classes from a small console program. No source file in the two repositories was changed.

- D1, D2, D6, D7, D11: 440 Hz sine, real Opus encoder and decoder, simulated packet arrival, one `GetAudio` call per 20 ms.
- D3 and D4: `noise_speech.wav` through the real APM and encoder. The signal is synthetic, so treat the clipping percentages as an illustration.
- D5: `WasapiOut` created with the same arguments as `CreatePlayerFor`, playing silence for 2 s on this PC's default device. Request sizes vary by device.
- D9 and section 3: two clients on loopback against a temporary Docker container, since stopped and removed. The image `mumblevoip/mumble-server:latest` is still in the local Docker cache.
