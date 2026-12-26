# Plan

Status: proposal, 2026-12-26. Background and sources are in [research](research/).

## Goal of phase 1

A Windows client that connects to the existing Mumble server and sends and receives voice at a quality and latency equal to or better than the official Mumble client. This is proven by automated measurements, not by human listeners.

## Decided

| Topic | Decision |
|---|---|
| Scope | Audio first. Everything else waits until audio passes |
| Server | Stays as it is: stock Mumble server for voice |
| Proof | Automated and objective, compared with the official Mumble client |
| Quality bar | Official Mumble tuned for low latency, not its default settings (decided 2026-12-26) |
| Platform | Windows first. Android and iPhone later, so the core must not depend on Windows or on a UI framework |
| UI | Native Rust, most likely GPUI 0.3.0 |
| Design | Letterbox (mockup 3) is the base for the first version. Console (mockup 4) stays open |
| Logo | The existing Brmble logo, unchanged |

## What we know

- The official client can run unattended in a container. Median delay was 116.5-116.7 ms with default settings and 56.5 ms when tuned for low latency. This was measured on Linux with one speaker; Windows has not been measured.
- The current Brmble client removes lost packets instead of concealing them, never uses FEC on receive, does not shrink its buffer after a stall, and clips at its default volume. These become regression tests.
- Perceptual scores missed 20 ms of extra delay and 200 ppm of clock drift in our fault trial. Direct signal measurements found both, so we need both kinds.

## Principles

1. **The audio engine has no clock, threads or I/O.** The same code runs with real devices and in a simulator with a virtual clock.
2. **The test system comes first, and must prove itself.** It has to detect every deliberately injected fault before its results count.
3. **Thresholds are frozen after the baseline.** Changing one is a decision for the project owner, never for the person or agent whose change fails.
4. **Only the device layer knows the platform.** CI checks that the portable crates compile for Android.
5. **The UI is testable from the start.** Interactive elements get stable ids for `gpui-driver`, behind a `driver` feature that is off in release builds. Continuous animations can be paused in test builds.

## Milestones

| # | Deliverable | Done when |
|---|---|---|
| 0 | Test harness: analysis, signals, speech set, fault injection | Every injected fault is detected |
| 1 | Mumble baseline, default and tuned, all network profiles | Repeated runs agree; thresholds frozen |
| 2 | Protocol, encryption, Opus; headless client on a real server | Mumble's crypto vectors pass; voice works both ways with the official client |
| 3 | Audio engine on a virtual clock, jitter buffer, loss concealment | Offline tests pass; jitter buffer chosen on data |
| 4 | Windows audio devices | One hour without dropouts on the real device path |
| 5 | FEC and DRED on observed loss, drift correction, limiter | Better than Mumble under loss, no worse on a clean link |
| 6 | Noise suppression, echo cancellation, automatic gain | No worse than Mumble's defaults |
| 7 | Comparison with the official client on Windows | Phase 1 accepted |
| 8 | First app: Letterbox UI with connect, channels, voice controls | UI flows pass with `gpui-driver`; muting is confirmed by the audio harness |
| 9 | Chat, direct messages, screen share and the other existing features | Planned separately |
| 10 | Android and iPhone | Planned separately |

UI work can start after milestone 2 if other people pick it up, because the UI only talks to the public API of the client crate.

## Pass criteria

Proposed values, to be calibrated in milestone 1. The full list is in [03, section 7.2](research/03-automated-audio-testing.md).

| Measure | Pass |
|---|---|
| Delay, same container rig | At most 5 ms above tuned Mumble and at least 40 ms below default |
| Delay, Windows device path without network | Median at most 60 ms, p95 at most 75 ms |
| ViSQOL and PLCMOS per network profile | Not worse than Mumble by more than 0.10 (95% interval) |
| PLCMOS with burst loss, Brmble to Brmble | At least 0.15 better than Mumble |
| Word error rate | At most 1 percentage point above Mumble |
| Dropouts in one hour on a good network | 0 |
| Clock drift of ±200 ppm for one hour | Delay stays within ±10 ms, no dropouts |

## Main risks

| Risk | Response |
|---|---|
| The `neteq` crate calls itself an early preview | Compare it with a Mumble-like buffer in milestone 3, behind a replaceable interface |
| Low latency needs small Windows buffers, which can cause dropouts on weak drivers | Start small and grow the buffer after an underrun |
| Quality metrics are validated mainly on English | Add Dutch speech with word error rate |
| Real microphones, room echo and Bluetooth are outside the automated tests | Small physical setup before a release, plus opt-in technical statistics |
| GPUI has no official Android support and experimental iOS support | Decide on the mobile UI when that work starts |

## Open questions

| Question | Proposal | Needed by |
|---|---|---|
| Is Brmble strictly non-commercial? | Avoid non-commercial models and datasets, so the answer does not matter | Milestone 0 |
| Which bitrate does the production server allow? | Look it up | Milestone 1 |
| May a virtual audio cable be used on a test PC? | Yes; try the Voicemeeter already present first | Milestone 4 |
| Are noise suppression and automatic gain on by default? | Off until milestone 6 has measured them | Milestone 6 |
| May the official Mumble client be installed on a test PC? | Yes | Milestone 7 |
| Native mobile UI, or Rust everywhere? | Decide when mobile starts | Milestone 10 |
