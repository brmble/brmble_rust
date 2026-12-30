# Echo cancellation: the rule that decides whether we go on

**Written before the first number.** The first version was there before any script. The README of this crate has the hash of this file, so a later change shows.

**Made more precise twice, also before the first number:** how exact the check of the parts can be with 16-bit samples, the seeds of the noise, where the loudspeaker stands, the level of the game sound, the last tenth of a second, and windows in which nobody talks. No row, no margin and no room seed changed.

**Changed once after the first numbers of Mumble, and before any number of ours.** The owner agreed on 2026-12-29 to two changes. All margins stayed.

| | Until then | Now | Why |
|---|---|---|---|
| Rows 3, 4 and 5 | over all frequencies | above 150 Hz | Mumble's filter has a high-pass. The filter alone made a voice 2.4 dB weaker, but 0.15 dB above 150 Hz. A canceller without a high-pass would get that for nothing |
| ViSQOL in row 8 | with the noise of the microphone | without it | Held against a clean voice, that noise alone costs more than a point. A canceller that takes noise away scored higher than none, and the speakers were 0.3 apart for a margin of 0.10 |

By then rows 1 to 9 of all three versions of Mumble had been measured on the rooms for choosing, with every planted fault. Nothing of a canceller of ours had been measured or built, and nobody had opened the rooms for the verdict.

On the same day some places were said more exactly, after somebody else had read the script: what happens when a number is missing, what the check of the parts holds against each other, what the last 0.1 s still counts for, where the fault of row 8 is planted, and what comes later. That changed no row and no margin.

**Changed a second time on 2026-12-29: pieces that are louder than a microphone can record are turned down.** The owner agreed to that. Until then one echo went up to 1.18 times full scale. Mumble's chain cuts that off where it comes in and another canceller may do it where it goes out, so they did not get the same sound. How it is done is under *The material*. It was written before Mumble was measured again with it, and before the canceller that is now held against Mumble had made any sound. The numbers of an earlier one, AEC3, were known by then: it is no candidate any more. No row, no margin and no room changed.

**Changed a third time on 2026-12-29: the planted fault of row 1.** The owner agreed to that. No row, no limit, no margin and no room changed.

- **Until then** it was "learns four times slower". **Now** it is "the filter learns nothing in those 2 s".
- **Why:** ours passes row 1 with the old fault too. At 20 ms it leaves -8.51 dB with a bad end of -7.27, where -6 is asked, and without the fault -9.45 with a bad end of -7.92. The suppressor makes up for what the filter does not learn. A fault that passes does not show that the row can fail.
- **This was seen on the rooms for choosing**, after ours had passed every row there. The rooms for the verdict were closed. The new fault had not been run when this was written.
- **What it means for row 1:** the row shows whether enough echo is gone, and not how well the filter learns. The old fault is still measured and its number is shown, but it decides nothing.

*Learns nothing* is this: from the start of the piece until 3 s, no block changes the filter, so it stays as empty as it began. Row 1 looks at 1 to 3 s, and before 1 s the far end is silent. The block of 10 ms that begins at 3 s is the first that counts, and from there on the filter learns as always. The search for the delay, the suppressor and all settings are as always the whole time. But the suppressor waits until the filter confirms the echo, so an empty filter keeps it waiting too [read].

The owner agreed to the table on 2026-12-28. **A number in it changes only by the owner.** The rest of this file says how each number is made.

## The question

A user with loudspeakers sends everybody their own voice back. Official Mumble has echo cancellation for that, on by default. Is our canceller (`crates/brmble-echo`: the filter of Speex, our own search for the delay and a light suppressor; before 2026-12-29 this asked it of AEC3 of WebRTC) at least as good as Mumble's, and does it leave a voice alone when there is no echo? If not, it does not go into the engine.

This is a stop rule and no pass for milestone 6. For that the rows of section 7.5 in `docs/research/03` count, with the real clients.

## The table

| # | What is measured | It fails if | Where the margin comes from | The planted fault that has to fail it |
|---|---|---|---|---|
| 1 | Echo left in the first 2 s, only the far end talks | more than 3 dB louder than with Mumble | Mumble; 3 dB is **our judgement** of an audible step | the filter learns nothing in those 2 s |
| 2 | Echo left after 5 s | more than 1 dB louder than with Mumble | Mumble; 1 dB as "noise in pauses" in section 7.5 | the filter is fixed, and then the reference comes 10 ms late |
| 3 | Both talk, near voice 10 dB louder than the echo: how much weaker the near voice gets above 150 Hz | more than 1 dB worse than with Mumble, or more than 3 dB | Mumble; 3 dB is **our judgement** | suppressor twice as strong, in dB |
| 4 | The same, equally loud | more than 1 dB worse than with Mumble | Mumble | the same |
| 5 | The same, near voice 10 dB softer | more than 1 dB worse than with Mumble | Mumble | the same |
| 6 | Echo left while both talk, the worst of the three | more than 3 dB louder than with Mumble | Mumble; 3 dB is **our judgement**, as in 1 | goes on learning at full speed from the near voice |
| 7 | The delay jumps by 60 ms, both ways: time until the echo is within 3 dB of before | more than 0.5 s longer than with Mumble | Mumble; half a second, about a word, is **our judgement** | does not find the new delay |
| 8 | Headset without echo, loud game sound in the reference: what happens to the near voice | ViSQOL, with a microphone without noise, more than 0.10 lower than without a canceller; level off by more than 0.5 dB, or 8-16 or 16-20 kHz off by more than 1 dB | 0.10 from section 7.5, 0.5 dB from the limits in `docs/research/03`; 1 dB for treble is **our judgement** | some of the reference gets into the voice; and another: nothing above 16 kHz is left |
| 9 | Headset, nobody talks, the same game sound: what of it leaves | louder than 10 dB below the noise of the microphone | hearing: it adds at most 0.4 dB to that noise [computed] | a wrong filter that stays |
| 10 | A soft near voice behind the canceller, with automatic volume | echo against voice more than 1 dB worse than with volume off, or gain more than 1 dB up after 30 s of echo alone | 1 dB as in 2 | the volume takes the echo for a voice |

Row 10 needs the engine, so it is judged in the step after this one. How its number is made is written down here before that, and before its first number.

## What comes of it

- **Rows 1 to 9 all pass on the rooms for the verdict:** the canceller goes into the engine, off by default.
- **One of them fails:** we stop and report. There is no second try on the same rooms, and no setting is changed to pass them.
- **A row gives no answer**: it is reported as open and somebody decides before anything is built on it. Open is not passed. That is so if Mumble is no bar in row 7, and in every row if one number is missing, of ours or of Mumble, for one speaker, room, delay or level; if one is there twice; or if one is not finite.
- Rows that Mumble wins are shown, also if they are within the margin.

Settings are only chosen on the rooms for choosing. The rooms for the verdict are opened once, with everything fixed, after somebody else has read the script.

## What counts as Mumble

Its whole chain on Windows, from Mumble v1.5.939 and the commit of speexdsp that it builds, `738e17905e1ca2a1fa932ddd9c2a85d089f4e845`:

1. **The queue** (`Resynchronizer` in `AudioInput.cpp`), ported with all its states. In each 10 ms the loudspeaker comes before the microphone, as in its loop for WASAPI.
2. **The filter** (`mdf.c`, unchanged): blocks of 480 samples, tail of 12 blocks, one channel, 16-bit samples.
3. **The preprocessor** (`preprocess.c`, unchanged), which knows the filter and suppresses what echo is left: -40 dB, and -15 dB while somebody speaks. Mumble leaves both at these defaults.

**Three versions, and the first decides:**

| | Noise suppression | Residual echo suppression |
|---|---|---|
| **decides** | 0 dB, so it takes nothing out of the noise | on |
| *defaults*, shown | -30 dB less the gain, as Mumble sets it | on |
| *filter only*, shown | off in Mumble's settings | off as well |

In Speex the switch for noise suppression also turns off what it does to echo: `preprocess.c` then sets every gain to 1 [read]. So "off" in Mumble's settings would be an easier bar than what was agreed, which is the chain *with* residual suppression. At 0 dB that works and the noise stays. If we lose only against the defaults, the report says so.

The automatic gain is left out of all numbers, because it makes echo and voice louder alike.

**What this leaves out:** two devices with their own clocks, blocks that come early or late, and other sample rates. Mumble's queue only suffers from those, so this is Mumble at its best.

## The material

**Speech.** The ten calibration speakers of the harness, 48 kHz. Speaker *n* is far away, speaker *n* + 5 (modulo 10) is near. Sentences follow each other with 0.2 s between them. For choosing: far from sentence 0 on, near from 15 on. For the verdict: far from 30 on, near from 45 on. The other speakers of the corpus are not used.

**Levels.** A frame is 20 ms. The loud level of a sound is the 95th percentile of its frames. A frame is active if it is less than 25 dB below that. The active level is the mean power of the active frames.

| | Active level |
|---|---|
| Reference | -20 dBFS |
| Echo at the microphone in rows 1, 2 and 7 | -30 dBFS |
| Near voice | -30 dBFS |
| Echo in rows 3, 4 and 5 | -40, -30 and -20 dBFS |
| Noise of the microphone, steady, -3 dB per octave from 100 Hz on | -70 dBFS, mean |

**Nothing is louder than a microphone can record.** If the largest sample at the microphone, of voice, noise and echo together, is above 0.98 of full scale, then all three are made softer by the same factor, so that it is 0.98. The reference stays as it is. That is done for each piece by itself, after its levels are set and before anybody hears it, by the same formula for every row, room and delay and for every canceller. So the levels of the table do not hold for such a piece, but voice, noise and echo still are as far from each other as the table says. The run for ViSQOL without noise keeps the factor of the run with noise.

**The path from the reference to the microphone.** `tanh(0.7 x) / 0.7`, a little of what a small loudspeaker does; a high-pass of second order at 150 Hz; the room; and a delay to the first sound of 20, 80 or 200 ms. Then the level is set.

**The rooms** are made with the image method of Allen and Berkley at 48 kHz. Each image is a windowed sinc of 32 samples to each side. For each time that sound touched a wall it goes through `y = 0.88 x + 0.12 y'`, because walls take more of the treble. The answer of the room is cut off at its reverberation time and moved so that the direct sound comes at the delay.

A room follows from its seed alone, by SplitMix64 that starts at the seed. A draw *u* is the upper 53 bits divided by 2^53. In this order:

| Draw | Small | Medium | Large |
|---|---|---|---|
| Length, m | 2.5 to 3.5 | 4 to 5 | 6 to 8 |
| Width, m | 2.5 to 4 | 3.5 to 5 | 5 to 7 |
| Height, m | 2.3 to 2.6 | 2.4 to 2.7 | 2.6 to 3.2 |
| Reverberation time, s | 0.25 to 0.35 | 0.35 to 0.5 | 0.5 to 0.8 |

Then for each of the six walls a factor from 0.8 to 1.2 on what it absorbs, which is `1 - exp(-0.161 V / (S T))`, at most 0.98. Then the microphone: length and width at least 0.8 m from a wall, height 0.7 to 1.1 m. Then the loudspeaker: distance over the floor 0.3 to 1.2 m, direction, and height 0.7 to 1.2 m; closer than 0.2 m to a wall, and all three are drawn again. The walls come as length, width and height, each time the one at 0 first. Sound goes 343 m/s.

| | Seeds |
|---|---|
| **Rooms for choosing** | 1 to 6 |
| **Rooms for the verdict** | 101 to 106 |

`(seed - 1) mod 3` is 0 for small, 1 for medium and 2 for large. So 101 and 104 are medium, 102 and 105 large, and 103 and 106 small, two of each again.

**The game sound** of rows 8 and 9 is made too, seeds 1 to 10 for choosing and 101 to 110 for the verdict, one for each near speaker. The noise of the microphone has the seed 1000 times that of the room or of the game sound, plus the number of the far speaker, 0 to 9. The game sound never stops: noise below 200 Hz that swells and fades, chords of four saw-tooth tones that change every half second, and bursts of noise, two in a second on average, that die out within 80 ms. The three are equally loud. -14 dBFS mean, and then rounded off with `c tanh(x / c)`, where *c* is -1 dBFS.

## The pieces

**With a room** (rows 1 to 6), 21 s: 1 s with nothing but the noise of the microphone; then the far voice without a stop; from 11 s on the near voice as well. One for each speaker, room, delay and level of the echo: 10 × 6 × 3 × 3 = 540.

- Row 1: from 1 to 3 s. Row 2: from 6 to 11 s. Both with the echo at -30 dBFS.
- Rows 3 to 6: from 11 to 21 s.

**With a jump** (row 7), 21 s: far voice only, echo at -30 dBFS, first sound after 20 ms and from 11 s on after 80 ms, or the other way around. 10 × 6 × 2 = 120.

**With a headset** (rows 8 and 9), 21 s: no room and no echo. Row 8 with the near voice from 1 s on, row 9 with the noise of the microphone alone. For ViSQOL row 8 is run once more, with the same near voice and the same game sound at the same levels, but without the noise that is added for the microphone. What the recordings have of their own stays. Level and treble come from the run with noise.

## How the parts are told apart

What comes out is near voice and echo in one. But a canceller does two things only: it subtracts an estimate, and it turns pieces of the sound down. So each run keeps what was decided, the estimate and all gains, and the same decisions are then used on the parts by themselves:

- **the near part:** the near voice with the noise of the microphone, through those gains;
- **the echo part:** the echo less the estimate, through the same gains.

For Speex a file of ours includes the unchanged source and adds this. For ours the crate does it.

**The check:** the near part and the echo part, added up, have to be what came out, with an error at least 60 dB below the microphone or below -90 dBFS, whichever is louder, in every run. The second is there because Mumble's chain counts in 16 bits, whose steps alone are at about -101 dBFS. If not, the run gives no number, and the row is open. This holds for the run for ViSQOL as well. Mumble's automatic gain is left out of what came out; that the gains are the right ones is then checked with it. The first plan ran each piece twice with the near voice turned around. That is not exact, because the second run decides otherwise.

## The numbers

The last 0.1 s of a piece is in no number, because the delay of a canceller eats some of it. It does count for which frames are active and for setting the levels: those follow from the whole piece, as it goes in.

- **Echo left:** the mean power of the echo part in that time, against the mean power of the echo at the microphone, in dB. Only frames in which the echo at the microphone is active.
- **How much weaker the near voice gets:** for each active frame of the near voice the level at the microphone less that of the near part, in dB, held between -10 and 20; and then the mean. The delay of the canceller is taken out. Both sounds are first cut off below 150 Hz, in the same way: the whole piece goes through one Fourier transform, everything below 150 Hz becomes zero, and it is transformed back. So the cut has no delay and takes nothing above 150 Hz. It is the same for Mumble and for ours, and for the difference and the 3 dB of row 3 alike.
- **Which frames of the near voice are active** is decided before that cut, on the near voice alone, without noise and without a canceller. So they are the same frames for everybody, and the same as before the change of 2026-12-29.
- **Time after a jump:** the echo taken away is looked at in windows of 0.5 s that begin every 0.1 s. *Before* is the median of the windows between 6 and 11 s. The time runs from the jump to the end of the first window from which on ten windows in a row are within 3 dB of before. If that never comes, it is 10 s. A window without an active frame says nothing and is left out. Whether Mumble is a bar follows from its row 2 at 20 and 80 ms.
- **Row 8, ViSQOL** of the voice from 1 to 21 s behind Opus at 72 kb/s, against the clean voice; once with and once without the canceller, both from the run without noise. *Level* is that of the active frames. *Treble* is the same for 8-16 and 16-20 kHz.
- **Row 9:** the mean power of the echo part from 1 to 21 s, which here is all sound of the game that leaves, against the mean power of the noise at the microphone.

**Compared with Mumble** is always the difference on the same piece. It is averaged for each far speaker, for row 8 and 9 for each near speaker, and the ten speakers are drawn again 10,000 times (seed 1). **The bad end of the 95% interval has to be within the margin.**

**Each delay is judged by itself** in rows 1 to 6. A row fails if it fails at one of the three.

**A row has to be able to fail.** If Mumble takes less than 6 dB of the echo away at one of the delays, in the mean, it is no bar for the echo there. In rows 1, 2 and 6 ours may then be at most 3 dB worse than ours at 20 ms. If that is so at 20 ms itself, ours has to take away at least 6 dB there. In row 7 it leaves the row open. The 6 dB are our judgement too.

**This already counts for row 1.** On the rooms for choosing Mumble takes 5.8 dB away in the first 2 s at 20 ms, 3.3 dB at 80 ms and 0.8 dB at 200 ms. So it is just no bar at 20 ms, and none at the others. If that is so on the rooms for the verdict too, row 1 asks of ours at least 6 dB at 20 ms, and at 80 and 200 ms at most 3 dB less than that same number of ours. If Mumble gets to 6 dB there, the 3 dB of the table count. For the same reason the fault of row 1 proves nothing when it is planted in Mumble. It has to be planted in our own canceller, which has to pass without it. The faults of row 8 are planted in no canceller at all, because Mumble does not pass that row by itself.

## Shown, and not deciding

- rows 3, 4 and 5 over all frequencies;
- the two other versions of Mumble's chain;
- two clocks that differ by 20, 100 and 300 ppm;
- a reference with sound on one of eight channels only;
- a room that changes at 11 s to the next room of the same list;
- delay and cost of both.

How the last four are made was written down before a number of our canceller. They are on the rooms for choosing, with the first sound after 80 ms, and ours is held against the version of Mumble that decides:

- **Two clocks:** the reference that the canceller gets runs faster by so many millionths, by the same windowed sinc of 32 samples to each side. So the echo comes later and later, by 6 ms at the end with 300 ppm. Rows 1, 2, 4 and 6 are measured, with voice and echo equally loud. Real devices also give their blocks at other moments. That is not in it.
- **One of eight channels:** both get the mean of the eight, so the reference is 18 dB softer. The same rows.
- **The room that changes:** the far voice alone, and at 11 s the echo comes from the next room, each at -30 dBFS. After the sixth room comes the first. The number is that of row 7: the time until the echo is within 3 dB of before.
- **Delay and cost:** what each adds to the way of the microphone, and the time that 10 ms of sound take, on one processor that does nothing else.

The rooms for the verdict are only named in `examples/echo_verdict.rs`. It writes `echo/verdict.md` with the commit and the settings before it makes its first sound, and does nothing if that file is there.

## What this cannot show

Real loudspeakers, laptops and Bluetooth. Speech that is not read aloud. Whether anybody hears the difference: AECMOS comes later, and ears too.
