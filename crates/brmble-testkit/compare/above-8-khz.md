# Above 8 kHz: what is compared, and by which rule

**This is the second rule. It was written before any real number:** the scripts had only heard sound that was made up, and nobody had seen an L, S or T of speech. The owner agreed on 2026-12-28, before any real number. The README of this directory has the hash of this file and that of the first version, so a later change shows.

## Why there is a second rule

**The first one could never give an answer.** It took how far a single frame is off, without its sign, and averaged that. The level of noise in 20 ms goes up and down by itself, so noise in the place of other noise was "off" everywhere. Check 8 allowed 0.25 dB for that. The easiest case, steady white noise, gave this, so any sound would have ended in "undecided" [measured, made-up sound]:

| Band | L, first rule | S, first rule |
|---|---|---|
| 8-12 kHz | 0.58 dB | 1.33 dB |
| 12-16 kHz | 0.58 dB | 1.13 dB |
| 16-20 kHz | 0.56 dB | 0.87 dB |

**What changed:** L and S are now taken over blocks of 40 frames with their sign, so what goes up and down by chance cancels out. Checks 3, 4, 5, 8 and 9 and the order that ViSQOL has to find changed with it. The bands, the pieces, n, the frames that count, the speech, the losses and all margins of X34 and MX34 are the same.

**What that costs:**

- **It is easier to pass where X34 has more noise that was filled in.** That is what fewer bits do, so it is the point of the comparison. Such noise, minus an error of -15 dB as from a coder with enough bits, came out up to 0.6 dB lower in L and 1.1 dB lower in S than under the first rule. For steady noise it went from 0.4 and 1.0 dB to about 0, and for noise that comes and goes like speech from 0.9 and 1.4 to 0.3 [measured, made-up sound].
- **It hardly sees an error below 6 dB that changes direction within 0.4 s.** 2 dB up and down each 50 ms gave 1.9 dB, and now gives 0.03 to 0.19 [measured, made-up sound]. T still counts every frame that is more than 6 dB off.
- **The 40 is not from hearing.** It is what makes check 8 work on made-up noise.

L and S by the first rule are still in the report, without a say.

## The question

While copies are on, the voice goes at 33.6 kb/s in the place of 72. PLCMOS and our ViSQOL work at 16 kHz and hear nothing above 8 kHz. **Does somebody who listens to X34 get worse sound up there than with tuned Mumble, on the same losses?**

## Who chose what

- **A reader chose the first rule** who had seen no result of this and was told of none. The choices are used as they came.
- **Another reader chose the second.** That one got this page without the old number of the next point, the table above, and in words what checks 4 and 5 did on made-up sound. The choices are used as they came too, but for ViSQOL: there the reader only advised, and whoever passes the choices on decided.
- **The author knew one old number,** and so did whoever passed the choices on. It is in the README: from 8 to 12 kHz the signal is 0.6 dB below the error at 33.6 kb/s, and 6.9 dB above it at 72. The author expected from it that X34 fails on S at 3 to 5% loss. Neither of them weighed the choices again.
- **Compared with the first proposal the first rule got harder in two ways and easier in one.** Harder: a rule for frames that are far off, and one for the listener with Mumble. Easier: S looks at pieces as wide as the ear hears, and no longer at pieces of 500 Hz.

## What is compared

| | |
|---|---|
| **X34** | Our switch: 72 kb/s, and twice 33.6 while the server says that much gets lost. Our decoder and concealment |
| **MX34** | The packets of X34 for somebody with Mumble: its concealment, and no use of the copies |
| **M72** | What both are compared with: tuned Mumble, 72 kb/s, its concealment |
| **Losses** | A steady 3, 4 and 5% (N3-3, N3-4, N3-5), and N4, N5 and N6 |
| **Draws** | Those of the second exam: five of each, and three of N6. Only N3-3 is new, seeds 101 to 105 |
| **Speech** | That of the second exam: 111 clips, 12.3 minutes, ten calibration speakers |
| **The sound** | What the decoder gives, from the example `loud` that rule 11 used, with a new option that writes it to a file. Without playout |

- **N3-3 is where X34 can honestly lose.** Copies are on for about half of the time there, and little is lost.
- **Why the losses of the exam again:** X34 is frozen, so nobody can fit it to them. Of its sound above 8 kHz on them only the total loudness is known.
- **Why without playout:** every frame then lies exactly next to its original. It is good for M72, which loses more once playout is in it: 8.0% and not 6.4% on N4 [measured in the exam].

## What is measured

**The frames.** One each 10 ms, with a Hann window of 20 ms (960 samples) whose middle is the middle of the frame. Power is the sum of the squares of a Fourier transform of that window, at 48 kHz, so in steps of 50 Hz. There are no filters and nothing is resampled.

**The bands:** 8-12, 12-16 and 16-20 kHz. A step belongs to a band if it is at least the lower end and below the upper one.

**n, the noise.** The mean power in frames that were not sent, for each speaker and for each band and piece.

- *Sent* is what the test sends: from the first frame of 10 ms with a mean power of 3.2e-5 or more, which is -44.95 dBFS, until 200 ms after the last one. X34, MX34 and M72 send the same frames.
- Used are all frames inside the clips of that speaker that were not sent. Left out are those with 1 ms of exact zeros in the window or within 10 ms of it, because the pauses between sentences were added and have no noise.
- It is one n for a speaker and not for a clip, because the sentences were cut close and one clip can have too few such frames.
- A speaker with fewer than 100 of them gets the median n of the other speakers. That is printed. If all have fewer, nothing is judged.

**Which frames count:** those that were sent, inside the clips, where the original is at least 10 dB above n in that band. The original alone decides this, so all sides have the same frames.

**The three measures,** with P the power of what comes out and O that of the original:

| | What | Margin |
|---|---|---|
| **L** | How far the level of the band is off in a block: `abs(mean of d)`, with `d = 10 log10((P + n) / (O + n))` for each frame, with its sign | 0.5 dB |
| **S** | The same mean for each piece of the band, with n of that piece, and then the root of the mean of their squares | 0.5 dB |
| **T** | The share of single frames in which `abs(d)` is more than 6 dB | 1 percentage point |

**A block** is 40 frames. The frames that count of one speaker in one draw are put in order of time and cut into blocks. The last block takes what is left, so it has 40 to 79, and fewer than 40 in all are one block. In an average each block counts for as many frames as it has.

**The pieces of S** are about as wide as what the ear takes together: 1.1 kHz at 10 kHz, 1.5 at 14 and 2.0 at 18 [computed with the formula of Glasberg and Moore]. So 8-12 kHz has four of 1 kHz. 12-16 kHz has three, with borders at 13.35 and 14.65 kHz. 16-20 kHz has two of 2 kHz.

**n is in the formula on purpose.** A frame that is silent then counts for as much as the sound stood out above the noise, and not endlessly.

## The rule

For X34 minus M72 and for MX34 minus M72, in each band, on each of the six losses:

- **L and S:** the average over all frames is at most 0.5 dB more, with the upper end of the interval.
- **T:** at most 1 percentage point more, with the upper end of the interval.

That is 54 comparisons for each of the two listeners, and all have to hold. So chance makes a pass harder and never easier.

**How it is weighed.** Every frame counts the same, and a block for its frames. All draws of one kind of loss are added up, so a speaker with more speech counts for more. The interval is 95%, from 4,000 draws of ten whole speakers with seed 1, as in rule 11 of the exam.

**A band that the originals cannot fill is not judged:** if fewer than 8 speakers have at least 10 s (1,000 frames) that count. This is counted before anything with losses is looked at, and the outcome says it. In a band that is judged all speakers count, also those with less.

## Where the margins come from

| | What is known | Source |
|---|---|---|
| L | The best listeners notice 1 to 5 dB in the octaves of 8 and 16 kHz, with sung vowels. Half of the listeners need 5 to 6 dB in that of 8 kHz. Running speech makes them more sensitive than that, and I have no number for it | Monson and others 2011 and 2014, in [their review](https://www.frontiersin.org/journals/psychology/articles/10.3389/fpsyg.2014.00587/full), read |
| L | White noise that gets 0.41 dB louder is noticed half of the time. That is all of the noise at once, and one right after the other | [Miller 1947](https://pubs.aip.org/asa/jasa/article-abstract/19/4/609/763620/Sensitivity-to-Changes-in-the-Intensity-of-White), only the abstract |
| S | An average of 1 dB counts as "not heard" when the shape of the spectrum is stored, with less than 2% of the frames between 2 and 4 dB and none above that. That is for telephone speech up to 4 kHz, and for a smoother spectrum than ours | Paliwal and Atal 1993, as they say it themselves in [a later chapter](https://link.springer.com/chapter/10.1007/978-1-4615-3232-3_25), only its abstract. [Erkelens 2005](https://www.isca-archive.org/interspeech_2005/erkelens05_interspeech.pdf), read |
| Width | `24.7 (4.37 f + 1)` Hz, f in kHz | Glasberg and Moore 1990, as quoted in [a description of such a filter bank](https://notebookarchive.org/2018-10-10q8juk) |

- **0.5 dB is a judgement.** It is half of the smallest difference that was heard in the octave of 8 or of 16 kHz alone. It is not half of the smallest that was ever heard: for all of a white noise that is 0.41 dB.
- **All of these are about a steady difference against none,** and not about two sounds that are each wrong in their own way.
- **Why S is not finer than the ear.** Opus stores how loud each band is and spends its last bits on that. The standard says why: keeping the energy of a band matters to the ear, whatever happens to its shape ([RFC 6716](https://www.rfc-editor.org/rfc/rfc6716.html), 4.3.2). Above 8 kHz those bands are 1.6 to 4.4 kHz wide [read in the source of libopus]. A piece of 500 Hz in this window holds about ten independent values, so the level of plain noise in it goes up and down by 1.9 dB by itself. In 1 kHz that is 1.3 dB and in 2 kHz 1.0 [computed]. So fine pieces find a difference between two noises that sound the same.
- **1 percentage point and 6 dB** are a judgement as well. 6 dB is what rule 11 calls too loud.
- **These frequencies matter.** Speech that stops at 7 kHz in the place of 10.9 fell from about 8 to 5.5 of 10 points for naturalness (Moore and Tan 2003, in the same review). I found no margin that says how much of the detail there may change.

## Outcomes

- **Passed:** all comparisons in the bands that are judged hold, for both listeners. The outcome names what was not judged.
- **Not passed:** somewhere an average is above its margin. For the listener with Mumble this means the same as rule 5 of the exam: it is a no for the whole. Copies stay off, and the owner hears what they cost and what they bring.
- **Undecided:** no average is above its margin but an upper end is, or a check says so, or no band can be judged. That is no pass.

**It runs once.** Neither a no nor an undecided outcome is run again, and no margin moves. Only a job that broke down before it gave any number runs again, at most three times, and the outcome says how often. **A verdict only counts from the workflow `Above 8 kHz`;** one that was made by hand does not.

## Checks, before X34 is looked at

They use the original, speech without losses, and M72 and A72. A check prints "good" or "not good" and nothing else, because some of them have 33.6 kb/s in them. Only 8, 10 and 11 print numbers. Changes of a band are made on whole clips with a Fourier transform.

1. **The original against itself** gives exactly 0 in L, S and T.
2. **One band made 1 dB louder, and 1 dB softer:** L is 0.85 to 1.0 there, S is 0.6 to 1.0, and both are below 0.05 in the other bands. S may be lower because a piece can stand out less than the whole band.
3. **Everything above 8, 12 or 16 kHz taken away:** in each band above it L is at least 10 dB, S at least 6 dB and T at least 99%. In the band right above the cut T is at least 95%, because sound from below the cut leaks into it.
4. **S goes up with fewer bits.** In each band S at 24 kb/s is above S at 72, with the whole interval above 0. And at none of the steps 72, 48, 33.6 and 24 does it go down with the whole interval below 0.
5. **100 ms made silent in each 2 s,** at each of the 20 places in turn. The mean of the 20, divided by a twentieth of what silence everywhere gives, is 0.80 to 1.01 in L and S. A cut leaves some sound in the first and last frame of a piece, so it is below 1.
6. **The place in time.** Within 480 samples to both sides each clip fits its original best at a shift of 0. For 72 and 33.6 kb/s without loss, and for M72 and A72 with the losses of N4, seed 101. For X34 and MX34 the same is looked at before their numbers.
7. **`loud` still gives the same numbers as in the exam,** to the byte, each file on the make of processor that it was made on. See "The make of the processor" below.
8. **Other noise that sounds the same:** L and S are at most 0.25 dB in each band, and T at most 0.1%. That is half of the margin in L and S, so what nobody hears uses up at most half of it. Everything above 8 kHz is replaced by white noise, once with seed 1 and once with seed 2. In each piece of S it gets the power of the original, measured each 10 ms with the same window, but 5 ms away from the frames that are judged. Then the one of seed 2 is measured with that of seed 1 in the place of the original. The frames that count and n stay those of the real original. How far the one of seed 1 is from the real original is printed, without a say.
9. **Holes.** 20 ms made silent in each 200 ms, from 5 ms after the border of a frame, gives in each band at least 4 percentage points in T and 0.5 dB in L and S. If not, the measure does not see what happens in time.
10. **The number of frames,** for each band and speaker, is the same for X34, MX34, M72 and A72. Printed.
11. **What ten speakers can show.** Half of the width of the interval of M72 minus A72, for L, S and T, in each band on each loss. Printed, without the averages. Where that is more than the margin a pass is unlikely, and that is said before X34 is looked at. Nothing else changes by it.

**If one is not good:**

- **4 in a band:** S does not decide in that band, and the outcome names it.
- **8 for S:** S does not decide anywhere, and the outcome says so.
- **8 for L or T, or any other:** the outcome is undecided.
- S stays in the report in all of these.
- **What may be repaired is a script that does not do what this page says,** and nothing else. No band, window, margin, number of a check, speech or loss changes. Each repair is a commit that says which check was not good, and then all checks run again. Once an L, S or T of X34 or MX34 was printed there are no repairs any more.

## The make of the processor

**This was decided after check 7 was not good, and before any L, S or T of X34 or MX34 was seen.** It is no repair of a script but a change of this page. The first run of the checks, which ended on 2026-12-29, made all files of the exam on one machine. That can never be good.

- **Why.** The encoder of libopus uses two approximations of the processor, and AMD and Intel round them in different ways. The exam ran on machines of both makes: all of X34 and a part of M72 on AMD, all of A72 and the rest of M72 on Intel. So no single machine makes all 69 files again, not even with the program of the exam [measured, ten machines].
- **Check 7 makes each file on its own make.** [`results/exam-makes.json`](results/exam-makes.json) says which that is, and how it was found. It is only good if for all 69 the numbers are the same as in the exam, to the byte. Those are what the exam counted in each file and a hash of which frames are in it. The files themselves are not compared.
- **All that is compared is made on AMD:** X34, MX34, M72 and A72, in the checks and in the verdict. The reason is that GitHub gave AMD for seven of those ten machines, so it is the easiest to get. The verdict refuses another make before it computes anything, and a refusal does not count as a run.
- **GitHub picks the machine.** For each make at most twelve are asked for, one after the other. Without the right one the step was not run. That is never "good" and it is no outcome, so the step may be started again.
- **What had been seen by then** is what the first run printed: which checks were good, that only 8-12 kHz is judged, that ViSQOL may speak, the frames that count, noise next to the original, and the widths of check 11.

Everything else is as it was: no band, window, margin, number of a check, speech or loss changed.

## The second witness

ViSQOL for 48 kHz, which we never used before.

- **Its settings:** `visqol-python` 3.8.0, `mode="audio"`, the model that comes with it, and everything else as the package has it. That is 32 bands from 50 Hz to 24 kHz. The script checks the hash of the model. Clips at 48 kHz, cut as in `score.py` with 0.1 s around them, both brought to -26 dBFS of active level.
- **It may speak only if** without losses it puts 24 kb/s below 72 with the whole interval, none of the steps 72, 48, 33.6 and 24 goes up with the whole interval, and it takes off at least 0.10 for speech that stops at 8 kHz.
- **It cannot turn a no into a yes.** If X34 or MX34 is more than 0.10 below M72 with the whole interval on any of the six losses, a pass becomes undecided.
- If it may not speak, the report says so and the rule decides alone.
- Its scores are means over clips, with intervals over whole speakers, as in the exam.

## In the report, without a say

- **S in pieces of 500 Hz,** eight in each band.
- **L and S by the first rule:** the mean over single frames, without blocks and without the sign.
- A72 in the place of M72: what copies cost and bring against no copies.
- L and S apart for frames at 72, at 33.6, restored, concealed, and the first after a gap. These are of single frames, because a block has more than one kind.
- The same with the playout of both, on N4 and N5, each frame next to its own original by the delay in the log.
- All steps of 72, 48, 33.6 and 24 kb/s without loss, so that a difference in dB means something.

## What a pass does not show

- That nobody hears a difference. It says that the difference with tuned Mumble is small next to what is known to be heard in these bands.
- That nothing goes up and down quickly. See what the second rule costs, above.
- Other voices, music, or a microphone that is very different.
- How it sounds in a real Mumble client.
