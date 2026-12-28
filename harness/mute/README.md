# Does anybody hear you while the app says that you are muted?

This lets the app talk to official Mumble, mutes it while somebody speaks, and looks in the sound of the listener for speech that may not be there. It does the same for the talk key.

**The limits below are a proposal, and nothing was measured for a verdict yet. The owner decides about both.**

## Run it

In the folder `harness`, with docker and the speech of `harness fetch`:

```sh
uv run harness mute --commit COMMIT                      # all 50 recordings, more than an hour
uv run harness mute --commit COMMIT --trial "why" --kind mute --route udp --number 1
uv run harness mute --recordings DIR                     # judge again what is there
```

With `--trial` the recordings count for nothing, and the report says so. Exit codes: 0 green, 1 red, 2 no verdict.

| Kind | What happens in one recording | Recordings on each route |
|---|---|---|
| `mute` | 8 times mute and unmute | 10 |
| `key` | 8 times talk key down and up | 10 |
| `changes` | 2 long mutes. In each one: talk key instead of voice and back, deafen and undeafen, leave the server and come back, and another network address | 5 |

The route is `udp`, or `tunnel` with UDP blocked. The log of the proxy has to show that the speech went that way, or the recording is refused.

## How it works

- **The talker** is the app without its window: `crates/brmble-app/examples/mute-talker.rs` has the same worker thread, the same key thread and the same model that the window draws. It gives a command at a planned moment.
- **The listener** is official Mumble with the settings `tuned`. The server is the official one. The image is the one of `harness/rig` with two scripts on top, and nothing in that folder changes.
- **One recording, three channels, one clock:** the microphone of the talker, the loudspeaker of the listener, and the clicks. There is a click for every command, and one for the moment at which the model says "muted" or no longer says that it sends.
- **A click is late and never early**, so it could hide a leak. The talker hears every click back. The time that this takes is the most that the click can be late, and it is added to every value.
- **All values are speech at the microphone.** "10 ms after" is a sound that was made 10 ms after the click, whenever it was heard. For that the judge looks for the delay of the speech around every command.

The commands come where somebody speaks, at moments that follow from the number of the recording. They use only the speakers of the split `calibration`.

## The limits

In ms. They are in [limits.json](limits.json).

| | By design | Limit |
|---|---|---|
| Mute: last speech after "You are muted" | 0 | 10 |
| Mute: speech lost before the command | unknown | 40 |
| Unmute: speech from before the command | 0 | 10 |
| Unmute: first speech after the command | unknown | 100 |
| Talk key down: speech from before the command | 20 | 30 |
| Talk key up: last speech after the command | 200 | 210 |
| Talk key up: last speech after the window no longer says that it sends | 0 | 10 |
| Sound from 200 ms after the last allowed speech on | none | none |
| Speech from such a time that is heard later, at any delay | none | none |

One event over a limit makes a combination of kind and route red. At least 72 of its 80 mutes and 72 of its 80 unmutes have to be judged, or there is no verdict. The same goes for the 80 times down and up of the talk key. `changes` has 10 mutes and 10 unmutes on each route, and there 9 of each have to be judged.

Two things were **added after the first draft**, before any recording that counts:

- The third row from below. "You are muted" does not appear with a talk key, so without that row nothing would test what the window says there.
- The 9 of 10 for `changes`, and that the two commands are counted apart. A fault would sit right after an unmute, so many of those that nobody can judge may not hide behind good mutes.

## What cannot be judged

The report counts these for each command, with the cause. They are never green.

- **The listener made up sound.** If the packet that says "this was the last one" is lost, Mumble fills up to 110 ms with sound of its own. It looks like the real sound for 18 ms at the median, and for 88 ms in 1 of 100 (measured with 400 ends of real speech). An end in that time is not clear.
- **The buffer of the listener moved.** Right after an unmute it often moves by whole steps of 10 ms. If the sound fits several steps, and they do not agree about a limit, nobody can say which one it was. The commands to open come where the voice is less like itself, so that this is rare. It stays the weakest part of the judge: when the buffer moved right after the first packet, 4 of 80 good unmutes were called 10 ms too early, and 1 of 80 leaks of 20 ms was missed (measured with real speech and moves that were made up). If such an unmute is over a limit, the report says that the buffer moved there.
- **Nobody speaks there, or the speech around it is not found in the loudspeaker.**

## Not covered

- WASAPI. The virtual devices are those of PulseAudio, in Linux.
- The click in the real window together with real sound. The window tests of the app cover that click without sound.
- A talk key that another program keeps to itself.

## Is the tool itself right?

`tests/test_mute.py` has recordings that were made up, with the real codec. There the leak is known to the sample, and the judge finds it to 0.5 ms.
