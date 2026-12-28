# Does anybody hear you while the app says that you are muted?

This lets the app talk to official Mumble, mutes it while somebody speaks, and looks in the sound and in the packets of two listeners for speech that may not be there. It does the same for the talk key.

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
- **The first listener** is official Mumble with the settings `tuned`. The server is the official one. The image is the one of `harness/rig` with two scripts on top, and nothing in that folder changes. It judges how the microphone closes.
- **The second listener** is `brmble-peer`. It has no buffer and writes down every packet as it comes, so it judges how the microphone opens. Right then Mumble plays the first packet at once, makes up some frames and drops packets until its buffer has settled, so its first 30 to 60 ms are often not what was sent.
- **One recording, three channels, one clock:** the microphone of the talker, the loudspeaker of the first listener, and the clicks. There is a click for every command, and one for the moment at which the model says "muted" or no longer says that it sends.
- **A click is late and never early**, so it could hide a leak. The talker hears every click back. The time that this takes is the most that the click can be late, and it is added to every value.
- **All values are speech at the microphone.** "10 ms after" is a sound that was made 10 ms after the click, whenever it was heard. For that the judge looks for the delay of the speech around every command.

The commands come where somebody speaks, at moments that follow from the number of the recording. They use only the speakers of the split `calibration`.

### What is in a packet

A number in a packet only claims where its sound is from. Old sound in a packet with a good number would be the very fault that this looks for. So `packets.py` looks at the sound itself: **it makes the first 30 packets again from the microphone**. The program begins an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves out up to 12 ms at the begin of a packet until it no longer is. With the right numbers for that, Opus gives the same packets again, bit for bit.

So a search for these few numbers says to the sample where the sound starts, and that nothing else is in those 300 ms. It looks for the first packet everywhere since the last mute or release. If that packet is from before the limit, the event is red, whatever comes after it. If the first packets cannot be made again, or a later one cannot, the event is not judged. It never passes in silence.

The second listener uses the reader of packets that the app has too. A fault in that reader could hide the same thing on both sides. So official Mumble, which shares nothing with the app, has to play the same utterance from about the same moment on. If it does not, the event is not judged.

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
- **The first packets cannot be made again from the microphone.** That happens if the talker lost sound of its microphone right there, as on a computer that is too busy. It would also happen if the app began an utterance in another way than it does now: then `packets.py` has to learn that first.
- **Official Mumble does not play the same**, see above.
- **Nobody speaks there, or the speech around it is not found in the loudspeaker.**

**The smallest leak that is found after a mute is about 20 ms, and not 10.** Official Mumble almost never plays the last packet of an utterance: in 66 of 67 ends of the recordings below, what it played stopped exactly 10 ms before the end of that packet (*measured*). So the judge says up to 10 ms less than what was sent. A leak of 20.2 ms was once measured as 11.2 ms. A smaller one can stay below the limit (*inferred*).

## Not covered

- WASAPI. The virtual devices are those of PulseAudio, in Linux.
- The click in the real window together with real sound. The window tests of the app cover that click without sound.
- A talk key that another program keeps to itself.

## Is the tool itself right?

`tests/test_mute.py` has recordings that were made up, with the real codec. There the leak is known to the sample. The judge finds it to 0.5 ms after a mute, and to 0.05 ms at an unmute.

It was also tried on real recordings with programs that are broken on purpose. The judge was frozen before them (commit dfb7fc8), and nothing in it changed after them. They count for nothing but this. All 14 were valid.

| Program | Recordings | Judged | Red |
|---|---|---|---|
| Good | 9: all kinds and both routes | 120 of 120 | 0 |
| The look back reaches into the mute | 2 | 15 of 16 unmutes | 15 |
| Sound from the mute is sent after the unmute | 1 | 8 of 8 unmutes | 8 |
| The first packet has sound of a second ago, under a good number | 1 | 3 of 8 unmutes | 3 |
| The window says "muted" 15 ms too early | 1 | 7 of 8 mutes | 7 |

In the other 5 unmutes of the fourth one, the old packet came from a pause between words (-48 dBFS or softer), so there was no speech in it to find. They were not judged.
