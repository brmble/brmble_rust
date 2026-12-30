# Brmble (Rust)

Rebuild of the [Brmble](https://github.com/brmble/brmble) desktop client in Rust. Phase 1 is about one thing: voice that is measurably at least as good as the official Mumble client. One point is known in which it is behind: it has no echo cancellation, so with loudspeakers others can hear themselves.

The code is at an early stage. There is a first window for Windows, to talk on a Mumble server: `cargo run --release -p brmble-app`. On a Brmble server its chat has the older messages too, and says for every channel what is new. On another Mumble server it shows what people write while you are connected. [Test versions](https://github.com/brmble/brmble_rust/releases) come from the workflow [Test release](.github/workflows/release.yml), which somebody starts by hand. Without a window, `cargo run --release -p brmble-cli -- --help` does the same. The repository also holds the research and the design mockups.

| Start here | Content |
|---|---|
| [docs/PLAN.md](docs/PLAN.md) | Decisions, milestones, pass criteria, open questions |
| [design/README.md](design/README.md) | UI mockups and how to contribute a design |
| [docs/research/01-existing-brmble.md](docs/research/01-existing-brmble.md) | How the current client and server work, and known audio defects |
| [docs/research/02-audio-stack.md](docs/research/02-audio-stack.md) | How Mumble does audio, chosen crates, architecture |
| [docs/research/03-automated-audio-testing.md](docs/research/03-automated-audio-testing.md) | How audio quality is measured without human listeners |
| [docs/research/04-app.md](docs/research/04-app.md) | The first window: structure, screens, states and steps |
| [harness/README.md](harness/README.md) | The test harness that measures audio quality |
| [spikes/audio-research](spikes/audio-research/README.md) | Throwaway scripts behind the research numbers |

Licence: [Apache-2.0](LICENSE). Code and fonts taken from elsewhere keep their own licence notice.
