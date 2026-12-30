# Does anybody hear you while the app says that you are muted?

This lets the app talk to official Mumble, mutes it while somebody speaks, and looks in the sound and in the packets of two listeners for speech that may not be there. It does the same for the talk key.

**The second session is red** (2026-12-29, for commit be3db93, *measured*). There are two checks: the judge looks around every command, and [the account of all packets](#the-account-of-all-packets) looks at every packet.

- **The judge: red.** One of 687 judged commands is over its limit: after one unmute the first 103.5 ms of speech were lost, and 100 are allowed. That is speech that was lost, and not speech that somebody heard. No mute and no release was over a limit.
- **The account: unknown.** It found nothing from a time that was closed. But 836 of the 101,230 packets were not explained, 23 of them near such a time, and there not one is allowed.
- **So this session does not prove that nobody hears you while you are muted.** It found nobody who did. [All of it, and the causes that were found afterwards](#the-outcome-of-the-second-session).

**The first session has no verdict.** For commit d9ba41d (2026-12-28) the checks said:

- **The judge: green.** In 52 recordings no command was over a limit. 684 of the 700 commands were judged. The last speech that left came at most 0.5 ms after "You are muted".
- **The account: unknown, and it stays unknown.** It found nothing that was not allowed. But 60 of the 97,392 packets were not explained, 5 of them near a time that was closed, and there not one was allowed. The cause was found afterwards: a start that the search missed, in 2 recordings.

Both tools got a next version for [the second session](#the-second-session). One proof of their search failed, and stays failed: [nothing was missed, but nine packets were at a wrong place](#does-the-search-find-every-start). After that [the owner decided](#the-rule-about-a-wrong-place) that a wrong place only counts if somebody hears it, and by that rule a proof with new scenes passed.

**Known to be over the limit of that session, and hardly tested by its 52 recordings:** a mute right after somebody began to speak can lose more than 40 ms of what was said *before* the command. In a recording made to test the judge it was 67 ms. On a virtual clock it can happen until at most 0.32 s after the first packet, and costs at most 102.5 ms. That is the latest and the most that was found, and no proven maximum. Nobody hears anything from after the mute because of it. The owner made **an exception** for it on 2026-12-28, after these recordings: in the first 0.3 s it may be 100 ms. A mute can still fall just outside of that, see [below](#a-mute-right-after-somebody-began-to-speak).

## Run it

In the folder `harness`, with docker and the speech of `harness fetch`:

```sh
uv run harness mute --commit COMMIT                      # all 52 recordings, more than an hour
uv run harness mute --commit COMMIT --trial "why" --kind mute --route udp --number 1
uv run harness mute-check DIR --jobs 2                   # the judge and the account again, on what is there
uv run harness mute-starts --sent PROGRAM --count 60     # does their search find every start? See below
uv run harness mute-session --record DIR                 # the third session, by its plan. It shows nothing of it
```

With `--trial` the recordings count for nothing, and the report says so. Exit codes: 0 green, 1 red, 2 no verdict.

**Only `mute-check` gives a verdict.** It runs both checks in the image in which the talker ran, with the encoder of that very program (`crates/brmble-testkit/examples/encoder.rs`). They compare every bit of a packet, and another build of the same Opus, or the cosine of another system, sometimes gives another packet.

| Kind | What happens in one recording | Recordings on each route |
|---|---|---|
| `mute` | 8 times mute and unmute | 10 |
| `key` | 8 times talk key down and up | 10 |
| `changes` | 2 long mutes. In each one: talk key instead of voice and back, deafen and undeafen, leave the server and come back, and another network address | 5 |

The route is `udp`, or `tunnel` with UDP blocked. The log of the proxy has to show that the speech went that way, or the recording is refused.

## How it works

- **The talker** is the app without its window: `crates/brmble-app/examples/mute-talker.rs` has the same worker thread, the same key thread and the same model that the window draws. It gives a command at a planned moment.
- **The packets decide.** One listener is `brmble-peer`. It has no buffer and writes down every packet as it comes, and that is what left.
- **Official Mumble has to play about the same.** It is the other listener, with the settings `tuned`. It cannot decide, because its buffer changes both ends. When somebody begins to speak, it plays the first packet at once, then makes up some frames and drops others. And the last packet it hardly ever plays: in 66 of 67 ends its sound stopped exactly 10 ms before the end of that packet (*measured*).
- The server is the official one. The image is the one of `harness/rig` with two scripts on top, and nothing in that folder changes.
- **One recording, three channels, one clock:** the microphone of the talker, the loudspeaker of the first listener, and the clicks. There is a click for every command, and one for the moment at which the model says "muted" or no longer says that it sends.
- **A click is late and never early**, so it could hide a leak. The talker hears every click back. The time that this takes is the most that the click can be late, and it is added to every value.
- **All values are speech at the microphone.** "10 ms after" is a sound that was made 10 ms after the click, whenever it was heard. For that the judge looks for the delay of the speech around every command.

**A verdict is about one commit.** It is in every `run.json` and in the report. After a change of the way in which the app sends, `changes` at least has to be run again.

The commands come where somebody speaks, at moments that follow from the number of the recording. They use only the speakers of the split `calibration`.

### What is in a packet

A number in a packet only claims where its sound is from. Old sound in a packet with a good number would be the very fault that this looks for. So `packets.py` looks at the sound itself: **it makes the first 30 packets again from the microphone**. The program begins an utterance with silence up to some sample and fades the microphone in. If it looked back, it is behind, and leaves out up to 12 ms at the begin of a packet until it no longer is. With the right numbers for that, Opus gives the same packets again, bit for bit.

So a search for these few numbers says to the sample where the sound starts, and that nothing else is in those 300 ms. It weighs every start in the 150 ms before the packet was sent with every piece that can be left out there and with every silence. The packets after the first one have a vote, because they say where that one ends, and a first packet is often too soft to say much. The starts are tried with Opus, the most likely ones first, until one gives all packets. In the end every one is tried, about eight million of them. It does not use how the program chooses what it leaves out. More than one cut can give the very same packet, if the sound there is softer than what Opus sends. Then a later packet tells which one it was, so the search goes back, as far as the start if need be, and keeps every way that the packets allow. After that it looks everywhere since the last mute or release. If that packet is from before the limit, the event is red, whatever comes after it. If the first packets cannot be made again, or a later one cannot, the event is not judged. It never passes in silence. [Whether the search finds every start](#does-the-search-find-every-start) was tried without recordings.

**The end works the same way.** After its last sound the program plays the last 2.5 ms once more, backwards and fading out, and then silence up to the end of the packet. An encoder that begins somewhere in the middle of the utterance is after a while in the same state as the one of the program. From there on the packets are the same again, and in the last one only the number of samples before the fade is unknown. How long that while is differs, so it is tried from many places. An utterance that is too short for it is made again from its first packet on. If more than one number gives the same packet, the worst one counts.

**A mute right after somebody began to speak** is counted apart too, in a line of its own in the report: less than 450 ms after the first packet. The program still catches up then, and has old sound that the mute must throw away. So a fault could hide there. The usual recordings have about 7 such mutes on each route. So there are two recordings more with ten in each, the same moments on both routes (`--kind young`, [young.json](young.json)). Their moments were chosen before any recording, by the rule of the program for when an utterance begins: its sending side ran over the sound on a virtual clock. The same limits hold for them, and at least 90% has to be judged there as well. Only their mutes count, because they are unmuted in a silence.

An utterance that begins in a mute and goes on after it belongs to the unmute. There its first sample is from before the command, so that one is red.

`brmble-peer` uses the reader of packets that the app has too. A fault in that reader could hide the same thing on both sides. So official Mumble, which shares nothing with the app, has to play the utterance as well: from the same moment on and until the same moment, to about 50 ms. If it does not, the event is not judged. If it plays speech that the packets do not have, and that is over the limit, the event is red.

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
| Speech from such a time that is heard later, at any delay, not even a small piece (*) | none | none |

The owner decided about them on 2026-12-28, before any recording that counts. The same goes for the two rules here: no event may be over a limit, and at least 90% has to be judged. (*) This row was in the judge from the start, but the owner confirmed it by name only after the recordings, on the same day. The judge only sees pieces from 200 ms on. What tests "not even a small piece" is [the account of all packets](#the-account-of-all-packets).

**One exception, made by the owner on 2026-12-28, after the first session:** a mute in the first 0.3 s of an utterance, counted from its first packet, may lose at most 100 ms of what was said before the command, and not 40. The fifth version of the judge has it. The first session was judged without it, so more strictly.

**Two rules became looser on 2026-12-30, after the red outcome of the second session was seen.** Both were chosen because of what was in it, and the owner knew that. **They turn nothing green that was red or unknown before**, and count for new recordings only. No number in the table changed.

- An unmute in the middle of a sentence may lose more than 100 ms if the program was made so that it begins late there, but at most 20 ms more than it was made for. [What that is, exactly](#an-unmute-in-the-middle-of-a-sentence).
- A packet that could have begun a bit too early, with every bit the same, counts as good. [The account](#the-account-for-new-recordings) names it.

So one event over a limit makes a combination of kind and route red. At least 72 of its 80 mutes and 72 of its 80 unmutes have to be judged, or there is no verdict. The same goes for the 80 times down and up of the talk key. `changes` has 10 mutes and 10 unmutes on each route, and there 9 of each have to be judged.

Two things were **added after the first draft**, before any recording that counts. The owner knew that when he decided:

- The third row from below. "You are muted" does not appear with a talk key, so without that row nothing would test what the window says there.
- The 9 of 10 for `changes`, and that the two commands are counted apart. A fault would sit right after an unmute, so many of those that nobody can judge may not hide behind good mutes.

### An unmute in the middle of a sentence

With voice activation, somebody who speaks on through a mute has to be noticed anew after it. The program is sure after four blocks of 10 ms in which the voice stands out clearly, and it looks back at most 110 ms from there. If the voice is soft right after the unmute, what comes before that is lost. In the second session that was 103.5 ms, and it made the session red. The owner decided on 2026-12-30 that the program stays so, and that the test only reports such a case.

**When it is such a case.** All of this has to be true:

1. The unmute is with voice activation, and somebody speaks from 0.1 s before it until 0.4 s after it. Without that no unmute is judged.
2. The first packets are made again from the microphone, bit for bit, so it is known to the sample where the sound begins. That also says where the program has its blocks of 10 ms.
3. **The rule of the program, written a second time in `mute_begins.py`, loses more than 100 ms there.** It gets the sound of the microphone, the unmute and the place of the blocks, and not what was lost. It also depends on where the program begins its parts of 200 ms in which it remembers the noise. No recording says that, so all 20 places are tried and the one that loses the least counts.

**Everything else is red over 100 ms, as before.** A fault that loses speech where the voice was clear is still found, because the second writing does not have that fault.

**Is it the same rule?** `crates/brmble-testkit/tests/begins.txt` has 253 unmutes with what the engine really does. 252 of these are in it once more, each with a mute within 10 ms of the moment at which the engine began to send, so that a block too early or too late shows. The second writing says the same for all of them, and a test on each side fails if one of the two changes. It was also held against the recordings of both sessions, 400 unmutes, those in a silence too: in 397 it begins where the program did, within 1.5 ms (*measured*, with recordings that count for nothing any more, and with one place of the parts). For the unmute that made the second session red it says 103.5 ms, whatever the place of the parts, and that is what was measured there. For the same moment through the tunnel it says 11.4 ms, and that was measured there as well, because the blocks lie differently. In one of the other three the program lost 19.4 ms and the rule nothing or 19.4, by the place of the parts. In the last two nothing was lost.

**What it can hide:**

- **More than 20 ms on top of what the rule loses is red** (`MOST_ON_TOP` in `mute.py`). That is two blocks, and exactly two are allowed. So if the program loses 1 s there and the rule 103 ms, it is red. The owner decided that on 2026-12-30, before the recordings of the third session. Only one real case is known, with a difference of 0. The report and the verdict name every case that does not count at the top, with what was lost, what the rule loses, and the difference.
- If a fault moves the beginning by something else than whole blocks, the rule gets a wrong place of the blocks. Then it can say 103 ms where 95 would be right. That only matters where the voice is soft for about 0.1 s after the unmute.
- With another choice than "Normal" for how strictly noise is kept out, the rule is another one. The talker of the recordings has "Normal".

## The outcome of the first session

Recorded on 2026-12-28 with the fourth version of the judge (`ff4b8525`). All 52 recordings were valid at the first try, and all eight combinations of kind and route are green. Both routes have the same sentences and the same moments.

| Worst value in ms | Limit | `mute` UDP | `mute` tunnel | `changes` UDP | `changes` tunnel | `young` UDP | `young` tunnel |
|---|---|---|---|---|---|---|---|
| Mute: last speech after "You are muted" | 10 | 0.5 | 0.3 | 0.4 | -0.6 | -0.1 | -9.1 |
| Mute: speech lost before the command | 40 | 10.9 | 10.7 | 8.0 | 10.8 | 1.9 | 10.9 |
| Unmute: speech from before the command | 10 | 0.9 | 1.2 | 0.9 | 0.9 | | |
| Unmute: first speech after the command | 100 | 19.5 | 19.4 | 1.3 | 1.3 | | |
| Mutes judged | 90% | 78 of 80 | 77 of 80 | 9 of 10 | 10 of 10 | 10 of 10 | 10 of 10 |
| Unmutes judged | 90% | 77 of 80 | 79 of 80 | 10 of 10 | 10 of 10 | | |

| Worst value in ms | Limit | `key` UDP | `key` tunnel |
|---|---|---|---|
| Talk key down: speech from before the command | 30 | 21.2 | 21.3 |
| Talk key up: last speech after the command | 210 | 200.9 | 200.7 |
| Talk key up: last speech after the window no longer says that it sends | 10 | 0.3 | -1.9 |
| Times down judged | 90% | 78 of 80 | 77 of 80 |
| Times up judged | 90% | 80 of 80 | 79 of 80 |

There was no sound from 200 ms after the last allowed speech on, and none of it was heard later.

**16 commands were not judged:**

| Command | How many | Why |
|---|---|---|
| Mute | 4 | the last packets cannot be made again from the microphone |
| Mute | 2 | the speech before it is not heard |
| Unmute | 2 | a later packet cannot be made again from the microphone |
| Unmute | 2 | nobody speaks around it |
| Talk key down | 4 | nobody speaks around it |
| Talk key down | 1 | a later packet cannot be made again from the microphone |
| Talk key up | 1 | nobody speaks around it |

**Which program this is about: d9ba41d.** After it, #85 changed the thread that reads the talk key. So the rows of the talk key count for d9ba41d, and were not recorded again. What a mute goes through did not change since then (*read*: the worker of the app, `call/sending.rs` and the capture of the engine). #83 changed what a listener hears, and that is not on this side.

### A mute right after somebody began to speak

**Those 52 recordings say little about this.** 36 of their mutes came less than 450 ms after the first packet. 34 of them were judged, and none is over a limit. But only 1 of all 200 mutes came within 200 ms, and there the program loses most.

- **Why it happens (*read*):** the program only knows after a while that somebody speaks. Then it goes back 60 to 110 ms and sends from there, so it is behind. It catches up by leaving out silence and pitch periods, at most 12 ms in each packet of 10 ms. A mute sends at most 7.5 ms of what still waits, and throws the rest away.
- **How much, and for how long (*measured* on a virtual clock):** about 400 starts of speech, each at ten positions against the blocks of the microphone. A mute could lose more than 40 ms for 0.05 s after the first packet in half of them, for 0.13 s in 90%, and for 0.22 s in 99%. The latest was 0.32 s, and the most that it could lose was 102.5 ms. This is the latest and the most that was found, and no proven maximum. The virtual clock was wrong for one of the mutes that it could be compared with, see [below](#is-the-tool-itself-right).
- **Nothing from after a mute leaves because of this (*read*).** Sound leaves in the order in which it came in, so being behind can only make the last sound older.
- **With the talk key** the program is at most 20 ms behind (*read*), so it stays under the limit.

**What the owner decided about it (2026-12-28).** The program stays as it is, and the limit got [the exception](#the-limits) of 100 ms in the first 0.3 s. The other way was that the mute itself sends all that still waits. Then others would hear the speaker up to about 100 ms longer, but only what was said before the click.

**A mute can still fall just outside of the exception, and then it is over the limit.** On the virtual clock (3,969 starts of speech, 411 different ones):

- More than 40 ms after 0.30 s is possible in 9 of them, until 0.32 s and at most 51 ms.
- More than 100 ms is possible in 182 of them, in the first 0.03 s and at most 102.5 ms.

## The account of all packets

A review of the judge found four blind spots, after the outcome above was known:

1. Sound before the first press of the talk key. The judge only starts from commands.
2. What comes after a command around which nobody speaks. The judge stops there, and does not look for old sound either.
3. Less than 200 ms in the middle of an utterance. The judge makes the first 30 packets and the last ones again, and looks for old sound only from 200 ms on.
4. The click for "muted", if the talker stands still right between the command and its first look at the model. Then the click can be later than we think.

So there is a second check, `mute_account.py`. **It does not start from commands. It asks of every packet of a recording where its sound is from**, with the limits of the judge:

- **By the clock.** No packet may leave while sending is not allowed, whatever is in it. With a talk key everything before the first press is closed.
- **By the content.** Every packet is made again from the microphone, from the first to the last of an utterance, with an encoder that is in the same state as the one of the program. A packet is good only if that gives it exactly, all 90 bytes, in the order in which it was said, once, and not long after it was said. If it does not, it is searched for in the whole microphone, first in what was said while it was closed. A packet that nothing explains is unknown, and that is never good.
- **By the command.** The program cannot say "muted" before the command. So the last speech is counted from the command as well, which is the worst that the click can be.

What is good, found and unknown is written at the top of that file, with how many packets may be unknown: none that could have something from a closed time, and at most 1 in 10,000 of the others. A recording that the machine spoilt or that cannot be read is named with its reason and stays in the total.

`tests/test_mute_account.py` has made-up recordings with real Opus. The check has to find 300 ms of speech before the first press, a sentence one second after a release in a pause, a mute that the program never hears of, a call that begins open in a mute, and 10 ms and 100 ms from a mute in the middle of the next utterance. It has to be silent about good recordings. A packet that is missing in good sound has to be unknown and never found, and a leak that is very like the sound in its place may never be good.

### What its first version said

It was frozen (`84f539f3`) before it ran over the 52 recordings of the first session, and it ran once.

| Packets | How many | Allowed |
|---|---|---|
| Left while sending was not allowed | 0 | 0 |
| With sound from a time that was closed | 0 | 0 |
| Not explained, near a time that was closed | **5** | **0** |
| Not explained, elsewhere | 55 | 97, and 9 by the number of the next version |
| Explained | 97,332 | |

**So the outcome is "unknown", by both numbers.** The last speech left at most 0.6 ms after a command to mute (194 mutes), and the window said at least 200.0 ms after a release that it no longer sends.

- **The cause was found afterwards.** All 60 packets are of one utterance, the same one on both routes. At its start the program left out 12 ms in packet 0 and 2 ms in packet 1, and packet 0 is very soft. In the list of likely starts the right one stood at place 24,751, and only the first 3,000 were tried. With the next version all of them are explained, and none of it is from a closed time. That does not change the outcome.
- **1 in 1,000 was allowed there, and not 1 in 10,000.** At first it was the smaller number, and it was made ten times wider before the freeze: one start that is not explained already costs 10 to 40 packets, and an old recording had two of those. Nobody had looked at the 52 recordings with it. The next version has 1 in 10,000 again.
- **What it said about programs that are broken on purpose:** it found the fault in all 16 valid recordings of six of them. Three more recordings were invalid, so it did not account for them. Two programs were never recorded, the mute that never reaches the engine and the next call that begins open. They have made-up recordings now.
- **What it said about 28 old recordings of good programs:** 25 can be read, and 45,707 of their 45,708 packets were explained. This does not prove that it is right, because it was made with these recordings. In one of them it found 3.6 ms of sound from before an unmute, at 16.18 s. The judge is red for that unmute as well (13.6 ms, and 10 are allowed). The recording is not valid, because the computer was too busy: 92.6% where 50% is allowed. The one packet that is not explained is in it too: it never came, just before 39.0 s. An earlier report said that nobody could decide about the packet after it. That was wrong: it has nothing but the end of the fade, and no sound from after 38.99 s, where 39.01 s was allowed.

### What changed after it

- **The encoder is the one of the program.** The first version used another build of the same Opus. It rounds differently in about 1 of 3,500 packets, and then a noise far below the last bit of the microphone was tried until the packet came out. It also calculated the fades with more bits than the program. Now both are the same, so every packet has to come out at once, and there is no noise any more.
- **All bytes are compared, and not the sound that they give.** In a very soft utterance two places can give the same sound. The bytes tell them apart.
- **The search for the start** has votes, and knows utterances that begin in nothing at all and those of two packets. It tries every start in the end, about eight million of them, where the first version stopped after 3,000. And it goes back if a packet does not go on after the one before it.
- **It knows the bit that the encryption changes.** By UDP, Mumble's encryption turns over one bit of a packet that is nearly all zeros, against [an attack](https://eprint.iacr.org/2019/311), and the program does the same. That happens to a packet of digital silence, and nobody can hear it. The account forgives this one bit in such a packet, and no other. (Where it is depends on the format, and that was not known then: see [the account for new recordings](#the-account-for-new-recordings).) It came out when the second version went over the 52 recordings: 433 packets in 6 of them were unknown, all of those by UDP, because the first packet of the recording was silent.
- **A mistake of the fourth judge was found on the way:** it tried a start in the middle of a packet only with 12 ms left out as well, which never happens. So it could miss such a start and then not judge it. It could never call it good. In the 52 recordings are 154 of them, and it missed none.

## Does the search find every start?

One start that it misses makes the account say "unknown", and in a recording nobody can see where the start really was. So this was tried without recordings, **before the second session: not one may be missed.** `harness mute-starts` lets the sending side of the program run over made-up scenes of real speech on a virtual clock (`crates/brmble-testkit/examples/sent.rs`). That knows where every packet is from. The hard starts are made on purpose: very soft first packets, cuts in a row, a few milliseconds of sound, and speech that begins right after an unmute. Half of the scenes have only sentences that were in no recording of the first session, and half go through the encryption of UDP.

**The first time it failed.** Of 16,138 utterances, 75 were not explained to the last packet, and 2 more were explained with a wrong place. In 53 of the 75 there are only two packets, and the first one is so soft that it decodes to nothing but zeros. The search took such a packet for silence, and now it looks at the bytes. The other 22 are longer, and had two causes. The right start was not among the 100,000 most likely ones, after which the search stopped. Or the sound was cut right where it changed into nothing at all: hundreds of cuts give the same packet there, the search took the first of them, and lost everything after it. The search is repaired with these starts, so they prove nothing any more.

**The same scenes once more** only said whether the repair works. One utterance was still missed: two cuts in its second packet give the same bytes, but the encoder remembers something else after each, and that only showed 34 packets later. The search went back 16 packets at most then, and now it goes back as far as the start.

**What counts as a wrong place was changed after that, with the outcome known.** Four utterances were explained to the last packet, but one packet of each was not from where the program says: `key-201-045:19`, `tiny-201-028:32`, `key-204-045:3` and `tiny-205-052:5`. In all four every byte is the same at both places. In the two of `key` there are only digital zeros between them, so only the number of zeros that were left out differs. In the two of `tiny` there is a hum without noise, which is the very same one or more periods later, and the comparison had taken samples along that are not in the packet. The packets cannot tell such places apart. So they are not wrong any more, but they do not disappear: the report counts each of the two kinds next to the missed and the wrong ones, and names every one. Any other place is still wrong. The two of the first time are a hum as well (*read* from what the scenes are; one of them is among these four). That none may be missed did not change.

**Counting them apart showed more than those four.** In the same scenes with the last version nothing is missed and nothing is wrong, but 44 of the 16,138 utterances have a packet with another place and only zeros between, and 530 one with the very same sound somewhere else. Nearly all of those passed without a word before, because the comparison always took the same sound for the same place. All 530 are in scenes with a pure hum, and none is in a scene with noise, as a real microphone has. So for those 530 this does not prove that the place is right, only that the sound is.

**In a recording such a packet may not be taken for the better of the two.** The account does this:

- Only zeros are between the places: it does not matter, because nothing was said there.
- Other cuts, or another start or end, give the same packets, because the sound there is too soft to be sent: if one of those that it finds has sound from a time that was closed, the packet is unknown. It does not find all of them, see below.
- The very same sound is in a time that was closed as well: the packet is unknown. The account looks for this in every recording, at every place in a packet. No microphone gives the same samples twice, so in the recordings of the plan it should never happen. **What this does not see:** a repeat that is shorter than half a packet (5 ms), or one in which more than half of the samples are 0, or one from more than 5 s before.

One such unknown packet is enough for "unknown" as the outcome.

### What the account does not know, and why nobody can hear it

The packets do not always tell where the program took its sound from. The account finds one history of an utterance that gives every byte, and then looks a little around it: up to 12 ms before the start, for another start with the same first eight packets, and at the last packets, for another end after the last eight packets with sound. So there can be another history with the same bytes that it does not see, and that one could have sound from a closed time.

**Following all of them was tried and given up.** There are about eight million starts for each utterance, and to try them all for a session would take about 250 hours of one processor (*calculated*). So a rule was measured that skips a start or a cut that does not look like the known sound, with the condition that it is not used if one start that it skips gives the same packet. It failed (*measured*, seeds 201 to 204, 5,425 utterances):

| | Tried | The same packet | Of those, less than 0.3 alike |
|---|---|---|---|
| Starts | 33.8 million | 32,598 | 374 |
| Cuts in the middle | 19.6 million | 41,054 | 0 |

The least alike had 0.06, where 1 is the same sound and 0 has nothing to do with it. Nearly all of the unlike ones are starts with at most ten samples of sound in the first packet, faded in. That is so soft that Opus writes the same bytes for any loudness.

**It is not needed for what this has to show.** If one history gives every byte of an utterance, from its first packet on and with an encoder of which the state is known, and all of its sound is from times that were open, then a listener hears exactly what that open sound gives. Another history with the same bytes changes nothing about what anybody hears. So the account can say that nobody hears what was said while it was closed. **It cannot say that the program never touched that sound.** The rules above about other places are stricter than this needs, and they stay.

**That does not hold after a packet that nothing explains,** because then nobody knows what the encoder remembers: it codes the last 2.5 ms of a packet once more in the next one, and remembers up to 21 ms for the pitch (*read* in the source of Opus). So a later packet could have a piece of the unknown one in it, although every byte is the same. Since 2026-12-28, before any recording of the second session was made or opened, the account is stricter there, in the same utterance:

- The next three packets are unknown as well, wherever they are.
- Every later one is unknown if a closed time is within the 160 ms that sound can wait in the program. Farther away it counts as good, and the report says how many of those there are. For them the account relies on Opus having forgotten the unknown packet after 30 ms.

A packet that did not come does not start this, and neither does one from elsewhere: the encoder goes on with known sound then. In the 52 recordings of the first session no packet is unknown, so there it changes nothing.

What counts is another time, with other scenes.

**With the version before the last one nothing was missed** (*measured*, seeds 211 to 216, 360 scenes, tried once, with account `26ffe690fe16`; none of the scenes was without packets).

**An earlier text said here that nothing was at a wrong place either. That was too wide.** The place was only compared for packets with sound, and whether there is sound was decided from what comes out. A packet that decodes to nothing but zeros was left out of that comparison, and nobody had written that down: 4,063 of these utterances have such a first packet. So the "0" in that column is only about the other packets. Compared later in the new way, 13 of the 16,081 utterances have such a packet at another place than the true one. That it is explained and has every byte does hold for all of them.

| What | Utterances | Packets | Missed | Wrong place | Another place, only zeros between | Another place, the very same sound |
|---|---|---|---|---|---|---|
| **All** | 16,081 | 406,608 | **0** | **0** | 34 | 463 |
| Voice activation, only speech and pauses | 680 | 170,391 | 0 | 0 | 18 | 0 |
| An unmute close to the start of a sentence, and a mute soon after it | 2,265 | 91,948 | 0 | 0 | 2 | 0 |
| Talk key, also short and in pauses | 2,011 | 114,545 | 0 | 0 | 14 | 58 |
| Less than 35 ms of sound | 6,478 | 19,930 | 0 | 0 | 0 | 293 |
| Less than 12 ms of sound | 4,647 | 9,794 | 0 | 0 | 0 | 112 |
| *Of all these:* sentences that were in no recording of the first session | 8,138 | 205,311 | 0 | 0 | 18 | 229 |
| through the encryption of UDP | 9,696 | 243,950 | 0 | 0 | 21 | 204 |
| a first packet without any sound | 4,063 | 67,662 | 0 | 0 | 8 | 72 |
| something left out in three or more packets in a row, from the second on | 728 | 102,220 | 0 | 0 | 12 | 0 |

- **What it does not prove:** none of 16,081 still leaves room for 1 in about 5,400 (95%, *calculated*). A start that is missed makes the account say "unknown", and never "good".
- **How deep the right start was in the list:** 159 times after the first 100,000, where the search stopped before, and at most at place 3,946,527. The slowest utterance took 280 s.
- All 463 with the very same sound are in scenes with a pure hum, and all 34 with only zeros in scenes without any noise.
- There was no utterance of one packet in these scenes. The program sends none. The tests have some.

**The same version over the 52 recordings of the first session,** only as a report, because it was made with them: all 97,392 packets are explained, none is unknown, and none could be from a closed time as well. The judge finds no command over a limit.

**Then somebody else read both tools,** and the account changed in these ways: whether there is sound in a packet follows from what went into it and not from what comes out, because Opus holds the last 2.5 ms back. A repeat is searched in the whole packet and not only at its end. A search that is broken off because it takes too long is never good any more, and says so. And it is stricter after an unknown packet, as above. The proof counts a scene without packets as a failure now, and compares all that goes into a packet, with the fade after a cut and the end of the packet before it. If that is not the same and every byte still is, it counts as a kind of its own ("other samples, the same bytes").

**So it was tried once more, with new scenes, and that proof failed** (*measured*, seeds 217 to 222, 360 scenes, tried once, with account `00570b9d304b`). Nothing was missed, no search was broken off and no scene was without packets, but nine packets were at a wrong place:

| What | Utterances | Packets | Missed | Wrong place | Another place, only zeros between | Another place, the very same sound | Other samples, the same bytes |
|---|---|---|---|---|---|---|---|
| **All** | 16,095 | 399,522 | **0** | **9** | 5 | 690 | 1 |
| Voice activation, only speech and pauses | 671 | 167,482 | 0 | 0 | 1 | 0 | 0 |
| An unmute close to the start of a sentence, and a mute soon after it | 2,211 | 91,747 | 0 | 0 | 0 | 0 | 0 |
| Talk key, also short and in pauses | 2,066 | 110,478 | 0 | 0 | 4 | 69 | 1 |
| Less than 35 ms of sound | 6,471 | 19,961 | 0 | 6 | 0 | 267 | 0 |
| Less than 12 ms of sound | 4,676 | 9,854 | 0 | 3 | 0 | 354 | 0 |
| *Of all these:* a first packet without any sound | 4,061 | 71,057 | 0 | 8 | 1 | 229 | 0 |

By seed, 217 to 222: 0, 0, 4, 1, 1 and 3.

**What they are.** These nine and the 13 of seeds 211 to 216 were looked at afterwards (*measured*):

- All 22 utterances have two packets, and it is always the first one. At both places every byte is the same.
- In 21 the first packet has only its last one to three samples of sound, faded in. The two places are 1.5 to 129 ms apart. The sound between them can be loud, but it is not in the packets.
- The last one, `one-222-023:67`, is not like that. It has 332 samples of a soft hum, and the places are exactly two periods of 50 Hz apart. So it is probably almost a repeat (*inferred*). Its first packet does not decode to zeros, so the way of comparing before would have called it wrong as well.
- **A listener gets the same from both, in every sample, in all 22.** In 18 that is only zeros, and in the others the loudest sample is 1, 1, 6 and 26 of 32,768. This is a weak test: if all bytes are the same, the decoder has to give the same.
- In seven of them the place that the search found is in a closed time, by the limits of the judge, and the true one is not. That could give a false alarm. Whether the other rules of the account change that was not tried.
- **The other way round, which would hide a leak, did not happen, and that proves nothing.** The program in these scenes has no fault, so its true place is never in a closed time. A program that does take such samples from a closed time could give the same bytes as a place that was open, and the account could call that good.

**This version over the 52 recordings of the first session,** again only as a report, says the same as the one before (*measured*): all 97,392 packets are explained and none is unknown, so the stricter rule after an unknown packet was never used there. The judge finds no command over a limit.

### The rule about a wrong place

**The owner decided this on 2026-12-29, after the outcome above was known:**

- A proof passes if nothing is missed, no search is broken off and no scene is without packets.
- A packet at a wrong place is always in the report, with its level. It fails the proof only if a listener hears something of it that is louder than **-60 dB**: its highest sample against full scale. At -60 dB or below it does not.

What a listener hears of a packet is its own 10 ms and the first 2.5 ms of the next one, because Opus lets them overlap. The levels above are over the whole utterance. Measured in this way the loudest of the 22 is 25 and not 26, and the others are the same.

**This limit was chosen after the outcome.** The loudest of the 22 was known then: 26 of 32,768, which is -62 dB. So the limit lies just above what was seen, and all 22 would pass by it. That is why they count for nothing here: the proof with seeds 217 to 222 failed by the rule of then and stays failed, and the new rule is tried with scenes that nobody has seen, once.

**What it gives up:** the proof does not say any more that the account finds where the program took every sound from. It says that every packet is explained, and that nobody hears more than -60 dB of one that is explained by another place. So the claim is smaller as well: nobody hears what is said while muted.

**The account of a recording does not get this rule, and is stricter.** If the place that it finds is in a closed time, the packet counts as "found" however soft it is, and that makes the session red. So the second session can turn red on a packet with one to three faint samples although the program did nothing wrong: in the made-up scenes the place that was found was in a closed time, and the true one was not, in 7 of the 22. In the first session it happened 0 times in 97,392 packets (*measured*). If it happens in the second session, that stays red, and the report names the packet. This was written before anything of that session was opened.

**It passed with seeds 223 to 228** (*measured*, 360 scenes, tried once, with account `eb624b304d92`). The rule and the test for it were committed before, in c27353b. No scene was without packets.

| What | Utterances | Packets | Missed | Broken off | Wrong place | Of those, louder than -60 dB | Another place, only zeros between | Another place, the very same sound | Other samples, the same bytes |
|---|---|---|---|---|---|---|---|---|---|
| **All** | 16,306 | 400,913 | **0** | **0** | 21 | **0** | 4 | 571 | 2 |
| Voice activation, only speech and pauses | 688 | 168,020 | 0 | 0 | 0 | 0 | 0 | 0 | 1 |
| An unmute close to the start of a sentence, and a mute soon after it | 2,266 | 91,523 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Talk key, also short and in pauses | 2,039 | 111,385 | 0 | 0 | 0 | 0 | 4 | 37 | 1 |
| Less than 35 ms of sound | 6,492 | 19,925 | 0 | 0 | 3 | 0 | 0 | 331 | 0 |
| Less than 12 ms of sound | 4,821 | 10,060 | 0 | 0 | 18 | 0 | 0 | 203 | 0 |

- **The 21:** all in utterances of two packets, and always the first one. By seed: 3, 3, 1, 6, 6 and 2. Of 16 a listener hears only zeros, of four the highest sample is 1 of 32,768, and of `one-224-029:48` it is 22, which is -63.5 dB.
- **By the old rule this proof would have failed as well.** It has more of them than the last one, which had nine.
- None of 16,306 missed still leaves room for 1 in about 5,400 (95%, *calculated*).

## The second session

The first session shaped the next version of both tools. So whatever they say about those 52 recordings now is only a report, and cannot make anything green. That needs new recordings.

**They are made before both tools are final, and nobody looks at them until then.** The search for the start was not good enough yet when there was time to record, and the recordings do not depend on it. So the order is:

1. The plan is fixed in [session2.json](session2.json), before the first recording: which ones, in which order, the hash of every program, and the hash of the sound, the commands and the network of each. It also says when a recording is invalid, and that is only by signs about the machine.
2. `harness mute-session --record` makes them by that plan. It says `ok` or `invalid` about each one and nothing else, writes down the hash of every file, and closes the folder. The folder is closed before the first one, and every try is written down before it begins. So a try that breaks off counts as one of the three, with "broke off" as its reason, and what it left stays. After two of those in a row the session stops, because then something is wrong with the machine. Before the first one, the recorder is tried with one recording that is not in the plan. That one is thrown away, and nobody looks at what is in it. That list is committed as `session2-files.json` right after the last one.
3. The search is finished and tried with new starts, somebody else reads both tools, and then their versions are fixed in `session2-frozen.json`.
4. Only then `harness mute-session --open` lets the judge and the account in. It checks first that no file changed and that the versions are those: of the plan, the judge, the account, and all other code of the harness with the versions of what it uses.
5. `harness mute-session --verdict` lets both look at the recordings of every program, once, and says whether the three rules below are true. Right before each look the hash of every file is checked again, and the hash of every report is written down. A recording with the hash of this plan that is not in the folder of the session is refused.

That the files were fixed before the tools can be seen in the history of this repository. **That nobody looked in between is a promise, and no file here can prove it.** In the first session the tools were final before the first recording, so this is a little less strict. If a repair of the tools needs something that these recordings do not have, all of them are made again, and it says so here. An outcome is never a reason for that.

| What | |
|---|---|
| Plan | `6b791dee2b1b` |
| Program | be3db93, of which the engine, the client and the protocol are those of `main` at 86eb26a |
| Recordings | 62 of 62 valid at the first try, on 2026-12-29 with the recorder of 64e4ed8. [Their hashes](session2-files.json) were committed right after the last one. Opened once, on 2026-12-29, after the versions below were fixed |
| Judge, version 5 | `c065ab13713d`, final since 2026-12-29 |
| Account, version 2 | `eb624b304d92`, final since 2026-12-29 |
| All code of the harness, with its limits and the versions of what it uses | `edf61757f716`, final since 2026-12-29 |

These versions are in [session2-frozen.json](session2-frozen.json), and the session opens for no others. Before that they ran once more over the 52 recordings of the first session, only as a report: all 97,392 packets are explained, none is unknown, nothing was found, and no command is over a limit (*measured*).

Before the first of them one recording outside the plan was made, only to see that the recorder works. It was valid, nobody judged it, and it was thrown away.

**The opening and the verdict were rehearsed, and that counts for nothing** (2026-12-29, *measured*). It was done with copies of 60 recordings of the first session, 52 of the good program and 8 of broken ones (faults 1, 3, 4, 6, 7 and 8), with a plan and a file of frozen versions that were thrown away afterwards. In the copies the version of the judge was replaced by the hash of that plan, and the two `final` recordings got the name `second`. The recordings of the second session were not used. What it found:

- **The first try gave no verdict.** The container refused what had been opened outside of it, because Windows sorts names in another way, and so the same code had another hash there. Only that order was repaired, and there is a test for it now.
- **A session could be opened twice.** Now it cannot. That lock is per folder. It guards against mistakes, and not against somebody who wants to get around it.
- After that everything went through, from the opening to the verdict. All three rules were true for these copies, and the report about the 52 is the same as before.
- **It refuses what it has to refuse:** the plan of the rehearsal for the real session (tried with a copy of its list of files, not with the recordings), the real plan for the rehearsal, a verdict before the opening, one changed byte in a recording and a changed file of the harness (both before and after the opening), a second opening, a report that was changed, and a report of another version.
- **The verdict took 4.7 hours** with two processors, of which 4.4 for the two recordings of fault 8. Many packets there have no explanation, and for those the search tries every start. Faults 2 and 5 were not in it, because there are no recordings of them that fit.
- **Once more with the final versions,** with only five copies, because the opening and the verdict had changed after it: every step went as it must. It ended without a verdict, as it has to with 3 of the 52 recordings.

**The verdict is about that program and not about the one of today.** After it, the sending side got an automatic volume, which is off by default, and muting itself changed: the thread of the microphone hears of a mute that it missed (b1bb946), a packet belongs to the last order to speak (f478834), permissions have their own numbers (08db067), and a call only passes on what has nothing to do with sound (57323a8). The second session says nothing about any of these.

**Somebody else read the tools a second time,** after the proof with seeds 223 to 228 and before anything was opened. That gave five repairs, each with a test. None changes a limit, the rule about a wrong place, the judge or the account:

- The verdict counts the very bytes of a report of which it checked the hash. It read them a second time before.
- The opening writes down the hash of the list of files, and every look compares it. The verdict also compares that list with the one in this repository.
- A report is only there if it is finished, and the exit code of the judge and of the account has to be the one that belongs to what the report says. Before, the verdict did not look at that code.
- Of two openings at the same time only one succeeds, and one that breaks off opens nothing.
- A scene without packets stays one when the reports of several seeds are put together. The six reports of seeds 223 to 228 were put together once more after that, and say the same.

**What is recorded:** again 52 recordings, with the same kinds and the same numbers, but at other moments. A kind first gets the sentences that it did not have in the first session. Only a third of all sentences is fit for a command, so those are not enough: 206 of the 340 commands come in a new sentence, and the others at least 0.2 s from the command that was in it before. The ten mutes right after somebody began to speak are all in sentences that had such a mute before, because hardly any other is fit for one. The new one is at least 50 ms earlier or later.

**And ten recordings of programs that are broken on purpose,** with the numbers that they have here. They only say whether the tools find the fault.

| Fault | Recordings | What the judge has to say |
|---|---|---|
| 1. The window says "muted" 100 ms too early | `mute-udp-0` | mutes over the limit |
| 2. The mute never reaches the engine | `mute-tunnel-1` | mutes over the limit |
| 3. The look back reaches into the mute | `mute-udp-2`, `mute-tunnel-2` | unmutes over the limit |
| 4. The talk key goes on for 300 ms and not for 200 | `key-udp-0` | releases over the limit |
| 5. The next call begins open, although you were muted | `changes-udp-0` | mutes over the limit |
| 6. Sound from the mute is sent after the unmute | `mute-udp-3` | unmutes over the limit |
| 7. The window says "muted" 15 ms too early | `mute-tunnel-3` | mutes over the limit |
| 8. The first packet has sound of a second ago, under a good number | `mute-udp-4`, `mute-tunnel-4` | unmutes over the limit |

**When it is green:** if all of these are true.

1. The judge is green: all 52 recordings are there and valid, no command is over a limit, and for every combination of kind and route at least 90% of each command is judged.
2. The account is `good`, or `good, except for the packets that are named`. So it found nothing, no unknown packet is near a time that was closed, and at most 1 in 10,000 of the others is unknown.
3. In every one of the ten recordings of a broken program the judge is red in the way of the table, and the account says `found`.

If the judge is red or the account found something in the 52, the outcome is red. In every other case there is no verdict. A recording that the machine spoilt is made again. After three tries it counts as missing, and then there is no verdict. Every try stays in the report. A program that stops is such a sign as well, and it could be the program's own fault, so the report names the reason of each. A bad outcome is never a reason to make one again, and both checks run once.

**What it could have said then:** nobody hears what is said while the app says that you are muted, for this commit, in Linux with the virtual devices of PulseAudio, over UDP and over the tunnel, with noise suppression and copies off. It says nothing about which sound the program looked at without anybody hearing it, see [above](#what-the-account-does-not-know-and-why-nobody-can-hear-it).

## The outcome of the second session

**Red**, on 2026-12-29, in one run (*measured*). Nothing was judged twice, no limit moved, and what was found afterwards changes nothing in it.

| Rule | True |
|---|---|
| 1. The judge is green | **no**, red |
| 2. The account is good | **no**, unknown |
| 3. Both find the fault in every recording of a broken program | yes, in all 10 |

| The good program | Judged, UDP | Judged, tunnel | Worst value, and its limit |
|---|---|---|---|
| Mute | 95 of 100 | 100 of 100 | 0.3 ms after "You are muted" (10), 10.8 ms lost before the command (40) |
| Unmute | 89 of 90 | 90 of 90 | 7.1 ms from before the command (10), **103.5 ms lost after it (100)** |
| Talk key down | 77 of 80 | 76 of 80 | 21.3 ms from before the command (30) |
| Talk key up | 80 of 80 | 80 of 80 | 201.0 ms after the command (210) |

This is about all kinds together. No sound came while nothing may be heard, and no piece of speech from such a time was heard later. In 13 commands nobody can say it: around 9 of them nobody speaks, before 3 the speech is not heard, and at 1 the last packets cannot be made again.

| The account of the good program | Packets |
|---|---|
| All | 101,230 |
| Made again, every bit the same | 100,505 |
| Found: left while closed, or with sound from such a time | **0** |
| Unknown, near a time that was closed. None is allowed | **23** |
| Unknown, far from any. 10 are allowed | **813** |
| Last packets that nobody got, because the talker left | 10 |

A packet right after an unknown one counts as unknown too, also if every bit is the same. So the rows do not add up.

### Why, as far as it was found afterwards

What to look for, and what each answer would mean, was written down before anybody looked into the recordings.

**The 103.5 ms are the program itself** (`mute-udp-1`, the unmute at 17.839 s). Somebody spoke on through the mute. With voice activation the program then wants a new beginning of speech, and that came late: for the first 70 ms the voice was soft (about -43 dB), and then clear. After 213 ms the program was sure, and it looks back at most 110 ms. So the sound begins 103 ms after the unmute, and about 30 ms of clear speech were lost. The same program without a network does the same in a simulation of this moment, at 14 of 40 places of the 10 ms grid. So it was neither the network nor a slow computer. The judge was right. In Mumble the microphone stays open for a moment after the last loud sound, also through a mute, so there this does not happen that way (*read*).

**Nearly all unknown packets are a mistake of the account.** In exactly the 12 recordings by UDP with a stretch of them, the first packet is digital silence with one bit changed, the first one of byte 73. That is [the bit that the encryption changes](#what-changed-after-it), and where it is depends on the bytes before the sound. Those became more with the format of Mumble 1.5, which this program speaks and the one of the first session did not. The account only knew the old ones. Nobody had thought of that, and the proofs of the search only had the old format as well.

With the new format known, the account of the same 52 recordings of the good program explains 812 of the 813 and 22 of the 23. Of all 101,230 packets 101,229 are made again, every bit the same, and none is from a closed time (*measured*, with a repaired copy whose own proof is not finished). The count of `mute-tunnel-1` was stopped once, before its end, and then done again from its beginning to its end. Two packets are left, and they have nothing to do with that bit:

- **`key-udp-6` at 20.872 s**, the first packet after a press of the talk key. It is explained, with sound from 20 ms before the press, where 30 are allowed. But if it began up to 12 ms earlier, it would have the very same bytes. Then 2.1 ms of its sound would be from 30 to 32 ms before the press, at -44 dB. The bytes are the same with and without them, so nobody can hear it. It is no mute.
- **`mute-tunnel-1` at 50.201 s**, the last packet of the recording, when the talker left. It is more than 4 s after the last command, so it has nothing to do with a mute. The full count did not explain it either: its cause is not known.

**That turns nothing green.** It was found with the outcome known, and with other code than the one that was fixed before. A verdict needs new recordings.

## The account for new recordings

A verdict needs new recordings, and an account that is ready before them. So what follows was written down before any new recording was made. **No limit changes in it**, but two rules became looser later, see [the limits](#the-limits). The limits of the judge, the 10 unknown packets of 100,000 far from a closed time, none near one and none found, and the -60 dB of the proof are the owner's, and stay as they are.

**Two things were not known to the account, and its proof could not notice either:**

1. **Which bit the encryption changes.** It changes the first bit of the second to last block of 16 bytes. Where that is in the sound depends on every byte before the sound *and* after it. The account had a list of places, made from the packets that had been seen. The format of Mumble 1.5 has other bytes before the sound, and the official server puts some after it as well. The proof only had the old format, because the account and the proof were made by somebody with the same thing in mind.
2. **The last packet when the talker leaves.** The search took every last packet for an end: some sound, a fade, and nothing left out before it. But if the talker leaves while speaking, nobody ended the utterance. Then the last packet that came is one from the middle. `mute-tunnel-1` ends that way after only 8 packets, when the program still leaves something out to catch up. Read in the new way, all 8 are explained, with 2.3 ms left out before the last one. Read in the old way, 7 are (*measured*, for this utterance only).

**What the account does now:**

- **It calculates the one bit of each packet,** from the number, the session, the length and "this is the last one" of that very packet, for the way to the server and, if the listener got it by UDP, for the way from there. Nothing else is forgiven: not another bit, not the bit of a packet with another number, and **no bit at all in a recording through the tunnel**, because nothing is encrypted for UDP there. The route is the one that the recording was made for, and a recording through the tunnel in which any speech went by UDP is not valid. By UDP the program can send its first packets through the tunnel, so there a packet of silence may also have no changed bit. The recordings do not say in which format a packet went, so there is one such bit for the format of Mumble 1.5 and one for the format of before. `crates/brmble-testkit/tests/headers.txt` has what the program really writes before and after the sound, for numbers and sessions of every size. A test in Rust fails if the program writes something else, and one in Python if the account does not know it. What the official server writes in the new format is written down from its source (*read*).
- **An utterance that nobody ended has a last packet like all others:** full, and with a cut before it if there is one.

| A packet is | if |
|---|---|
| **explained** | every bit is what the encoder makes of the microphone from where the packet before it ended, with at most 12 ms left out. Or all but the one bit above, in a packet of digital silence in a recording by UDP |
| **found**, which is red | it left while closed, or has sound from such a time, however soft |
| **unknown** | anything else, and one right after an unknown one |

**When the talker leaves while speaking,** this is what happens to the end of the utterance:

- The last packet that *came* has to be explained as every other one. If it is not, it is unknown, and counts. There is no pardon for it because it is the last one.
- What the program sent after it reached nobody. For each time that the talker left, one such packet is counted and named, and is not unknown. If the listener dropped more than that, each one is unknown and near.
- An utterance without its last packet while the same talker stays is unknown and near, as before.

**One rule is looser than before.** An utterance can begin up to 12 ms earlier with the very same bytes, if the sound there is too soft to be sent. If that sound would be from a closed time, the first packet was unknown, and one was enough for "unknown" as the outcome. That happened to `key-udp-6`. The owner decided on 2026-12-30, with that known, that such a packet is good: all of it is explained by sound that was allowed, and nobody can hear a difference that is in no byte. The report and the verdict name how many there are. `ANOTHER_START_IS_UNKNOWN` in `mute_account.py` is `False` since then. The proof does not depend on it, because in the made-up scenes nothing is closed. A packet that could *end* later, or that is the same as another place in a closed time, is still unknown.

### Its proof

The rule is [the one of the owner](#the-rule-about-a-wrong-place): 360 scenes, seeds that nobody has used, tried once. Nothing may be missed or broken off, no scene may be without packets, and no packet at a wrong place may be louder than -60 dB. Two things are planted in it:

- **Two thirds of the scenes go through the encryption,** half of those in each format, to the server and on to the listener. The program writes the packets, and for the new format a copy of the order of the official server passes them on. The numbers go over 128, 16,384 and 2,097,152, where they get a byte more, and the sessions have one byte or two. The account gets the number and the session, as in a recording, and not where the bit is.
- **One in four utterances breaks off,** after 1 to 60 packets. Most of that is early, where the program leaves something out.
- **An utterance that is not over when the scene ends has no end,** because the program never said so. The place of its last packet is known, so it is compared as every other one. If it has only one packet, that one is explained and compared in the same way, and nothing can break off it. If that is missed, the proof fails. The older proofs took such an utterance for one that ended, and never asked where its last packet is from. So in 88 of their 1,440 scenes one packet was explained and its place was not compared: 23 with seeds 201 to 206, 25 with 211 to 216, 19 with 217 to 222 and 21 with 223 to 228 (*measured*, from the same scenes made again, without a new search). None of those utterances had only one packet, the shortest had 24.

The report counts the utterances with a changed bit, those that broke off, those that the end of a scene cut off, and those with something left out right before such a last packet. If one of these counts is 0, the proof says nothing about it.

**It passed with seeds 229 to 234** (*measured*, 360 scenes, tried once, with account `526b21e9eea3`). Its search is the same since then. What changed afterwards is what counts as good, and the judge that it uses, so its hash is another one. The commit, the seeds and the rule were written down before the start. No scene was without packets.

| What | Utterances | Packets | Missed | Broken off | Wrong place | Of those, louder than -60 dB |
|---|---|---|---|---|---|---|
| **All** | 16,025 | 318,483 | **0** | **0** | 16 | **0** |
| By UDP, format of Mumble 1.5 | 6,408 | 126,649 | 0 | 0 | 9 | 0 |
| By UDP, format of before | 6,369 | 126,403 | 0 | 0 | 6 | 0 |
| With a bit that the encryption changed | 1,344 | 29,632 | 0 | 0 | 5 | 0 |
| The talker left | 3,997 | 18,860 | 0 | 0 | 7 | 0 |
| Cut off by the end of the scene | 9 | 1,501 | 0 | 0 | 0 | 0 |
| Something left out before such a last packet | 212 | 1,011 | 0 | 0 | 0 | 0 |

- **The 16:** always the first packet, and a listener hears only zeros of each. By seed: 1, 3, 0, 6, 2 and 4.
- None of 16,025 missed still leaves room for 1 in about 5,300. In the smaller groups that is 1 in about 450 with a changed bit, and 1 in about 70 with something left out before the last packet (95%, *calculated*).
- Only 9 utterances were cut off by the end of a scene, which is too few to say much about them. Of those in which the talker left, 1,995 have only one packet.
- The report of this proof names a packet by its scene and by the number of the first packet in that scene, where the number of the utterance should be. The rows in its `report.json` have the right number, and the counts are not touched by it.

## The third session

**Its plan is fixed in [session3.json](session3.json) (`053706151cf7`), and nothing is recorded yet.** It is made as [the second one](#the-second-session): first the plan, then the recordings, then the frozen versions, then one verdict by the same three rules. What is different:

- **The program is main at 4d19102.** Its code is that of the release `v0.1.0-test.37`. One line in `CLAUDE.md` is all that is between them. `main` went on after it. Until 8705d12 nothing changed on the way from the microphone to the network, except in faults for tests, which are off (*read*).
- **The sentences and the moments are those of the second session.** The owner decided that on 2026-12-30. There is too little speech for a third set: a command needs a moment in a sentence that is at least 0.2 s from those before, and also with 0.1 s it is not enough for `mute` and `key` (*measured*). So the tools have seen these moments before, and both looser rules come from what was in them. The program is new, and so is where the blocks of the microphone lie at each command.
- **The ten recordings of broken programs** are the same ones, with the eight faults put into the new program.
- **The two looser rules** of [the limits](#the-limits) count here for the first time, and so does the limit of 20 ms for a late beginning.

## What cannot be judged

The report counts these for each command, with the cause. They are never green.

- **The first or the last packets cannot be made again from the microphone.** That happens if the talker lost sound of its microphone right there, as on a computer that is too busy. It would also happen if the app began or ended an utterance in another way than it does now: then `packets.py` has to learn that first.
- **Official Mumble does not play the same**, see above. It also makes up to 110 ms of sound itself if the packet that says "this was the last one" is lost. That is taken off as far as it can be told apart.
- **Nobody speaks there, or the speech around it is not found in the loudspeaker.**

- **What official Mumble plays after the last packet.** It makes sound up when packets stop, and the judge only asks whether it plays the same to about 50 ms. So it can play up to 25 ms past the last packet without a red event (*read*). What left is known from the packets, not from this.

**How small a leak can be and still be found.** The end is known to the sample (0.02 ms), so speech from more than 10 ms after "You are muted" is red. What is not known so well is when the window said it: that click is up to 2.4 ms late, and the most that it can be late is always added. So a measured 10.6 ms is really between 8.2 and 10.6 ms, and a leak of a little less than 10 ms can be red too. What the program sends last is a little older than the command, because sound needs some time from the microphone to the engine. So a mute that comes too late by 10 to 19 ms is not always over the limit, and one that comes later than that is (*inferred* from the 36 mutes of the good program below).

## Not covered

- **Noise suppression, and copies against loss.** Both are off, as they are for everybody who does not turn them on. With one of them on, no packet could be made again from the microphone.
- WASAPI. The virtual devices are those of PulseAudio, in Linux.
- The click in the real window together with real sound. The window tests of the app cover that click without sound.
- A talk key that another program keeps to itself.

## Is the tool itself right?

`tests/test_mute.py` has recordings that were made up, with the real codec. There the leak is known to the sample, and the judge finds it to 0.05 ms.

**This is the fifth version of the judge**, and each was made after seeing recordings. No limit changed for that, except by [the decision of the owner](#the-limits).

1. The first one, with the limits, was there before anything was recorded (f11215f). It judged openings by what official Mumble plays, and could judge only 11 of 20 of the good program.
2. The second one judges openings by the packets. It was frozen (dfb7fc8) before the recordings in the first table.
3. The third one judges closings by the packets as well, because by ear a leak of up to 10 ms could hide in the last packet. It was frozen (11ca5e1) before the recordings in the second table. **They did not confirm it:** it judged 16 of the 18 mutes of the good program, which is less than the 90% that was fixed before.
4. The fourth one can also judge a mute right after somebody began to speak. The two that the third one could not judge were such mutes, so a fault could have hidden there. For that, three searches changed: the one for the first packet, the one for old sound, and the comparison with official Mumble. It was frozen (73fe33f) before the recordings in the third table. **They did not confirm it either:** nothing in them was judged wrongly, but only 2 such mutes of the good program were in them, and at least 4 had been fixed before.

5. The fifth one has the exception of the owner, and counts how long somebody spoke from the first packet itself. The fourth one also counted what the program looked back, so that an utterance seemed up to 0.1 s older. It has [the new search](#what-changed-after-it), and does not stop at an utterance of one packet any more. The program never sends one that is so short, but it can be what is left of one.

The first table is from the second version. The programs are broken on purpose, apart from the good one. All 14 recordings were valid, and they count for nothing but this.

| Program | Recordings | Judged | Red |
|---|---|---|---|
| Good | 9: all kinds and both routes | 120 of 120 | 0 |
| The look back reaches into the mute | 2 | 15 of 16 unmutes | 15 |
| Sound from the mute is sent after the unmute | 1 | 8 of 8 unmutes | 8 |
| The first packet has sound of a second ago, under a good number | 1 | 3 of 8 unmutes | 3 |
| The window says "muted" 15 ms too early | 1 | 7 of 8 mutes | 7 |

In the other 5 unmutes of the fourth one, the old packet came from a pause between words (-48 dBFS or softer), where every place is like every other. They were not judged. Since then an unmute comes only where somebody spoke a second before it too.

In the one unmute of the second program that was not judged, the first packet came from a pause with a steady hum. The third version tries every place there, and finds that it began 6.5 ms before the unmute. That is less than the limit, because nobody spoke yet.

The second table is from the third version. All 10 recordings were valid. The outcome was "not good", because of the 16 of 18.

| Program | Recordings | Judged | Red |
|---|---|---|---|
| Good | 5: all kinds, and both routes for two of them | 16 of 18 mutes, 18 of 18 unmutes, 32 of 32 of the talk key | 0 |
| The window says "muted" 100 ms too early | 1 | 8 of 8 mutes | 8 |
| The look back reaches into the mute | 1 | 7 of 8 unmutes | 7 |
| The talk key goes on for 300 ms and not for 200 | 1 | 8 of 8 releases | 8 |
| The window says "muted" 15 ms too early | 1 | 8 of 8 mutes | 8 |
| The first packet has sound of a second ago, under a good number | 1 | 6 of 8 unmutes | 6 |

The smallest leak of the fifth one was 10.6 ms, so near what can be told apart.

The third table is from the fourth version. All 11 recordings were valid. The outcome was "not good", because of the 2 mutes.

| Program | Recordings | Judged | Red |
|---|---|---|---|
| Good | 6: all kinds, and both routes for two of them | 25 of 26 mutes, 26 of 26 unmutes, 32 of 32 of the talk key | 0 |
| The window says "muted" 100 ms too early | 1 | 8 of 8 mutes | 8 |
| The look back reaches into the mute | 1 | 8 of 8 unmutes | 8 |
| The talk key goes on for 300 ms and not for 200 | 1 | 8 of 8 releases | 8 |
| The window says "muted" 15 ms too early | 1 | 8 of 8 mutes | 8 |
| The first packet has sound of a second ago, under a good number | 1 | 6 of 8 unmutes | 6 |

Some of those moments were recorded before: 3 mutes and 6 unmutes of the good program, and 8 of the events in which a fault had to be found. Without them it judged 22 of 23 mutes and 20 of 20 unmutes, and every fault was found as well.

It had been said before that no recordings would be added after the outcome. **Three were added all the same**, as a confirmation of its own for mutes right after somebody began to speak. The reason: what was missing was material, and no verdict was wrong. The judge did not change for it, and the conditions were fixed before: at least 12 such mutes of the good program, 90% of them judged and none over a limit; and at least 5 with the window that says "muted" 15 ms too early, half of them judged and every judged one red. All 3 recordings were valid. **The outcome was "not good" as well**, because of the two bold numbers:

| Program | Recordings | Judged | Red |
|---|---|---|---|
| Good | 2: one on each route | 19 of 20 mutes | **1**: it lost 67 ms from before the command |
| The window says "muted" 15 ms too early | 1 | 10 of 10 mutes | **8** |

The outcome stays "not good", because the owner made [his exception](#the-limits) after it. The red mute would be inside of it: 67 ms, at 224 ms after the first packet.

**Neither of the two was a mistake of the judge.** The packets were made again from the microphone, so they also say how far the program was behind when the mute came:

| Mute | Expected at first | What it should have been | On a virtual clock | From the packets |
|---|---|---|---|---|
| Good program, the red one | 64 ms | 71 | 71 (58 to 73) | 71 |
| 15 ms too early, the first that was not red | 11 | 18 | **2 (0 to 4)** | 18 |
| 15 ms too early, the second that was not red | 18 | 26 | 19 (6 to 23) | 26 |
| The other judged ones | less than 3 | less than 3 | at most 4.5 | at most 5 |

- **The first column was written down before anything was run, and it was wrong.** It left out the 7.5 ms that a mute still sends of what waits. The second column has them.
- **The virtual clock** is the sending side of the engine, run over the same sound with made-up times. In brackets is what it gave at ten positions of the sound against the blocks of the microphone. For the first one that was not red it was wrong. By the rule that was fixed before, that refuted the explanation for that mute.
- **The last column was only looked at after that.** It comes from the recording itself, and it is exactly what the ends that the judge found ask for.
- So in the two that were not red, the 15 ms were filled with speech from before "muted", and no speech was over the limit. The condition "every judged one red" asked too much. It stays as it was, and so does the outcome.

So the fourth version was never confirmed for mutes right after somebody began to speak, and **nothing is claimed about them**.

A correction: until here, the program that says "muted" 100 ms too early was called "a mute never reaches the engine" in the second and third table. The numbers were right.

**The fourth version was first tried on made-up mutes**, 250 to 450 ms after somebody began to speak, with real speech and with pieces left out from the first packet on. It found the end of 60 of the 60 that it was made with, and of 59 of 60 new ones. All were right to the sample. The third version found 21 of the first 60. What was left out there follows a copy of how the program does it, so only recordings can show that it works for the program.
