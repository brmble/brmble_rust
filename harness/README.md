# Audio test harness

Decides whether audio is as good as official Mumble, without human listeners. The specification is [docs/research/03-automated-audio-testing.md](../docs/research/03-automated-audio-testing.md); section numbers below refer to it. This is the measuring part of milestone 0 in [docs/PLAN.md](../docs/PLAN.md). [Brmble in the place of Mumble](#brmble-in-the-place-of-mumble) says how our own client is compared.

## Run it

Needs [uv](https://docs.astral.sh/uv/), and docker for the rig. Run everything in this folder.

```sh
uv sync --extra metrics
uv run harness fetch                  # once: 850 MB of speech, see corpus/
uv run harness selftest --offline     # no docker, only the offline gates
uv run harness selftest               # records official Mumble 512 times as well

# As long as there is no verdict of the final proof (see below), these two refuse. Develop with:
uv run harness selftest --offline --split calibration
```

| Exit code | Meaning |
|---|---|
| 0 | Every gate passed |
| 1 | A gate failed. `report.md` names it, with a command that repeats one failing case and keeps its audio |
| 2 | There is no verdict: the harness is broken, its input is invalid, or nothing failed but there were not enough speakers to prove it. Of `rehearsal` also: just not good enough, and the owner chooses |

`selftest` and `report` write `report.json` and a short `report.md` to a new folder under `out/`.

| Command | Purpose |
|---|---|
| `harness proof` | The final proof, once. See [below](#the-final-proof) |
| `harness rehearsal` | The same on other speakers, before it. The rules say which list is next. See [below](#the-final-proof) |
| `harness collection --recordings DIR` | Whether SLR83 has something that disturbs a measure, on its 5 speakers of `check-2`. **It was given on 2026-12-30 and failed, so it refuses now.** It refused before the freeze and a count that holds, with other recordings than the 60 that are planned, with other limits than the freeze declares, and after a check that failed. Every outcome stays in [check-2.json](config/check-2.json). The first check, on 6 other speakers, failed: [check.json](config/check.json). After that the owner agreed on 2026-12-30 to one new limit and another rule for the level ([rule](../docs/research/03-automated-audio-testing.md), section 8.4, H) |
| `harness sieve SPLIT --pieces N` | Which files of a source have a flaw, before anybody draws from it. Only on used speech for now: the owner agreed to its rules on 2026-12-30, and no new collection has been judged ([how](../docs/research/03-automated-audio-testing.md), section 8.4, I) |
| `harness second-limit` | Makes the limit of the second detector again by its rule, and compares |
| `harness selftest --recordings DIR` | The self-test with recordings that exist already |
| `harness selftest --split calibration` | The self-test on calibration speakers, while developing. Ten speakers are too few to pass |
| `harness selftest --split evaluation --recordings DIR` | The first rehearsal again, on the 24 speakers. It wants all 144 recordings, and no other. It says nothing new any more, because limits come from these speakers now |
| `harness record --variant tuned default --seeds 10 --repeats 2` | Record official Mumble, in real time: about 85 s for each minute of audio |
| `harness record --variant tuned default --split calibration --per-speaker 3 --parallel 8` | Three recordings of every speaker, eight side by side: the input of `calibrate` |
| `harness report DIR` | Spread over repeated runs, Mumble against Mumble |
| `harness compare --commit COMMIT` | Brmble in the place of official Mumble, in all four combinations. See [below](#brmble-in-the-place-of-mumble) |
| `harness mute --commit COMMIT` | Does anybody hear what is said while the app says that you are muted? See [mute/](mute/README.md) |
| `harness analyse FILE.wav [--reference IN.wav]` | All signal measures of one file as JSON, with the time of every event |
| `harness trial gap_10ms codec-40k-10ms/p250/0` | Repeat one case of the self-test |
| `harness calibrate DIR DIR [--write]` | New limits, from recordings of the calibration and the evaluation speakers. Writing them is an owner decision |
| `harness false-alarms [--reason TEXT]` | Count false alarms of the present limits, and write them to `limits.json`. Every start is logged in `config/false-alarms.json`, and a second one needs a reason. Needs `harness fetch --false-alarms`, 900 MB more |

A session of recordings gives no verdict when more than 10% of its runs were spoilt by the machine, or when one needed more than three tries. `selftest`, `report` and `calibrate` then all end with exit code 2. They do the same with recordings of other settings or another image than the present ones, and, except for `report`, of a damaged network. With several sessions in one folder, each is judged on its own.

`HARNESS_WORKERS` or `--workers` limits the number of processes. When several people or agents measure on one machine, set `HARNESS_PAUSE_FILE` to a path: while that file exists, the harness starts no new item and no new recording.

## How it judges

The left channel of a recording is what went into the talker's microphone, the right channel is what the listener's speaker got. Both are on one clock. Every detector compares the two, so a silence or a click that was already in the input is not an event.

| Measure | How |
|---|---|
| Delay | A 2 s sliding correlation over speech, a path through 10 ms steps that finds the time and size of each jump, and chirps between the clips as a check. Opus at 40 kb/s bends chirps, so only clear ones count |
| Gap | The output is 30 dB below what the input predicts. Finds 6 ms or more, where the input is within 30 dB of the speech level |
| Discontinuity | An energy step that speech cannot make: in the prediction error, or above 20.4 kHz |
| Mismatch | The waveform itself differs from the input for 20 ms: swapped, concealed or replaced audio. Also a few samples that were cut out or repeated |
| Clipping | Three or more equal samples at a peak that was cut off, at full scale, 5 samples long, or with a twin of the same height within a second. Only what the input does not have counts |
| Other | Drift, gain, noise floor, energy per band, lost speech onsets, delay that stays high after a stall, missing talkers |
| ViSQOL, PLCMOS | Per clip, after both sides are brought to the same active speech level. ViSQOL runs with the lattice model and fails if that is missing. The model files are checked by SHA-256 |

Audio around the chirps is not judged for events, because Opus distorts a chirp more than speech.

A long dropout is one event, so `gap_ms` gives the total length of missing speech beside the count. A clip in which the input cannot be recognised gets the lowest scores, however good it sounds; its raw scores stay in `report.json`. A run without any output keeps its place in the report, with its name, and in the comparison of events.

Without any output, every trial in a recording is a failed measurement: a fault is not found and a control is not quiet.

Values are compared as they are and rounded only in the reports. Before anything is judged, a recording must have the SHA-256 that its `run.json` gives, at least 80% of its chirps at the declared places, and the declared speech in its input channel.

Repeated runs are compared in pairs. The intervals draw speakers, traces and runs together, because the same speakers come back in every input.

`mismatch` is reported but does not count in `events_per_minute`: it also reacts to correct loss concealment.

### A second detector for swapped packets

`detect.mismatches` missed too many swapped packets in the second rehearsal. Beside it stands `swaps.py`. It takes from the output what the input explains and compares the rest with the worst that Opus alone leaves of the same speech, with its packets at eight other places. More than that plus `left_over_db` is a `mismatch` too. `harness second-limit` makes that limit again by its rule, from speech that is used up.

- **It runs in `codec-40k-10ms` only.** Mismatches of that profile may not be compared with those of another. The report says so beside the number, and how many only the second one saw (`mismatch_second_only`).
- **It does not run on recordings,** so also not where Brmble talks. It was once tried there with the look-ahead of the wrong mode of Opus, and then it sees nothing at all. Now that is an error: of sound speech Opus alone must explain most. With the right look-ahead it did what was asked of it there, and it stays off all the same: Mumble would be judged with one detector and Brmble with two.
- **It is not to be trusted after a change of delay of more than 10 ms,** because it lays Opus alone beside the output with one delay. On used speech it added 46 events after such changes (*measured*).
- **It was allowed as an exception.** It gives more false events than the rule allowed that was written before the search ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4, H).

### Mismatches are counted in two ways

A client that plays 0.4% faster or slower moves its delay by less than 1 ms. Nobody hears that, but compared with speech that lies 30 samples beside it, the same sound is another waveform. So the report shows two numbers. The gates of the self-test and the count of false alarms use the first. Neither decides anything about a client.

- **Small changes followed** (`counts.mismatch`). `delay.small_changes` looks for the likeliest path of the delay. A slide of up to 0.5% is followed, as far as 64 samples (1.3 ms) from the known delay. A step is a cut or a repeat, and that is one event at its own moment. That holds for every step that is too small for a `delay_jump`, so up to 4 ms. The waveform itself is a mismatch only if it fits neither at the known delay nor at the followed one.
- **Not followed** (`mismatch_not_followed`). All speech behind a small change is compared with speech beside it. One cut gives about 12 to 24 events, and so does a slide.

One change was planted in each of 96 calibration pieces that played no part in building the first version, with the change cut out and repeated (*measured*, 40 and 72 kb/s, packets of 10 ms). A piece counts if it has an alarm that the untouched piece does not have at the same moment:

| Planted | Pieces | Not followed | Followed |
|---|---|---|---|
| 11, 20 or 36 samples in speech | 576 | 576 | 575 |
| 60, 120 or 180 samples (1.25 to 3.75 ms) in speech | 576 | 352 | 576 |
| 480 samples (10 ms) in speech | 192 | 192, by the detector for jumps | the same |
| 8 samples in speech | 192 | 184 | 166 |
| 6 samples in speech | 192 | 158 | 115 |
| 5 samples in speech | 192 | 108 | 84 |
| 4 samples in speech | 192 | 46 | 1 |
| 11, 20 or 36 samples in the middle of a pause | 576 | 570 | **350** |
| 60, 120 or 180 samples in the middle of a pause | 576 | 125 | **327** |
| **A slide at 0.4% until the delay moved by 20 or 36 samples. This must stay quiet** | 384 | 384 | 0 |
| **Nothing. This must stay quiet** | 96 | 2 | 1 |

After an independent review this way was repaired. Before that, cuts of 120 samples (2.5 ms) were found in 116 of 192 pieces and now in 192, and 2 of the 96 untouched pieces had an alarm.

**What the first way gives.** It helps with clients that change their speed, and with cuts of 1 to 4 ms, which no detector counted before. For a client that does neither it changes little: see the false alarms below.

**What it cannot see, or sees wrongly:**

- **A cut in a pause is not told from a slide.** Without sound, a client that lost 20 samples and one that played 0.4% faster for a tenth of a second give the same recording. Nobody hears the difference there, but it can be a fault. Such moves are counted on their own as **cut or slide** (`cut_or_slide`), and they are no events. The number holds every move that both explain equally well. Nothing checks that there was a pause, but in speech one of the two nearly always fits better. Together with the events it holds 569 of the 576 cuts of 11 to 36 samples in a pause. A healthy client that changes its speed in a pause is in that number too.
- **Cuts of 8 samples or less,** which is 0.17 ms, are found less often than without following. A short slide explains them almost as well.
- **A cut that is undone within a moment is often missed.** Then the delay is as before, and only the piece in between is wrong. This is so in both ways of counting. Cut out and repeated together, of 192 pieces per field:

| Undone after | 11 samples | 20 samples | 36 samples |
|---|---|---|---|
| 10 ms | 115 | 141 | 177 |
| 20 ms | 147 | 173 | 181 |

- **A long slide gives false alarms.** A slide of 1.25 ms at 0.4% gives an alarm in 0 of 192 pieces, and one of 2.5 ms in 157. Before the repair the second was 156. In a good network Brmble stayed below that: in 67 recordings with Brmble as the listener, made on 2026-12-27, 13 have a slide, of 20 to 44 samples (0.4 to 0.9 ms). After a late packet it has more to make up. **So following has to reach further before Brmble is judged with loss or jitter.**
- **A few single swaps of packets.** Behind Opus at 40 kb/s with packets of 10 ms, a single swap is found in 45 of 60 pieces, as many as with the first version. It is reported for information and is no gate. With the limits of that version, 0.82 and 0.44, the repaired one found 43: p339 piece 5 and p329 piece 0 were lost. At the known delay they score 0.448, where the limit was 0.44, and 1.000. So they had been found only because the path lay beside the best place. The loss was accepted after seeing these numbers, and before the two limits were set again.

In the recordings that exist (*measured*):

| Recordings | Number | Not followed | Followed | Cut or slide |
|---|---|---|---|---|
| Brmble to Brmble, old rig | 40 | 5 | 5 | 0 |
| Brmble to Mumble, old rig | 40 | 2 | 2 | 0 |
| Mumble to Brmble, old rig | 40 | 0 | 0 | 0 |
| Mumble to Mumble, old rig | 50 | 1 | 1 | 0 |
| Default Mumble, calibration | 30 | 12 | 12 | 1 |
| Tuned Mumble, calibration | 30 | 1 | 1 | 0 |
| Brmble to Brmble, this rig | 26 | 93 | 3 | 3 |
| Brmble to Mumble, this rig | 26 | 2 | 2 | 0 |
| Mumble to Brmble, this rig | 26 | 151 | 0 | 4 |
| Mumble to Mumble, this rig | 26 | 0 | 0 | 0 |

Of the five that are left in the last four rows, one is a real late packet, seen as 108 samples repeated. Two are made by Opus alone too, on the same speech. One of Brmble to Brmble scores 0.848 where the limit is 0.85, and there the recording is not exactly what Opus alone gives. For one of Brmble to Mumble the cause is not known: Opus alone did not make it at any place that was tried.

The four rows "old rig" come from recordings that the harness as it is now refuses, because they were made with an older image. The two rows "calibration" are the 60 new recordings.

**How this was decided.** The first version compared the waveform only at the followed delay. In the first count of false alarms that gave more of them with packets of 20 ms than not following: 12 against 7 in 10.4 hours. The path of the delay can lie a sample beside the best place, and then good sound fits less well. So now a waveform counts only if it fits at neither place. **That was decided after seeing those 10.4 hours**, and the count below is on the same speech. So it is no independent check of this choice. The first one will be the untouched pieces in the final proof. The numbers of `delay.small_changes` were chosen on calibration speech and on about 100 of the recordings in the table above, so those do not prove it either.

### Other notes about the detectors

A lost start is speech that is missing before the output has been present for 20 ms, one packet of default Mumble. A shorter scrap of output is not a start. What is missing after the next pause belongs to the next start.

### Limits

All limits are in [config/limits.json](config/limits.json). Changing one is an owner decision.

1. `calibrate` makes limits of two sorts. A limit is the worst score that good audio reached plus a margin that is fixed in `calibrate.py`. The limits for **single moments**, such as a gap or a click, come from the ten **calibration** speakers only. What a **whole piece** may look like, such as its level and its treble, comes from the 24 **evaluation** speakers as well. A rehearsal that failed used those up, and the owner agreed to this on 2026-12-28. They can never prove anything again. The gap limit is the 30 dB of the specification. The waveform match has rare outliers on good audio, so it has a budget instead: at most one false event per hour, for both bands together, in the setting of Opus that has the most ([how these two limits came about](#how-the-two-limits-of-mismatch-came-about)).
2. `false-alarms` then counts how often the limits for single moments are wrong, on 28 speakers that those limits never saw, 24 of them the evaluation speakers. Only totals come out of it. Counting until the number is nice would tune the detectors on this speech, so [config/false-alarms.json](config/false-alarms.json) keeps every start, the totals before they are shown, and the reason for another count. It counts only committed code, and refuses the result if anything of the harness changed meanwhile. The gates keep the rates of the first count, `false_alarms` in `limits.json`. A later count stands beside it as `false_alarms_now`, and no proof or rehearsal starts if it allows more false alarms in one hour than the first. Otherwise a detector with more false alarms would give itself more room.
3. The self-test injects faults in audio of 64 **proof** speakers that nothing else uses, offline and in recordings.

A fault with a time is only "found" when the right detector reports it at that time. A fault without a time must move its own measure outside the calibrated range, in the right direction.

Each codec setting and each variant of Mumble is a **profile** and is judged on its own. A row passes when at least 95% right is proven with 95% confidence. Two pieces of one speaker are not independent, so the count is per speaker: with 64 speakers and 512 trials there may be 17 misses if they are all of different speakers, and fewer if they are not. Controls, which must stay quiet, have the same rule. Mixes of talkers share their speakers, so for them the share must be 95% and no interval is given. The list of gates is fixed, and one without a result fails.

**Two profiles decide:** `rig-tuned`, the Mumble that Brmble is compared with, and `codec-40k-10ms`, the way in which Brmble sends. That is 69 of the 174 gates. The other profiles are measured and published in the same table and decide nothing. A row that does not pass gets a label there, also when no gate asks for it: "this instrument does not see this reliably", or "gives false alarms here" for a control. No verdict about Brmble may rest on such a row, in that profile. The owner agreed on 2026-12-28, after the rehearsal with all five had failed. It makes passing easier ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4, G).

**Too soft is judged in two ways.** By itself, a piece may not be softer than the softest good piece, less 0.5 dB. That misses small losses, because one voice comes out softer than another. So it is also held against the same speech: in a recording that is the other variant of Mumble, and behind a codec Opus once more, with the packets half a packet later. A fault that is in both cannot be seen that way. A loss of 6 dB must be found by both. Losses of 2, 3 and 4 dB are made too, and speech that is 1 and 2 dB too loud, and the table says which of the two found them. **Without the same speech beside it, a small loss can stay unseen.** For the way Brmble sends, the range of one piece by itself is wide enough for that. So where the comparison cannot be made, the outcome is never "good". In the self-test the fault then counts as not found by it, and an untouched piece gives an alarm. In `compare` the outcome is "unknown", see there.

**A skip of 10 ms counts with a click or a jump.** A listener hears a tick. The click must be within 5 ms of the skip. The table says how often there was each. A step of 20 ms must still be seen as a jump of the delay.

The recordings of one mix come from different starts of the clients, so each has a delay of its own. That is measured in each recording and taken off before the mix. It happens only in the self-test and in `calibrate`, so no verdict about a client loses anything. But a real difference in buffering between two starts cannot be seen in such a mix.

A gate has **passed**, has **failed**, or there were **not enough speakers to prove** it. The last is for development on the ten calibration speakers: the report shows the share that was found, which must be 95% as well. In the final proof it does not exist, and what is not proven has failed.

ViSQOL and PLCMOS must drop for a bad resampler and for noise. For clipping they are only reported: the owner decided on 2026-12-26 that our own detector decides there.

## Results

**Nothing is proven yet.** The owner froze all of `limits.json` on 2026-12-27 ([what he agreed to](../docs/research/03-automated-audio-testing.md), section 8.4). **The rehearsal on 2026-12-28 was not good enough** ([see below](#rehearsal-on-evaluation-speech)), so the proof on unused speakers has not been run. **A second one on 2026-12-29 did not pass either,** by one miss ([see there](#second-rehearsal-on-the-last-ten-speakers)). The owner then chose to repair the instrument first. On 2026-12-28 he agreed to another form of the proof, saw the new limits next to the old ones, and agreed to those as well ([the table he saw](../docs/research/03-automated-audio-testing.md), section 8.4, G). They are frozen, and they are in the file now. Three things he was told with it:

- **The numbers in that table flatter.** They come from the recordings that set the limits. With each speaker left out of the limits that judge him, 0 of 204 good pieces of tuned Mumble fall outside, 1 of 204 of default Mumble, and 0 of 856 for the way Brmble sends.
- **Beside the same speech the limit is 1.4 dB.** It was 1.1 dB with the ten calibration speakers only.
- **Speech that is 1 to 2 dB too loud, in the way Brmble sends,** had not been tried when he agreed. The self-test then did it, in 60 pieces: beside the same speech 1 dB and 2 dB are found every time. By itself, 1 dB is never found and 2 dB in 1 piece. In recordings of Mumble 2 dB is found every time, and 1 dB in 1 of 60, because the limit there is 1.4 dB.

**The full self-test passed with these limits before they were frozen** (measured on 2026-12-28, calibration speech, 60 pieces for each profile). In the 67 gates that decide nothing was missed: 15 are proven, and for 52 ten speakers are too few to prove what was found. None of the other 103 failed. One control gave one alarm there: default Mumble moved its delay by 10 ms itself, just before the stall that we add. After the two repairs of `mismatch` it was run again on the same speech and recordings, with commit `d70660d`: every gate and every number is the same.

**The results below are from the limits that were frozen on 2026-12-27, unless they say something else.** Those came from the ten calibration speakers:

- **Clicks and lost starts:** about half an hour of different speech, which is 501 sentences. They were put into 60 pieces of a minute, so each comes about twice, and the same pieces went through all three settings of Opus. Earlier texts called this "3.1 hours of speech". That is the time that was played, and not the amount of different speech.
- **The two limits of `mismatch`:** 150 such pieces per setting, from 590 sentences. That is still about half an hour of different speech.
- **Ranges of speech through Opus alone:** 151 pieces of one speaker per setting.
- **Ranges of Mumble, and the limit for a missing talker:** 30 valid recordings of each variant, made on 2026-12-27 with the blocks of the virtual devices at 0.5 ms. The harness as it is now refuses them, see below.

**The harness as it is now refuses the recordings that the ranges and the 8.1 dB come from.** They were made with the image of the rig before the present one. Between the two only `pulse.sh` changed, to refuse a recording more strictly. What can and cannot be shown about them:

- All 60 pass the part of the new check that can be repeated: blocks of 0.5 ms on both devices, before and after the playback.
- It cannot be shown afterwards that the two silent streams, which keep the blocks small for every client, were still there at the end.
- The calibration that wrote these numbers was started from a script of its own that read the recordings without the check. That was noticed on 2026-12-27, when `harness selftest` refused them.

So 60 new recordings were made with the present image, of the same speakers and in the same way. The same rule gives with them (*measured*):

| Limit | Tuned: in the file, new recordings | Default: in the file, new recordings |
|---|---|---|
| Highest delay (ms) | 72.4, 72.4 | 111.9, 112.4 |
| Lowest gain (dB) | 1.9, 1.5 | 1.6, 1.5 |
| Highest gain (dB) | 8.5, 8.4 | 8.5, 8.4 |
| Weakest treble (dB) | -3.7, -3.4 | -4.9, -4.7 |
| Noise in pauses (dBFS) | -64.3, -64.7 | -67.1, -66.8 |
| Energy above 20.4 kHz (dB) | -75.2, -76.6 | -77.6, -77.0 |
| Clock drift (ppm) | 23.3, 22.6 | 22.6, 22.5 |
| Clipped peaks per minute | 2.0, 2.0 | 6.0, 6.4 |
| Missing talker (dB), one limit for all | 8.1, 7.8 | the same |
| Difference between talkers (ms), one limit for all | 10.1, 10.1 | the same |

Every difference is smaller than the margin of its limit, and none of the 120 untouched pieces of the new recordings falls outside a limit in the file. The least room is at the lowest gain of tuned Mumble: the softest new piece has 2.0 dB, and the limit is 1.9 dB. So in the proof some good pieces can fall below it.

**No limit was moved because of this.** That was fixed before the new recordings were made. They are used for the self-test below.

### Self-test on calibration speech

Measured on 2026-12-28 with exactly the frozen limits, on the speakers that the limits come from. So this says that the parts work, and not how good they are. Six pieces of each of ten speakers. The recordings are 60 new ones, made with the present rig, and no limit comes from them. All 60 were valid at the first try, so none was refused or made again.

| Fault | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms | Mumble tuned | Mumble default |
|---|---|---|---|---|---|
| Gap of 10 ms; five gaps; dropout of 2 s; output that dies | 60/60 each | 60/60 each | 60/60 each | 60/60 each | 60/60 each |
| 10 ms skipped; step of 20 ms; 20 ms more delay | 60/60 each | 60/60 each | 60/60 each | 60/60 each | 60/60 each |
| Delay that stays after a stall | 58/58 | 58/58 | 58/58 | 58/58 | 59/59 |
| Drift of +200 and -200 ppm | 60/60 each | 60/60 each | 60/60 each | 60/60 each | 60/60 each |
| Bad resampler; treble lost; noise at -50 dBFS | 60/60 each | 60/60 each | 60/60 each | 60/60 each | 60/60 each |
| 6 dB too quiet | 60/60 | 60/60 | 60/60 | 60/60 | 60/60 |
| Clipping of all speech, 2% of the samples | 60/60 | 60/60 | 60/60 | 60/60 | 60/60 |
| Clipping of one word by 2 dB | 60/60 | 59/60 | 60/60 | 60/60 | 59/60 |
| First 60 ms of speech lost | 59/59 | 59/59 | 59/59 | 58/58 | 58/58 |
| Five swaps of two packets | 59/60 | 60/60 | 60/60 | 59/59 | 60/60 |
| Concealment that restarts | 60/60 | 60/60 | 60/60 | 60/60 | 60/60 |
| Silence in place of late callbacks | 60/60 | 60/60 | 60/60 | 60/60 | 60/60 |
| Missing talker; packets buffered by count | 10/10 each | 10/10 each | 10/10 each | 30/30 each | 30/30 each |
| Must stay quiet: four controls | 60/60, 58/58, 60/60, 10/10 | 60/60, 58/58, 60/60, 10/10 | 60/60, 58/58, 60/60, 10/10 | 60/60, 58/58, 59/59, 30/30 | 60/60, 59/59, 60/60, 30/30 |
| For information: one word clipped by 1 dB | 57/60 | 59/60 | 56/60 | 58/60 | 57/60 |
| For information: one word clipped by 0.5 dB | 51/60 | 50/60 | 48/60 | 50/60 | 54/60 |
| For information: one single swap | 45/60 | 53/60 | 54/60 | 60/60 | 60/60 |
| For information: correct concealment that is flagged | 36/60 | 22/60 | 33/60 | 30/59 | 21/60 |

No gate failed. For 130 of the 170 gates ten speakers are not enough to prove what was found.

One single swap of two packets is **not** detected reliably, and `mismatch` cannot tell correct concealment from a fault.

### False alarms

Speech of 28 speakers that no limit comes from, through Opus without loss: 10.4 hours per codec setting. In brackets the 95% upper limit per hour. The same speech goes through each codec, so the columns may not be added up. Counted on 2026-12-29 with the frozen detectors, commit `493536d` (*measured*). Every number in this table is the same as in the count of 2026-12-27, with the detectors of then.

| Detector | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms |
|---|---|---|---|
| Clipping | 2 (0.63) | 0 (0.29) | 3 (0.75) |
| Gap | 3 (1.00) | 4 (1.44) | 3 (1.00) |
| Discontinuity | 0 (0.29) | 0 (0.29) | 0 (0.29) |
| Delay jump | 0 (0.29) | 0 (0.29) | 0 (0.29) |
| Delay that stays | 0 (0.29) | 0 (0.29) | 0 (0.29) |
| Lost start of speech | 0 (0.29) | 0 (0.29) | 0 (0.29) |
| Mismatch | 10 (1.81) | 7 (2.04) | 13 (2.31) |

The clipping detector gave 1.2 per hour on such speech before it was changed. The change was made on calibration speech.

`mismatch` does not count in the events per minute, but the self-test has a gate on its false alarms. At 40 kb/s Opus takes our chirp for music and codes a stretch of the speech behind it in another mode. At first that whole stretch was left out, as the owner decided. Before that, the first detector gave 50, 3 and 54. Now only the moments in it are left out where Opus alone breaks the wave. Without following small changes, the same limits give 17, 7 and 15. In the count of 2026-12-27 that was 10, 7 and 5. No verdict uses those numbers, and why they are higher was not looked into: this speech is only for totals.

**The proof allows more false alarms than were counted.** That is the rule of [document 03, section 7.2](../docs/research/03-automated-audio-testing.md): take the 95% upper limit of the rate, and then the number that is exceeded by chance in 1% of the cases. For `mismatch`, in 2 hours of proof speech per setting (*computed*):

| | 40 kb/s, 10 ms | 72 kb/s, 10 ms | 40 kb/s, 20 ms |
|---|---|---|---|
| Expected, at the counted rate | 1.9 | 1.3 | 2.5 |
| Allowed | 9 | 9 | 10 |

So this gate notices a detector that became much noisier, and not one that became a little noisier.

#### How the two limits of `mismatch` came about

`mismatch` compares the waveform in two bands, and each has a limit. Three pairs came up, all on 2026-12-27 and all from calibration speech:

| Low, middle | Where the pair comes from | False alarms in 10.4 hours: 40 kb/s 10 ms, 72 kb/s 10 ms, 40 kb/s 20 ms |
|---|---|---|
| 0.82, 0.44 | The old rule, with the first detector that followed small changes | First detector: 11, 3 and 12, opened. Repaired detector: judged, and never opened |
| 0.84, 0.55 | The old rule, with the repaired detector | 25, 10 and 21, opened |
| **0.85, 0.33** | The rule as it is now | **10, 7 and 13**, opened last |

1. **The review found faults in the detector**, and they were repaired. The calibration was run again, and the same rule then gave 0.84 and 0.55.
2. **Both pairs were counted in one run, sealed.** The program printed no outcome, and the SHA-256 of its file was written down first. The owner chose 0.84 and 0.55 before anybody saw a number. Only that pair was opened. The other one stays closed for good.
3. **It gave 2.4, 1.0 and 2.0 per hour, and he had been told about one.** So nothing was frozen, and his choice did not count any more. The cause was the rule. It allowed one piece per hour **for each band**, and it took the three settings in one heap. At 72 kb/s there are hardly any, so the settings at 40 kb/s could have more.
4. **Now the rule does what its name says:** at most one mismatch per hour for both bands together, in the setting that has the most. Each band gets half of it. This was fixed before the outcome was known. It uses 150 pieces per setting and no longer 60, because these outliers are rare. With 60 pieces the middle limit would have been 0.45, so this limit is uncertain: it hangs on a few moments.
5. **The owner chose 0.85 and 0.33** on 2026-12-27, before anybody opened its count. That count was sealed in the same way. It gave 0.96, 0.67 and 1.25 per hour.

Three things to keep in mind:

- **The last count is less independent than the ones before it.** It is on the same speech, and an earlier count on that speech was the reason to change the rule. The limits themselves come from calibration speech only.
- **Its outcome is in the file as it came out.** It was agreed beforehand that these two limits do not change a third time because of a count.
- **The rule does not cover every false alarm.** In good speech the detector sometimes sees a cut of 10 or 11 samples that is undone a moment later. No limit changes that. In both counts that were opened it did so 4, 0 and 8 times. That is why 40 kb/s with 20 ms is still above one per hour.

What the choice costs, in faults that are found (*measured* on calibration speech, and for Mumble on the 60 new recordings):

| | 0.82, 0.44 | 0.84, 0.55 | 0.85, 0.33 |
|---|---|---|---|
| One single swap, 40 kb/s 10 ms / 72 kb/s 10 ms / 40 kb/s 20 ms, of 60 | 43 / 53 / 54 | 46 / 54 / 54 | 45 / 53 / 54 |
| One single swap, Mumble tuned / default, of 60 | 60 / 60 | 60 / 60 | 60 / 60 |
| Five swaps, in each profile, of 60 | 59 or 60 | 59 or 60 | 59 or 60 |
| One cut of 8 / 20 / 120 samples in speech, of 192 | 166 / 192 / 192 | 166 / 192 / 192 | 166 / 192 / 192 |
| A cut undone after 10 ms: 11 / 20 / 36 samples, of 192 | 124 / 133 / 174 | 128 / 143 / 177 | 115 / 141 / 177 |
| A cut undone after 20 ms: 11 / 20 / 36 samples, of 192 | 148 / 172 / 182 | 148 / 176 / 182 | 147 / 173 / 181 |

### Rehearsal on evaluation speech

Judged once, on 2026-12-28, with the frozen limits (*measured*): 144 recordings of 24 speakers that no limit comes from. **Not good enough by the rule that was fixed before** ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4). Of 170 gates 46 passed and 2 failed, and for 122 there were too few speakers to prove what was found. These are all misses of the gates for faults and controls:

| Gate | Self-test, 10 speakers | Rehearsal, 24 speakers | Together | |
|---|---|---|---|---|
| Five swapped packets are found, 40 kb/s with 10 ms | 1 of 60 | **8 of 144** | **9** | **Failed** |
| Untouched speech stays quiet, tuned Mumble | 0 of 60 | **8 of 144** | **8** | **Failed** |
| Untouched speech stays quiet, default Mumble | 0 of 60 | 6 of 144 | **6** | More than 3 |
| A skip of 10 ms is found, default Mumble | 0 of 60 | 3 of 144 | 3 | |
| A mix of talkers stays quiet, default Mumble | 0 of 30 | 3 of 72 | 3 | |
| A lost start is found, tuned Mumble | 0 of 58 | 2 of 139 | 2 | |
| A missing talker is found, default Mumble | 0 of 30 | 2 of 72 | 2 | |
| A clipped word (2 dB) is found, 72 kb/s | 1 of 60 | 1 of 144 | 2 | |
| A clipped word (2 dB) is found, default Mumble | 1 of 60 | 1 of 144 | 2 | |
| A clipped word (2 dB) is found, 40 kb/s with 10 ms | 0 of 60 | 1 of 144 | 1 | |
| A clipped word (2 dB) is found, tuned Mumble | 0 of 60 | 1 of 144 | 1 | |
| Speech that is 6 dB too quiet is found, default Mumble | 0 of 60 | 1 of 144 | 1 | |
| A lost start is found, default Mumble | 0 of 58 | 1 of 141 | 1 | |
| A delay that stays after a stall is found, tuned Mumble | 0 of 58 | 1 of 143 | 1 | |
| The same, 40 kb/s with 20 ms | 0 of 58 | 1 of 143 | 1 | |
| A stall that recovers stays quiet, default Mumble | 0 of 59 | 1 of 143 | 1 | |

The other 114 gates of this kind have none.

What the misses are, as far as the report shows them. It keeps the first five of each gate:

- **Untouched speech:** the piece as a whole lies outside a range. The table below has the ten that were kept, of 14.
- **Five swapped packets:** in all five cases one of the five swaps was found, and that is too few to count.
- **A mix of talkers:** a talker who was there gave a peak of 5.0 to 5.4 dB, where the limit is 8.1. The weakest of the calibration speakers gave 11.0. So this limit is too tight as well.

**The ten pieces of untouched speech, looked at afterwards** (*measured* on the same recordings, and nothing was changed because of it). Was it in the speech that went in, or was it added on the way?

| Piece | Outside | Value | Limit | Where it comes from |
|---|---|---|---|---|
| Tuned, p236.0, first half | Too soft | 1.6 dB | 1.9 | Added: the gain goes from -1.4 dB in the first quarter to 2.9 in the last |
| Tuned, p264.0, first half | Too soft | 1.5 dB | 1.9 | Added: from -1.5 to 6.4 dB |
| Default, p264.0, first half | Too soft | 0.9 dB | 1.6 | Added: from -2.0 to 6.2 dB |
| Default, p234.1, first half | Too soft | 1.5 dB | 1.6 | Added: from -0.9 to 4.9 dB |
| Tuned, p270.2, first half | Too dull | -4.3 dB | -3.7 | Added, but no treble is lost: 0.1 dB when the changes of the volume are taken out |
| Tuned, p282.1, second half | Too dull | -4.4 dB | -3.7 | The same: 0.3 dB |
| Default, p282.1, second half | Too dull | -5.4 dB | -4.9 | The same: -0.1 dB |
| Default, p276.2, first half | Above 20.4 kHz | **-65.6 dB** | -77.6 | **Added: a voice peak cut off at full scale**, one sample at 11.67 s. The detector reports a click there. Without the windows that touch it: -85.0 dB |
| Default, p234.1, second half | Above 20.4 kHz | -75.1 dB | -77.6 | **Added: the same**, one sample at 4.25 s, also reported. Without it: -83.5 dB |
| Tuned, p285.0, second half | Clipped peaks | **4.1 per minute** | 2.0 | **Added: a voice peak cut off at full scale**, 3 samples. A piece is 12 to 20 s long, so a single one is always above this limit |

- **None of the ten is in the source.** All speech goes in at the same level, -26 dBFS. Through Opus alone the same speech has no lost treble, no clipped peak, and about -80 dB above 20.4 kHz.
- **The volume control of Mumble is behind all ten** (inferred from the gain over time and from the samples). It starts low and rises during the speech: in calibration speech by 5.6 dB from the first quarter of a piece to the last (median of 120).
- **Cut-off peaks: four pieces have one, and three fell outside because of it.** The fourth is default p264.0, 5 samples at 4.10 s, which is in the table as too soft. The harness was right about the three: the voice was made so loud that it hit full scale. The control counts it as a false alarm, because it expects an untouched recording to be clean. Whether it can be heard was not measured.
- **Too soft, four pieces: three really are softer.** Their level rises by 2.9 to 3.2 dB, and by at least 3.7 dB in every calibration piece. Only p234.1 has a normal level (5.1 dB).
- **Too dull, three pieces: the measure is wrong.** It takes one number over the whole piece, so it mistakes a moving volume for lost treble.
- The spread of the treble in calibration speech gets three times smaller for tuned Mumble when the volume is taken out (standard deviation 0.5 instead of 1.7 dB), and two times smaller for default Mumble (1.1 instead of 2.1 dB).

**What it means for the proof** (computed; pieces count as independent): 17 misses in 512 are allowed. At the rate of the rehearsal each of the two failed gates would pass with a chance of about 1%, and at the rate of both series together with 13% and 29%.

No limit was changed because of this. The 64 proof speakers are still unused. The 24 evaluation speakers have now shown their outcome: a limit that is changed because of it is not independent of them any more.

### Second rehearsal, on the last ten speakers

Judged once, on 2026-12-29, with the frozen limits and the instrument of commit `38dc912` (*measured*): 120 recordings, all valid and none repeated. **Not passed**, by the rule that was fixed before ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4, G). A gate that decides may have 3 misses in 120 pieces, and one had 4. Of the 67 gates that decide 21 passed, none failed, and for 46 there were too few speakers to prove what was found. These are all misses of the gates for faults and controls:

| Gate | Misses | Decides | |
|---|---|---|---|
| Five swapped packets are found, 40 kb/s with 10 ms | **4 of 119** | Yes | **One too many** |
| A clipped word (2 dB) is found, 40 kb/s with 10 ms | 2 of 120 | Yes | |
| A delay that stays after a stall is found, tuned Mumble | 2 of 120 | Yes | |
| A dropout of 2 s is found, tuned Mumble | 1 of 120 | Yes | |
| Untouched speech stays quiet, tuned Mumble | 1 of 120 | Yes | |
| A dropout of 2 s is found, default Mumble | 2 of 120 | No | |
| Untouched speech stays quiet, default Mumble | 1 of 120 | No | |
| A dropout of 2 s is found, 72 kb/s | 1 of 120 | No | |

The other gates of this kind have none, and neither has any mix of talkers. The scores and the counted false alarms are within their limits. The four missed pieces are of four speakers, and in each of them one of the five swaps was seen, where two are needed. One piece had no place for five swaps.

**The owner chose on 2026-12-29: no proof now.** First the detector for swapped packets is repaired. A repaired instrument needs another rehearsal with new voices before a proof. The same day he agreed to the repair, to those voices and to the rules ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4, H). He also agreed that Brmble is compared with tuned Mumble already, with the words that the instrument is not proven ([the outcome](#brmble-of-2026-12-29-with-the-frozen-instrument)). The 64 proof speakers are still unused. [config/rehearsal.json](config/rehearsal.json) has the log.

**The chance to pass the proof was given in two ways, and they are far apart** (*computed*; gates and pieces count as independent):

| From which speech | The whole proof |
|---|---|
| This rehearsal only | 0.22 to 0.41 |
| This rehearsal and the speech before it, with the formula of document 03 | 0.87 to 0.91 |

- **The low one asks too much of ten speakers.** No miss in 120 pieces does not show that a gate is good enough for 512. There are 47 gates that decide and have no miss: 41 of them with 115 to 120 pieces, and 6 with 60 mixes of talkers. Each takes a little of the chance.
- **The high one flatters.** For the swaps it knew only the ten calibration speakers, with 1 miss in 151 pieces. The detector was repaired on exactly that speech.
- **The 24 evaluation speakers were missing in it.** Measured afterwards with the same frozen instrument, they have 5 misses in 144 pieces. So on the 34 speakers that the repair did not use, 9 of 263 pieces are missed, or 3.4%. The proof allows 17 of 512, or 3.3%.
- **So this one gate passes with a chance of about 0.5,** as document 03 said beforehand for 4 misses. Worked out from the single swaps of each speaker it is 0.75 to 0.80. The whole proof cannot have a better chance than its weakest gate.

**How long it took:** about 32 minutes for the recordings, in which the computer has to be quiet, and 2 hours and 38 minutes for the calculation with 6 workers. For the proof that makes about 2 hours and 20 minutes for its 512 recordings, and about 11 hours of calculation with 6 workers or 5 at best with 14 (*computed* from this run).

### Clipping

Only the detector decides about clipping. How much it needs to see, in words with a ceiling 2, 1 and 0.5 dB below their highest peak, by the number of samples that were cut:

| Profile | 1-5 | 6-10 | 11-20 | 21-50 | 51 or more |
|---|---|---|---|---|---|
| 40 kb/s, 10 ms | 1/8 | 24/28 | 38/38 | 44/44 | 62/62 |
| 72 kb/s, 10 ms | 5/11 | 20/25 | 42/43 | 41/41 | 60/60 |
| 40 kb/s, 20 ms | 4/13 | 21/27 | 32/32 | 40/40 | 68/68 |
| Mumble tuned | 2/8 | 22/27 | 33/33 | 46/46 | 66/66 |
| Mumble default | 1/6 | 25/27 | 36/36 | 54/54 | 57/57 |

In a hiss each peak is only one or two samples wide, and there clipping can stay unseen.

Mumble clips by itself: it amplifies the first word after a pause about four times and reaches full scale for three samples. Where the input is at 24% of full scale, that is not a false alarm.

The injected clipping used to cut 0.1% of the samples of this material, against 2.1% in the first trial. It now follows the level of the speech and cuts 2%. ViSQOL then drops by at least 0.34 and PLCMOS by at least 0.53, so the earlier failure of that gate came from the injector. The owner knew this when he confirmed that only the detector decides.

### Mumble against Mumble

From 13 valid runs of about one minute each, made before `run.json` held hashes. **They have to be made again**, and `harness report` refuses the old ones.

| Variant | Runs | Delay, median per run |
|---|---|---|
| `tuned` | 10 (5 texts, twice) | 56.4 to 66.5 ms, sd 4.2 |
| `default` | 3 | 116.4 to 116.5 ms, sd 0.02 |

Tuned Mumble has two states that lie 10 ms apart, between runs and within one. Ten runs are too few to freeze a delay limit; milestone 1 plans 20 or more per variant.

## What is not covered

The self-test lists these in every report. They need parts that do not exist yet, and are not imitated.

| Not covered | Needs |
|---|---|
| D7, speech lost when push-to-talk is pressed again | A rig that switches transmission on and off |
| D13, speech lost at the start of push-to-talk | The same. The effect alone is covered by `onset_60ms` |
| Mutations of the engine (section 8.2, item 5) | Our own engine, milestone 3 |
| Known better and worse (item 4), A against A as a gate (item 3) | Milestone 1. The report shows the spread and the number of pairs that gate needs |

Limits of what is covered:

- A gap in a passage more than 30 dB below the speech level is not reported.
- A change of delay needs about 0.1 s of speech on both sides to be placed exactly. In a pause the event gives the interval instead (`between_s`).
- A single swap of two packets can leave voiced speech almost unchanged, when the pitch period fits into the packet. So the gate uses five swaps and needs two of them; the report also gives the share per swap. The same holds for concealment that restarts (`plc_restarts`).
- With 20 ms packets at 40 kb/s few chirps stay clear. Use the delay of the speech there.

`packets_buffered_by_count` and `talker_missing` are made by mixing single-talker recordings. The rig has one talker.

## Brmble in the place of Mumble

`harness compare` records the same speech with Mumble to Mumble, Mumble to Brmble, Brmble to Mumble and Brmble to Brmble (document 03, section 3.4). Server, PulseAudio, devices, network and detectors are the same for all four. Every run starts everything anew. The texts and the combinations within a text come in random order.

```sh
# Quality and the spread of the delay: 3 recordings of every calibration speaker in each combination, three side by side.
uv run harness compare --commit HEAD --texts 3 --parallel 3 --out out/compare-40k/quality
# Does it change the delay to record side by side? The same, with nothing beside it.
uv run harness compare --commit HEAD --texts 1 --out out/compare-40k/delay
# One report about both.
uv run harness compare --recordings out/compare-40k
```

- **It gives no verdict.** The rules for a verdict on a client belong to a later milestone. The report shows what is outside them, and the difference from Mumble to Mumble on the same speech with its 95% interval.
- **Which Brmble** follows from the commit, never from the files in the working folder. `brmble.Dockerfile` builds it once, and every recording keeps the commit and the hash of the program. One report is about one build. The program is not in the rig image, so a new Brmble does not change the rig.
- **The settings follow from the name.** `brmble-40k-10ms` sends continuously at 40 kb/s in packets of 10 ms, like `tuned`. For 72 kb/s, use `--mumble tuned-72k --brmble brmble-72k-10ms`. There are no limits for that, so it is only reported. What Brmble says it sent is compared with its name.
- **Brmble plays and records through PulseAudio,** as Mumble does, with the backend of `brmble-device` that exists only for this.
- **A client that fails is a result.** Its recording keeps its scores and events, and the report names it per combination and is no `pass`. Only trouble of the rig or the machine makes a recording invalid.
- **All numbers of a table come from the same texts.** A text that misses one of the combinations is named and left out. The delay of recordings that were made alone has its own table. So has their load, because a computer that makes one recording at a time is calmer.
- **How many side by side** depends on the computer. A session with more than 10% refused recordings is no use. Measured with 16 threads: at most three at once came to 35 to 50% CPU, where 50% is the limit, and 2 of 62 were refused. The rig takes fewer when the computer is busy. New recordings keep how many really started together (`together` in `run.json`), and the report shows that. For older ones it says "at most".
- **Only the calibration speakers.** The others stay unused until the owner decides about the rehearsal.
- **`out/brmble/<commit>/build.json`** says which program that folder has. If the program or the commit is another one, nothing is recorded.
- **Brmble may not change the level.** Over all texts it may be at most 1 dB softer or louder than what should come out, with the whole 95% interval, or the comparison fails. The owner agreed to that on 2026-12-28. When Mumble talks, what should come out is Mumble to Mumble with the same speech. When Brmble talks, it is what Opus alone makes of the microphone. The five pieces that differ most stand next to it, because a mean can hide a loss in a few of them. The 1 dB was set when it was known that Brmble passes it.
- **If nobody can say it, the outcome is "unknown" and not "pass"** (exit code 2). That is so with too few speakers for an interval, and when Mumble gave no output for even one text, because the demand is about all of them. If Brmble gave no output, it fails.
- **Softer than Mumble is no fault.** Mumble always makes speech louder, and Brmble has no volume control until milestone 6. The report says how much it is, right below the first table. The scores do not show it: every clip is brought to one level first.
- **Next to the quality stands the delay**, because a longer buffer buys quality in a bad network.
- **The recordings hide a part of the delay.** The virtual device makes a block of sound at once and gives it to the microphone before it sounds (`process_render` in `module-null-sink.c` of PulseAudio 17). The report adds the block to every delay. In this rig that is 0.5 ms for everybody, and it is measured in every recording (see "The rig").

  Older recordings do not have that number. There the client that listens decided how long a block was, because microphone and loudspeaker share one device: 0.5 ms with tuned Mumble, and 10 ms with Brmble and with default Mumble. That follows from the latency of the device after each of 160 recordings, which was at most 0.48 and 9.98 ms (*inferred*). For those the report needs 40 recordings of each listener. With 10 of these 80, the largest latency is 1 ms or more too small in 38% of the draws (*computed*). With fewer, the report shows only the delay in the recording and says that the block is unknown. One check fits: from Brmble to Brmble the recordings show 13.1 ms, so 23.1 ms with the block, and Brmble itself counts 23.1 ms. That is 10 ms for the packet, 2.5 ms look-ahead of Opus, 0.1 ms of work, 5.5 ms of waiting for the next round and 5.0 ms until it is heard (medians). Without the correction a Brmble that listens looks 9.5 ms faster than it is. The next rig gives every client the same block.
- **A part of the disturbances can come from the rig and not from a client.** In 30 calls from Brmble to Brmble, 30 of 43 holes in the loudspeaker had no cause that can be named, and in 6 more the whole container seemed to stand still for a moment. The audio thread was woken late while no thread waited for a processor, probably because the virtual machine under Docker got none (*inferred*, see [the README of brmble-device](../crates/brmble-device/README.md#pulseaudio-for-the-test-rig)). Whether Mumble has as many was not measured this way. Neither client may be blamed for a single short hole.
- **`Devices of Brmble that reported a dropout`** counts what Brmble itself noticed at PulseAudio. Mumble has no such count.

### Brmble of 2026-12-29, with the frozen instrument

**The plan, written and committed before the first recording:**

- **What is compared:** Brmble of commit `f3ff779` with tuned Mumble, in the four combinations of talker and listener. Brmble sends 40 kb/s in packets of 10 ms, as tuned Mumble does. All its other options are the default: no noise suppression, no automatic volume and no copies of packets. Two things differ from what a user gets without choosing: the default is 72 kb/s, and voice activation. The frozen instrument has limits for 40 kb/s only, and always lets Brmble send continuously.
- **With what:** the instrument of commit `38dc912`, with its limits unchanged. That is the one of the second rehearsal, which did not pass. So it is **not proven**.
- **On which speech:** only the ten calibration speakers. The limits come from them too.
- **How many recordings:** 120 for quality and level, which are 3 texts of each speaker in each combination, three at a time. Then 40 for the delay, which are 1 text of each speaker in each combination, one at a time.
- **What is reported, whatever it is:** ViSQOL, PLCMOS, delay and level of each combination, with the difference from Mumble to Mumble and its 95% interval. Also all events, failed clients, refused recordings and the outcome of the command, and in plain words everything in which Brmble is worse.
- **Once.** It is not repeated because of a result. A recording that the machine spoilt is repeated by the rule that all recordings have, at most three tries, and a session with more than 10% of them says nothing.
- **What it can say at most:** how far Brmble and tuned Mumble differ in this simulator, on this speech. Not that Brmble is as good as Mumble, and nothing about the delay on Windows.

**The outcome** (*measured* on 2026-12-29, once): 160 valid recordings, no client failed. One recording from Brmble to Brmble was refused and made again, because the computer was 50.4% busy where 50% is the limit. The command ended with "pass". That only means that Brmble does not change the level by more than 1 dB. **It is no verdict about the quality.**

What may be said with it: in our simulator, without real sound devices, on 30 texts of ten speakers that also set the limits, Brmble differs from tuned Mumble as in this table. **The instrument is not proven,** and in the way Brmble sends it misses about 3% of the pieces with five swapped packets. In brackets the 95% interval of the difference from Mumble to Mumble.

| Talker to listener | ViSQOL | Difference | PLCMOS | Difference | Speech gets louder by | Difference |
|---|---|---|---|---|---|---|
| Mumble to Mumble | 4.03 | - | 3.89 | - | +5.4 dB | - |
| Mumble to Brmble | 4.03 | -0.00 (-0.02 to +0.02) | 3.90 | +0.00 (-0.03 to +0.04) | +5.4 dB | -0.0 dB (-0.1 to +0.1) |
| Brmble to Mumble | 4.50 | +0.46 (+0.36 to +0.56) | 4.22 | +0.33 (+0.28 to +0.40) | +0.1 dB | -5.3 dB (-5.7 to -5.0) |
| Brmble to Brmble | 4.49 | +0.46 (+0.36 to +0.54) | 4.17 | +0.27 (+0.23 to +0.33) | +0.1 dB | -5.3 dB (-5.7 to -5.0) |

The delay, from the ten recordings of each combination that were made one at a time, with the lowest and the highest recording. The difference is that of the means, with its 95% interval. In the other 30 of each, three at a time, the differences of the means are the same to within 1 ms. The medians themselves differ more: Brmble to Mumble has 48.0 ms there.

| Talker to listener | Median delay | Difference from Mumble to Mumble |
|---|---|---|
| Mumble to Mumble | 63.0 ms (59.0 to 67.0) | - |
| Mumble to Brmble | 34.6 ms (34.1 to 34.6) | -28.3 ms (-29.9 to -26.7) |
| Brmble to Mumble | 50.0 ms (44.0 to 53.0) | -13.4 ms (-16.0 to -10.9) |
| Brmble to Brmble | 20.6 ms (20.1 to 21.5) | -42.2 ms (-43.9 to -40.5) |

**Where Brmble is better:**

- **The delay,** in all three combinations. This is PulseAudio in a container, and says nothing about Windows.
- **The scores when Brmble talks.** That is hardly its merit. Of the +0.46 ViSQOL, 0.29 is what Mumble does to the voice itself and 0.16 the mode of Opus. What Brmble adds is 0.01 (-0.01 to +0.02). For PLCMOS that is 0.08, 0.20 and 0.06 (+0.03 to +0.09) of 0.33.
- **Peaks cut off at full scale:** Mumble to Mumble has 4, and the others have none.

**Where there is no clear difference:** the scores when Brmble listens to Mumble.

**Where Brmble is worse:**

- **A Brmble talker is 5.3 dB softer.** Its automatic volume is off by default. The scores do not show this, because every clip is brought to one level first.
- **A listening Brmble is less steady when three recordings run at a time.** It holds only a few milliseconds of sound, so it has to change its delay when packets or its own thread come late. Mumble holds more, and hardly shows this (the reason is *inferred*).

| What was found | Listener is Mumble, one at a time | Listener is Brmble, one at a time | Listener is Mumble, three at a time | Listener is Brmble, three at a time |
|---|---|---|---|---|
| Recordings | 20 | 20 | 60 | 60 |
| Mismatches, small changes followed | 0 | 2 | 3 | **138**, in 30 recordings |
| Mismatches, small changes not followed | 0 | 56 | 15 | **2138** |
| Clicks (discontinuities) | 0 | 0 | 4 | **15** |
| Jumps of the delay | 0 | 0 | 0 | **6** |
| Gaps | 0 | 0 | 0 | 0 |
| Loudspeaker of the listener reports a dropout | not counted by Mumble | 1 recording | not counted by Mumble | **14 recordings** |
| Loudspeaker of a talking Brmble reports a dropout | 0 of 10 recordings | 0 of 10 | 4 of 30 | 4 of 30 |
| Frames of 10 ms that the listener filled in | not counted by Mumble | 0 | not counted by Mumble | 12, in 11 recordings |

- **It comes with several recordings at a time, not with the text** (*measured*). That the load of the computer causes it is *inferred*. The ten texts that were recorded both ways have 2 mismatches one at a time and 41 three at a time, with a listening Brmble. The computer was 23 to 28% busy with one recording and 40 to 50% with three. The log of Brmble shows it too: 0 to 3 changes of speed in a call when it was alone, and up to 11 with three at a time.
- **Devices of Brmble that reported a dropout themselves, by combination:** 3 from Mumble to Brmble, all at the listener. 4 from Brmble to Mumble, all at the talker. 16 from Brmble to Brmble: 12 at the listener and 4 at the talker. The loudspeaker of the talker is not recorded. No microphone reported one.
- **The scores do not show it.** For those ten texts they are the same both ways to within 0.02. Whether people hear it is not known.
- **It is not known if this got worse in newer versions.** The series of 26 recordings below, with the same small blocks, was made one at a time only. The first results, with several at a time, had blocks of 10 ms and a less busy computer.
- **Nor is it known on a real sound device.** Here Brmble plays in rounds of 1 ms, because the virtual device asks for small blocks.
- **Outside the ranges of Mumble:** the drift in 7 of 30 recordings from Mumble to Brmble and in 13 of 30 from Brmble to Brmble, at most 210 millionths. The changes of the delay probably cause this (*inferred*). Sound above the voice band in 2, 1 and 4 of 30, in the order of the table. The cause of that was not looked for.

**Brmble beside Opus alone looks much worse than before.** In a good network, Brmble to Brmble should give exactly what Opus alone makes of the same speech. Now 48,213 of 82,801 packets with sound (58.2%) differ from it by more than -30 dB. In the first 40 recordings that was 0.9%. More than -10 dB, as a lost or changed packet does, is 31,964 now and was 3 then. (The report itself says 31,895. It counts a text only once if both sessions have it.)

Most of that comes from the way of measuring. `bare.py` lays the whole recording beside Opus with one delay, so after a change of delay everything counts as different. So it was measured once more with a delay that follows. Each packet got its delay only from the packets beside it, so a damaged packet cannot hide itself (*measured* afterwards on the same recordings; not a part of the harness):

| Brmble to Brmble | Over -30 dB, one delay | Over -10 dB, one delay | Over -30 dB, delay follows | Over -10 dB, delay follows |
|---|---|---|---|---|
| One at a time, 10 recordings | 13.9% (0.4 to 51.5% per recording) | 0.3% | 1.2% | 5 packets (0.02%) |
| Three at a time, 30 recordings | 73.8% (28 to 99%) | 52% (464 to 2,020 packets per recording) | **19.9%** | **1,106 packets (1.8%)** |

- **What it says:** most of the speech is what Opus makes of it, only a little earlier or later. But with three at a time not everything is explained.
- **Where the rest is:** in four of those recordings 362 of the 363 packets over -10 dB lie within about 60 ms of a place where the delay moves. That is where Brmble plays faster or slower, or cuts or repeats sound. So the sound itself is changed there (*inferred*). A part can also be the measure, because a packet in which the delay moves has no single delay.
- **What it does not say:** whether anybody hears that. A small shift in time already gives a large difference in this measure. The scores are the same.
- **The first 40 recordings are no fair comparison:** the sound device had blocks of 10 ms for a listening Brmble then, and 0.5 ms now, and the computer was less busy.

**What follows from it:** the steadiness of a listening Brmble with several recordings at a time has to be looked at in the engine and its sound backend. The harness only shows that it is there.

### First results, at 40 kb/s in a good network

Measured on 2026-12-27 with commit `a9fce6138d19` of Brmble, on the ten calibration speakers: 30 texts for the scores and 10 for the delay, in each combination. None of the 160 recordings was refused and no client failed. **This is no verdict**, and the limits were not frozen yet. In brackets the 95% interval of the difference from Mumble to Mumble.

| Talker to listener | ViSQOL | Difference | PLCMOS | Difference | Delay | In the recording | Speech gets louder by |
|---|---|---|---|---|---|---|---|
| Mumble to Mumble | 4.03 | - | 3.89 | - | 67.5 ms | 67.0 ms | +5.4 dB |
| Mumble to Brmble | 4.03 | -0.00 (-0.01 to +0.01) | 3.91 | +0.02 (-0.01 to +0.06) | 37.1 ms | 27.1 ms | +5.4 dB |
| Brmble to Mumble | 4.49 | +0.46 (+0.36 to +0.55) | 4.21 | +0.32 (+0.25 to +0.40) | 53.5 ms | 53.0 ms | +0.1 dB |
| Brmble to Brmble | 4.49 | +0.46 (+0.37 to +0.55) | 4.17 | +0.28 (+0.22 to +0.35) | 23.1 ms | 13.1 ms | +0.1 dB |

Whoever passes this table on, passes this on too:

1. **The better scores are not all merit.** The same speech also went through Opus alone, without a client. That splits the difference between Brmble and Mumble as the talker into steps that add up:

   | Step | ViSQOL | PLCMOS |
   |---|---|---|
   | What Mumble does to the voice, apart from Opus | +0.30 (+0.23 to +0.36) | +0.09 (+0.05 to +0.13) |
   | The mode of Opus | +0.16 (+0.12 to +0.21) | +0.17 (+0.14 to +0.22) |
   | What Brmble does, apart from Opus | -0.00 (-0.02 to +0.01) | +0.05 (+0.02 to +0.09) |
   | Together | +0.46 (+0.36 to +0.55) | +0.32 (+0.25 to +0.40) |

   At 40 kb/s Mumble uses another mode of Opus than Brmble, with as many bytes. The scores punish every change to the voice, also one that people like. Mumble always makes speech louder, and Brmble does nothing to the voice until milestone 6. So what comes from the first step may go away then.

   **On ten texts, Mumble's volume control explains the first step in ViSQOL, and about half of it in PLCMOS.** Those numbers do not come from the rig, but from Mumble's own code for it in front of Opus alone, without a client: one text of each speaker, with 40 clips together. The code is `3rdparty/speexdsp/libspeexdsp/preprocess.c` from the release of Mumble 1.5.939, set up as `AudioInput.cpp` does with the settings `tuned`: at most 29 dB louder, 12 dB per second up and 60 dB per second down, no noise suppression (*read* in the source). Opus has 40 kb/s, packets of 10 ms and the mode that Mumble takes. None of this code is in this repository. (Another part of speexdsp is, the jitter buffer in `crates/brmble-testkit`.)

   All of it against Opus alone on the same ten texts, measured, with the 95% interval:

   | | ViSQOL | PLCMOS | Gain |
   |---|---|---|---|
   | The volume control as Mumble sets it, in front of Opus | -0.28 (-0.37 to -0.21) | -0.05 (-0.09 to -0.01) | +4.7 dB |
   | Official Mumble in the rig | -0.29 (-0.38 to -0.21) | -0.09 (-0.13 to -0.04) | +4.8 dB |
   | The volume control, but at most 0 dB louder | -0.13 (-0.18 to -0.08) | +0.04 (+0.00 to +0.08) | -0.3 dB |
   | Mumble in the rig that may not make speech louder (`--explain`) | -0.12 (-0.17 to -0.07) | +0.03 (-0.04 to +0.07) | -0.3 dB |
   | The same part of Speex with the volume control off. Mumble has no such setting | +0.01 (-0.01 to +0.04) | +0.04 (+0.00 to +0.08) | -0.2 dB |

   Between official Mumble in the rig and its volume control alone, -0.01 (-0.03 to +0.01) is left in ViSQOL and -0.04 (-0.06 to +0.01) in PLCMOS. So in PLCMOS something else may play a part, but that is not shown. That it is the same for all 30 texts of the table above is *inferred*.

   In ViSQOL a bit more than half comes from making speech louder. The rest comes from going up and down with it: also when it may not make speech louder, it makes loud speech up to 9 dB softer and comes back.
2. **The delay is corrected for what the virtual device hides** (*inferred*, see above): 0.5 ms with Mumble as the listener and 10 ms with Brmble. Whoever takes the numbers from the recordings themselves makes a listening Brmble 9.5 ms too fast. Real sound devices add their own delay.

   **The delays of this series can be up to 10 ms off for another reason.** It was found afterwards, with a rig that keeps every block at 0.5 ms: in 30 new recordings tuned Mumble to itself has any delay from 57.5 to 67.0 ms, with a median of 63.5, and it stays the same within a recording (*measured*). Mumble works in steps of 10 ms, and it depends on the start how the steps of the two clients lie (*inferred*). This rig started them nearly always in the same way: 29 of 30 older recordings had 67 ms and one had 57. So its small spread says nothing about the delay of another start. That can go for Brmble as well. The next series shows it.
3. **With Brmble as the talker, speech is 5.3 dB softer** than with Mumble. The scores do not show it.

**Clicks.** The detector found 5 clicks from Mumble to Brmble, at 4 texts, and 1 from Mumble to Mumble. All 6 are at a place where the volume control of Mumble drove the voice to full scale and one or two samples were cut off. There were 8 such places with Brmble as the listener and 4 with Mumble, in 40 recordings each. The difference per recording is +0.1 (-0.2 to +0.4), so it is not shown that one of them has more. Speech from Brmble has none.

**Mismatches.** Brmble to Brmble has 6, at 4 texts. At those moments the recording is the same as Opus alone, once the packets start at the same place in the text. So the detector reacts to Opus. See [document 03, section 8.4](../docs/research/03-automated-audio-testing.md), question D.

### What is expected of the next two series

Written before they were recorded, so that they can prove the explanation wrong.

| Series | Expected if the explanation is right | The explanation is wrong or not complete if |
|---|---|---|
| Mumble without its volume control as the talker, 10 texts at 40 kb/s | Its gain is about 0 dB instead of about 5. ViSQOL rises by 0.2 to 0.3 | ViSQOL rises by less than 0.15: then something else in Mumble does it. If the gain is not about 0 dB, Mumble does not obey and the series says nothing |
| The same | No sample at full scale, not even in the test tones, where Mumble now has more than 100 places in every recording. Clicks prove nothing here: with 1 in 40 recordings, none in 10 is normal anyway | Full scale is still reached |
| 72 kb/s, 30 texts, both in the same mode of Opus | A Brmble talker leads by about 0.30 in ViSQOL instead of 0.46 | The lead is above 0.40 or below 0.20 |
| The same | Mumble has 4 ms less look-ahead. So its delay to itself falls from 67 to about 63 ms, and a Brmble talker wins about 10 ms instead of 14 | Mumble does not get about 4 ms faster |

What the first series showed:

- **As expected:** Mumble obeyed. Speech got -0.3 dB louder instead of +4.8.
- **Less than expected:** ViSQOL rose by 0.16, not by 0.2 to 0.3. The setting only forbids making speech louder, and the volume control still makes it softer and back. With all of it off, in front of Opus alone, nothing of the difference in ViSQOL is left (the table above).
- **Not as expected:** the test tones still reach full scale. That was a bad test: Opus alone makes these tones about 5 dB louder, so they say nothing about the volume control.

The step "The mode of Opus" is 0 at 72 kb/s by definition, because both get the same setting. That is no test.

### What is expected of the series with small blocks

Written before it was recorded. Every client now finds virtual devices with blocks of 0.5 ms (see "The rig"), and the same Brmble is recorded again, so that only the rig is another one.

| Measure | Expected if the correction of the delay is right | It is wrong if |
|---|---|---|
| Delay in the recordings with Brmble as the listener | About 10 ms more than before: 37 ms from Mumble, and 23 ms from Brmble, which is what Brmble counts itself | It is more than 1 ms away from that |
| Delay with Mumble as the listener | As before: 67 ms from Mumble, 53 ms from Brmble | It moves by more than 1 ms |
| Scores | As before, within 0.03 in ViSQOL | They move more: then the blocks did something to the sound |
| Dropouts that Brmble notices | None, also with four recordings side by side | There are any: then the small blocks are too much for this computer |

**What came of it so far** (*measured* with commit `a9fce6138d19` of Brmble, before the series was recorded):

- **Wrong for Mumble as the listener.** In 30 new recordings tuned Mumble to itself has any delay from 57.5 to 67.0 ms, with a median of 63.5, and not 67. The default settings give 97.0 to 106.0 ms, median 101.0, where the old rig always gave 106.5. Within a recording the delay stays the same, except in 3 of the 30 with the default settings. So the old rig nearly always showed one case out of many.
- **Brmble to Brmble** had 24.2 ms in the one recording that there is. That is 1.2 ms more than expected, and one recording decides nothing. It also had 24 mismatches, in the seconds in which its delay moved by less than 1 ms. The detector does not follow such a small change, so it compares the sound with speech that lies beside it. If it follows them, all 24 are gone (*measured*, see "Mismatches are counted in two ways").
- **The small blocks are kept:** 0.5 ms on both devices, before and after each of 60 valid recordings with three side by side. The processor load was 35 to 50%, and 2 of 62 attempts were refused.

**So the delay needs many starts, and not a few texts.** How the steps of 10 ms of the two clients lie is decided when they start. The second client connects 17 to 155 ms after the first with the tuned settings, and -658 to +128 ms with the default ones (*measured*). That is much more than one step, so the starts are random enough by themselves. The median delays of the 30 recordings agree: an even spread over 10 ms cannot be ruled out (Kuiper's test, 0.35 for the tuned settings and 0.77 for the default ones). The report tests that every time. The delays come from the 30 recordings per combination of the quality series, if a check shows that recordings side by side are not slower. With 30 the mean is known to about 1 ms and a difference to about 1.5 ms (*computed*, 95%).

Starting the clients on an even grid was tried and dropped. PulseAudio started both devices at the chosen distance to within 0.1 ms. Whether the delay follows that distance is not decided: of eight recordings on a busy computer only one was valid. Distance 0 gave 66.5, 66.9 and 67.0 ms and once 127.9, and distance 5 gave 62.0 and 76.2.

**Expected of the next series,** with commit `9336e64d9ca7` of Brmble. It asks PulseAudio for shorter rounds and knows how long they are. Written before it was recorded. The delays are those in the recordings.

| Combination | Expected | Why |
|---|---|---|
| Brmble to Brmble | 19 to 20 ms, and nearly the same at every start. It is not as expected outside 18 to 21 ms, or if two starts are more than 2 ms apart | It was 13.1 ms in the old rig, which hid 9.5 ms. The shorter rounds save about 4 (*inferred*) |
| Mumble to Brmble | About 32 ms, and nearly the same at every start | 27.1 ms, and the same two changes. The steps that decide lie in a listening Mumble (*inferred*) |
| Brmble to Mumble | Any delay from 43 to 53 ms, mean about 48 | 53.0 ms was the highest case of a listening Mumble |
| Mumble to Mumble | Any delay from 57 to 67 ms, mean about 62.5 | As in the new calibration |
| "Until it is heard", which Brmble reports itself | About 5 ms instead of 10.85 | One round of 10 ms less, and one of 1 ms more (*inferred*). Short starts without a recording had 4.5 ms, and 5.4 and 7.7 on a busy computer (*measured*) |
| Mismatches of Brmble to Brmble, 24 before | At most half as many, and those in the seconds in which Brmble changes its speed. They do not come from that if they are elsewhere, or if there are as many as before | A guess: Brmble corrected for rounds that it did not know, and now it knows them. It still changes its speed often |
| Dropouts that Brmble reports | None. In four short starts without a recording there were none at 48% processor load, some at 71 and 75%, and 41 in the first one, of which the load was not noted (*measured*) | A recording above 50% is invalid anyway |

The order: five times the same text from Brmble to Brmble, alone. If a delay or a dropout is not as expected, it stops there. Mismatches are counted in two ways, as the detector does it now and with small changes of the delay followed. It also stops if those that are left in the second way fall together with the changes of speed, or are more than 12 per recording. Then six times the same text with three side by side, which may move the median by at most 1 ms. Then five texts in every combination alone, and then the 30 texts with three side by side.

**The first five, and side by side** (*measured* with commit `9336e64d9ca7` of Brmble):

| Brmble to Brmble, the same text, alone | 1 | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|
| Median delay in the recording | 19.56 ms | 20.06 ms | 20.06 ms | 19.56 ms | 19.66 ms |
| Mismatches, small changes not followed | 0 | 0 | 0 | 1 | 32 |
| Mismatches, small changes followed | 0 | 0 | 0 | 0 | 0 |
| "Until it is heard", mean | 4.47 ms | 4.47 ms | 4.47 ms | 4.47 ms | 4.47 ms |

- **As expected:** the delay, "until it is heard", and no dropouts. Not one of the 33 mismatches is left when small changes are followed.
- **Not as expected:** without following them, one recording has more mismatches than the 24 of before, and not at most half as many. So the shorter rounds did not take them away. None is left when small changes are followed, so they come from small moves of the delay.
- **Three side by side did not work on this computer.** All nine attempts were refused, with a processor load of 54 to 60% where 50% is the limit. One recording alone has 26 to 34%. In five of the nine, Brmble also reported one or two dropouts. That is the rig at 54 to 60% load with rounds of 1 ms. It says nothing about Mumble, and nothing about Brmble on a real sound device.
- **So the plan changed before the other recordings were made:** all of them were made one at a time, text by text, and the series ended at a time that was chosen beforehand.

**The four combinations.** What these numbers are about: 26 recordings of each combination, with 24 different texts of 10 speakers, on one PC, at 40 kb/s, against Mumble tuned for low latency, without any loss in the network, with commit `9336e64d9ca7` of Brmble (*measured*). They are 5 texts and 21 of the 30 of the quality series, all made one at a time. **This is no verdict**, and the limits were not frozen yet. In brackets the lowest and the highest recording, and for a difference its 95% interval.

| Talker to listener | Delay in the recording | Difference from Mumble to Mumble |
|---|---|---|
| Mumble to Mumble | 63.4 ms (57.5 to 67.0) | - |
| Mumble to Brmble | 33.8 ms (33.6 to 34.1) | -29.5 (-30.3 to -28.7) |
| Brmble to Mumble | 47.8 ms (43.5 to 53.0) | -15.6 (-16.6 to -14.5) |
| Brmble to Brmble | 19.9 ms (19.6 to 20.2) | -43.5 (-44.2 to -42.6) |

The device adds 0.5 ms to every delay.

| Talker to listener | ViSQOL | Difference | PLCMOS | Difference | Speech gets louder by |
|---|---|---|---|---|---|
| Mumble to Mumble | 4.05 | - | 3.89 | - | +5.4 dB |
| Mumble to Brmble | 4.04 | -0.01 (-0.02 to +0.01) | 3.91 | +0.02 (-0.01 to +0.04) | +5.3 dB |
| Brmble to Mumble | 4.49 | +0.45 (+0.36 to +0.52) | 4.19 | +0.30 (+0.24 to +0.36) | +0.1 dB |
| Brmble to Brmble | 4.49 | +0.44 (+0.35 to +0.52) | 4.14 | +0.25 (+0.21 to +0.30) | +0.1 dB |

**The better scores are hardly merit of Brmble.** Where the difference of Brmble to Mumble comes from:

| Part of the difference | ViSQOL | PLCMOS |
|---|---|---|
| What Mumble does to the voice itself, such as making it louder | +0.30 (+0.22 to +0.36) | +0.09 (+0.05 to +0.13) |
| The mode of Opus | +0.15 (+0.11 to +0.20) | +0.17 (+0.14 to +0.21) |
| What Brmble does, apart from Opus | 0.00 (-0.01 to +0.01) | +0.04 (+0.01 to +0.08) |

**A Brmble talker is 5.3 dB softer, and that did not change these scores.** The harness brings every clip to one level before it is scored. As a check, Brmble was made 5.3 dB louder and Mumble 5.3 dB softer, in the same recordings with Mumble as the listener (*measured*, 104 clips each):

| Lead of Brmble as the talker | As recorded | Brmble 5.3 dB louder | Mumble 5.3 dB softer |
|---|---|---|---|
| ViSQOL, as the harness scores | +0.45 | +0.45 | +0.45 |
| PLCMOS, as the harness scores | +0.30 | +0.30 | +0.30 |
| ViSQOL, without one level first | +0.45 | +0.45 | +0.45 |
| PLCMOS, without one level first | **+0.25** | +0.29 | +0.30 |

So ViSQOL does not see the level at all. PLCMOS does: at the loudness that people really get, the lead of Brmble is 0.05 smaller. People hear the difference too, and no score says how much that matters to them.

- **As expected:** the delays of three combinations, and the scores, which are those of the first series.
- **Not as expected:** Mumble to Brmble has 1.8 ms more than the 32 ms. The expectation was probably too low: a Mumble talker takes 13.9 ms more than a Brmble talker here, and 14.0 ms in the first series (*inferred*).
- **It is not certain that every start of Mumble is equally likely.** An even spread over 10 ms would give a series like these 26 in 2.2% of the cases. In the 30 calibration recordings it could not be ruled out. If all of the 10 ms were against Brmble, 19.5 ms would be left of the difference from Mumble to Brmble, 33.5 ms from Brmble to Brmble, and 5.6 ms from Brmble to Mumble (*computed* from the means).
- **One fault of Brmble**, in Brmble to Brmble: one packet came too late, Brmble filled in 10 ms, and the delay was 2.25 ms higher for about 4 s. That is 1 late packet of 183,000 in the 52 recordings in which Brmble listens. By its own count the talker sent every packet within 1 ms. Whether the server or the listener held it up is not known, because nothing recorded the packets themselves.
- **Two clicks,** at the same place in one text, with Mumble as the talker and each of the two as the listener.

| Mismatches | Mumble to Mumble | Mumble to Brmble | Brmble to Mumble | Brmble to Brmble |
|---|---|---|---|---|
| Small changes not followed | 0 | 151 | 2 | 93 |
| Small changes followed | 0 | 0 | 2 | 3 |
| Cut or slide | 0 | 4 | 0 | 3 |

Judged again with the repaired detector and the limits as they are now. The five that are left when small changes are followed are explained [above](#mismatches-are-counted-in-two-ways).

One of 105 recordings was refused, from Mumble to Brmble: the sound server stood still for 33 ms, and the speech that was played had 3.5 ms too much in it. Two valid recordings have one dropout each, at the loudspeaker of the talker, which is not recorded.

**A newer Brmble has the same delay** (*measured* on 2026-12-27 with commit `6e86966a635e`, 25 recordings, none refused, no dropouts, one at a time):

| Talker to listener | Recordings | Delay in the recording |
|---|---|---|
| Mumble to Mumble | 5 texts | 64.3 ms (59.0 to 66.9) |
| Mumble to Brmble | 5 texts | 33.9 ms (33.6 to 34.1) |
| Brmble to Mumble | 5 texts | 49.4 ms (46.5 to 51.5) |
| Brmble to Brmble | 5 texts | 20.1 ms, all the same |
| Brmble to Brmble | One text 5 times | 19.7 to 20.2 ms |

Five recordings show that nothing broke. They are too few to call one build faster than the other. In the 20 recordings with a Brmble in them no detector found anything while small changes of the delay were followed.

A Brmble as the listener on a sound device that works in steps of 10 ms, such as many real ones, is **not measured** here. Then it may have such cases as well.

## The rig

One container with the Mumble server, two clients and PulseAudio with virtual devices. The clients are official Mumble, unless `compare` puts Brmble in the place of one or both. It uses no real sound device and has no network, only loopback: a client cannot contact anything outside and can reach no other server than its own. Containers are named `m0rig-*` and remove themselves.

**The virtual devices are loaded with `norewinds=1`.** When a stream has sound again after it ran empty, PulseAudio puts that sound in the place of silence that it made already. A real device plays it, but whoever records this one got the silence before, and misses the first milliseconds. Measured in the rig with numbered samples, five recordings each:

| | Missing at the start of a stream | Missing where it goes on after running empty |
|---|---|---|
| with `norewinds=1` | nothing | nothing (seen once) |
| without | 33 to 240 samples, up to 5 ms | 130 to 199 samples, 3 to 4 ms (seen three times) |

In the tests of the backend for Brmble it was 403 to 464 samples, 8 to 10 ms (*measured*, five starts). For one text from Mumble to Mumble, twice with and twice without, the detector found nothing missing at any of the 12 starts of speech, and the scores differed by about 0.01. Mumble probably never lets its stream run empty (*inferred*). So this is no advantage for Brmble: without it, a fault of the recording would count against it.

**Both virtual devices work in blocks of 0.5 ms, whoever listens.** Such a device makes a block of sound at once, and a recording gets it before it would sound. So the length of a block is missing from every delay. The stream that asks for the shortest block decides for all: tuned Mumble got 0.5 ms, and Brmble and the default settings 10 ms. That made a listening Brmble look 9.5 ms faster than it is. Now a stream without any sound keeps the blocks at 0.5 ms. Every recording notes the blocks before and after the speech. It is invalid if one of them was not 0.5 ms or is not known, or if such a stream stopped on the way. It costs more processor time: about 7% of a PC with 16 threads for each recording instead of 4%, so three run side by side here instead of six (*measured*).

Runs are invalid when the machine or the rig is at fault: more than 50% processor load on the host, a wake-up more than 20 ms late, a wrong version, an incomplete recording, or a server, display, PulseAudio or proxy that stopped. A bad result is never a reason to drop a run. A client that crashes or never connects is a bad result: the run is valid, the recording is silent, and `client-error.txt` says why. Only when the machine was above 50% during the start can nobody tell, and then the run is invalid. Runs wait until the machine is below 40%.

An existing recording is used again only if duration, network, proxy, image, settings and material are the same. The settings that each client really got are compared with the frozen ones.

Recordings can run side by side (`--parallel`). To compare delay, first check that it changes nothing: the report shows both apart.

The delay measured here is indicative. PulseAudio in a container is not Windows with WASAPI.

### Where the client comes from

The plan asks for 1.5.939 on both sides. Checked on 2026-12-26:

| Source | Result |
|---|---|
| Official server image `mumblevoip/mumble-server` | Has 1.5.939. Used for the server, pinned by digest |
| Official client for Linux | No binary for 1.5.939 |
| Mumble PPA, Debian snapshots | Stop at 1.3.4 and 1.5.857 |
| Arch, Alpine, Flathub, nix | Have 1.5.939, but as third-party builds that roll forward |
| **Official source archive** | **Used.** Pinned by SHA-256 and built without patches, on the same base image as the server |

Only options that do not touch audio are switched off (overlay, updater, plugins and so on, see [rig/Dockerfile](rig/Dockerfile)). Packages come from one snapshot date of the Ubuntu archive. The rig writes the reported versions with every run and refuses others. A local build is not the binary that Windows users run; the baseline on Windows remains a separate step.

The files in `rig/settings/` define the reference clients and are frozen. A test checks their hashes. Each file holds only the differences from Mumble's defaults; `rig/mkcfg.py` puts them on top of what an unattended client needs.

| File | Meaning |
|---|---|
| `default.json` | Mumble's defaults |
| `tuned.json` | Output delay 1, 10 ms packets, noise suppression off, 40 kb/s. This is "tuned Mumble" |
| `tuned-ns-on.json` | The same with noise suppression at its default |
| `tuned-72k.json` | The same as `tuned.json` at 72 kb/s, where Mumble uses the low-delay mode of Opus |

### Hook for a network proxy

`rig/run.sh` can route either client through another program. Nothing is routed by default.

| Variable | Meaning |
|---|---|
| `PROXY_CMD` | Started in the container before the clients. It must stay in the foreground: when it ends, the run is invalid |
| `PROXY_READY_PORT` | Wait until this TCP port answers |
| `CLIENT_A_PORT`, `CLIENT_B_PORT` | The port on 127.0.0.1 that the talker or the listener connects to. The server is on 64738 |
| `AUDIO_START_CMD` | Run at the moment the audio starts, for example to start a loss trace |

```sh
uv run harness record --seeds 1 --repeats 1 --env CLIENT_B_PORT=5000 PROXY_READY_PORT=5000 \
  "PROXY_CMD=python3 /rig/forward.py 5000 64738 30"
```

Other variables are refused, so nothing can replace the frozen settings. `rig/forward.py` only adds a fixed delay. It exists to test the hook.

## Speech material

Nothing here is in the repository. `harness fetch` downloads it to `data/` and checks every file by SHA-256.

| Set | Used | Licence, read at the source |
|---|---|---|
| [VCTK 0.92](https://datashare.ed.ac.uk/handle/10283/3443), microphone 2, 48 kHz | All 108 speakers with this microphone. 6501 files, 762 MB, and 7925 for the false alarms, 939 MB, of which 181 are in both. Only these are fetched from the 11 GB archive | CC BY 4.0. Veaux, Yamagishi, MacDonald, University of Edinburgh |
| [SLR83](https://www.openslr.org/83/), British and Irish English, 48 kHz | 101 speakers. 1347 files, 508 MB. Only with `harness fetch --slr83`, one file at a time, because that server refuses more | CC BY-SA 4.0. Demirsahin, Kjartansson, Gutkin, Rivera, Google |
| [PLC Challenge 2022](https://github.com/microsoft/PLC-Challenge) blind set references | 48 clips, 233 MB archive | The repository is MIT. Its paper calls the source a public domain podcast set (LibriVox). There is no separate statement for the audio |

Every speaker has one task:

| Split | Speakers | For |
|---|---|---|
| `calibration` | 10 | Limits, and all development |
| `evaluation` | 24 | The first rehearsal, on 2026-12-28. Since then the limits for whole pieces. Also part of `false_alarms` |
| `false_alarms` | 28 | Ten hours in which no sentence repeats: all speech of the evaluation speakers and of 4 of `rehearsal`. Only `harness false-alarms` may use it, and it gives totals |
| `rehearsal` | 10 | The second rehearsal, on 2026-12-29. That used them up: they can never prove anything again. All speakers that the other lists do not have. 43 to 49 sentences each, drawn on 2026-12-28 ([rule](../docs/research/03-automated-audio-testing.md), section 8.4, G) |
| `rehearsal-3`, `-4`, `-5` | 30 each | Meant for the next rehearsals, from SLR83. About 11 sentences each, drawn on 2026-12-29. Not used: that collection was dropped on 2026-12-30, and nobody has heard or measured them |
| `check` | 6 | From SLR83 too: whether that collection has something that disturbs a measure. That check failed on 2026-12-30, and they are used up |
| `check-2` | 5 | The second and last check of that collection, with those who were not used. Drawn on 2026-12-30, after the first had failed. It failed on the same day, and they are used up |
| `proof` | 64 | The self-test, and nothing else. Each has 40 sentences: 20 of the first draw and 20 of a second one, made on 2026-12-27 for 512 pieces instead of 128 ([rule](../docs/research/03-automated-audio-testing.md), section 8.4) |

## The final proof

The proof speakers can prove something only once, so there is one command for them, without options: `uv run harness proof`. It makes the 512 recordings and gives the verdict. [config/proof.json](config/proof.json) declares what it does: the plan, the speech and the limits by hash, how the faults are placed, and what counts as a pass. That was written before anybody saw a result.

**The limits were frozen on 2026-12-28,** in place of those of the day before. On 2026-12-29 one was added, `left_over_db`, and no other changed. They are frozen again after the count. `limits_sha256` is the hash of all of `limits.json`, the counted false alarms included. If one number in it changes, the command refuses.

**`uv run harness rehearsal` comes first,** once, on the ten speakers that are in no other list. It has the same lock, with its own declaration in [config/rehearsal.json](config/rehearsal.json): 120 recordings, 120 pieces for each profile, and 60 mixes of talkers. It proves nothing. It says whether the proof has a fair chance, by a rule that was fixed before it: [document 03, section 8.4, G](../docs/research/03-automated-audio-testing.md). Its three outcomes are "pass", "not passed" (the owner chooses) and "fail". What follows here holds for both.

**That rehearsal did not pass, and those ten speakers are used up.** So `harness rehearsal` goes on with the lists of the next collection, each with its own declaration, [rehearsal-3.json](config/rehearsal-3.json) to `rehearsal-5.json`. On 2026-12-29 the owner agreed to how it goes on ([document 03](../docs/research/03-automated-audio-testing.md), section 8.4, H): the detector for swapped packets gets a second one beside it, for the way Brmble sends only. Then come at most three rehearsals with new voices from another collection, each with 30 speakers and 4 pieces of each. A list only opens for a repaired and frozen instrument, and after two that did not pass the owner is asked again. A failure stays a failure, whatever its cause was. **Reviewed, and frozen on 2026-12-30:** [rehearsal-3.json](config/rehearsal-3.json) declares the limits and those of the check. The count of false alarms held. **The check of the collection failed on the same day,** on hum and on the level in recordings of Mumble ([outcome](../docs/research/03-automated-audio-testing.md), section 8.4, H). The owner then agreed to a repair and to one more check, with five other speakers. That departs from what was agreed before, and it says so in the same place. **The second check failed too, on 2026-12-30: one clipped event in one of 60 pieces, in the file itself. Everything else held. So SLR83 is dropped, as was agreed. None of its three rehearsals starts, and there is no third repair** ([outcome](../docs/research/03-automated-audio-testing.md), section 8.4, H). What comes in its place is not decided. What follows here is how it was arranged. The repair was reviewed and frozen on 2026-12-30: `rehearsal-3.json` declares the same limits as before, those of the second check and the new gates. The count of false alarms still holds, because no detector changed. In the other two lists and in `proof.json` `limits_sha256` is empty, so those do not start. **That check is given once.** Its start is in `check-2.json` before any of its sound is opened, and every verdict closes it, also a pass. When it is stopped without a verdict, it only goes on with the same recordings and the same instrument. Whoever puts that file back from git after a failure could give it again, as with every speech that is kept here: git is the record of that. A pass would have counted only for the instrument that it was made with. The command itself guards the order: it takes the next list only when `check-2.json` has a pass with this very instrument and no failure, when its declaration says what was `repaired` and how it was `reviewed`, never for an instrument that a rehearsal has judged, and the third after two failures only with an `owner_decision`.

**The proof starts only after a rehearsal that passed.** After "not passed" it needs what the owner decided, written as `owner_decision` in `proof.json`. After "fail" it never starts.

**And only with the instrument that was rehearsed.** Every attempt records one hash of all code of the harness (comments aside), the rig, `uv.lock` and the limits. The proof compares it with that of the rehearsal, and compares it again before the verdict. So also a change that only touches a table closes the way to the proof. That is strict on purpose: nobody has to argue about which change was harmless.

It starts only when no limit is listed under `not_final`, speech, limits and plan are the declared ones, the false alarms were counted with the present detectors, code included, and every file of the harness is committed. Before a verdict it checks that exactly the planned recordings, speakers, trials and gates are there.

`attempts` in the same file is the log. The start is written there before the first recording, and the verdict before anything is shown. Commit the file after each of them.

| What happens | Then |
|---|---|
| Pass or fail | Final. The command refuses from then on |
| The machine spoilt too many recordings (exit code 2) | The attempt is closed with the reason, and the next one makes new recordings |
| It was stopped, or something else is broken (exit code 2) | The attempt stays open. The next call goes on with the recordings that exist, and makes the ones that were stopped halfway again. The calculation starts anew |

**The whole path was tried once, on 2026-12-28, with the ten calibration speakers** in a throw-away copy: 60 recordings and 8 of the faults. It was killed during the first three recordings, started again, made those three again, and ended with a verdict in the log. That verdict was "fail", as it has to be: ten speakers cannot prove 95%. A third start was refused. The numbers of the real plan, with 64 speakers, are only tried in a test without audio.

Until there is a verdict, nothing else can open these speakers. The lock is where a sentence is read (`corpus.load_vctk`) and where a recording is taken apart (`trials.rig_case`), so it also holds for scripts outside the harness, such as `crates/brmble-testkit/compare/speech.py`. The speech of `false-alarms` has the same lock, and no result ever opens it. `harness analyse` does not know whose speech it gets: it opens any file. So do not use it on `out/proof` or `out/rehearsal-of-ten`. Every command that needs the corpus also checks the SHA-256 of all its files, these speakers included. That reads their bytes and measures nothing. After it they are a fixed regression set: a detector that is changed because of them needs new speakers for its proof. VCTK has none left.

**Only one at a time.** `proof.lock`, one such file for every rehearsal, and `false_alarms.lock` in the data folder exist while such a command runs, from reading its declaration until the result is written. After a crash the file stays, and the message says which file to delete.

## Tests

```sh
uv run pytest -n auto
```

These use synthetic signals and need no corpus and no docker. CI runs them on every pull request. They prove that each fault reaches its detector; how often faults are found in real speech is what the self-test measures.
