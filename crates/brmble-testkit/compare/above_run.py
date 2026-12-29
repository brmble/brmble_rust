"""Runs what the page above-8-khz.md says, in two steps.

    python above_run.py HARNESS WORK speech   # once, on any make
    python above_run.py HARNESS WORK seven    # on Intel, before the checks
    python above_run.py HARNESS WORK checks
    python above_run.py HARNESS WORK verdict [CHECK...]

HARNESS is as for trial.sh, and WORK/traces has the losses from exam_traces.py. Python is that of the harness.

**The numbers of X34 and MX34 stay closed until the checks are done.** `checks` makes sound of those two on one
trace only, and looks at nothing of it but its place in time. `Run.sums` and `Run.scores` refuse them. The step prints
"good" or "not good" for each check, and the numbers that the page allows. It writes checks.json, with what it was made
with. `verdict` refuses without that file, or if anything is different now. If a check was not good it refuses
too, unless exactly those checks are named: that is for after somebody has looked whether the script does what the page
says. It prints nothing before all of its numbers are there, so if it breaks down nobody has seen one. After that it
never runs again in this folder, and nowhere once the outcome is in the repository. A verdict only counts from the
workflow "Above 8 kHz".

**The make of the processor matters,** see examples/make.rs and results/exam-makes.json. Everything that is compared is
made on AMD, so `checks` and `verdict` refuse any other before they compute anything. Check 7 also needs the files of
the exam that were made on Intel. `seven` makes those there, and writes WORK/seven.Intel.json for `checks`. All steps
take the speech that `speech` made. A sound file has the time in it at which it was made, so one that is made again is
another file, also with the same samples.

The sound is large and is deleted as soon as it was measured. WORK/numbers gets the
sums of A72 and M72 and of speech without losses, for `verdict`."""

import hashlib
import json
import os
import shutil
import subprocess
import sys
from itertools import product
from pathlib import Path

import above_checks
import exam
import numpy as np
import soundfile as sf
from above import (
    BANDS,
    BY_KIND,
    KINDS,
    MARGINS,
    MEASURES,
    SR,
    Original,
    Speech,
    average,
    decide,
    decides,
    difference,
    judged,
)
from above_visqol import Witness, against, may_speak, more
from score import read_log
from tables import table

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CLOSED = ["X34", "MX34"]
OPEN = ["M72", "A72"]
SEEDS = range(101, 106)
# How many draws there are of each loss. The first four have a trace for each, the others go on in the same one.
LOSSES = {"N3-3": 5, "N3-4": 5, "N3-5": 5, "N4": 5, "N5": 5, "N6": 3}
FIRST = "N4-101"
# The speech of the exam: its hash, its length and what to leave out. Only a test takes other speech.
SPEECH = "9fd9179cba0322720a633038787fbdaa5d1e65cbdf52b9305320c46e9a55fc32", "840", "190"
# Where the outcome goes in the repository, as verdict.json was.
OUTCOME = "above-8-khz.json"
# Whose playout is in the report. brmble-sim asks for sound each 10 ms, and its log rounds times to 0.1 ms.
PLAYED = ["X34", "M72"]
CALLBACK, ROUNDING = 0.01, 0.0002
# What all sides are made on, and the makes that the exam was made on.
MAKE, MAKES = "AMD", ["AMD", "Intel"]
CHECKS = ["1", "2", "3", *(f"4 {band}" for band in BANDS), "5", "6", "7", "8 L", "8 S", "8 T", "9", "10", "11"]


def places(loss):
    """The trace and the call of each draw."""
    if loss in ("N5", "N6"):
        return [(loss, call) for call in range(LOSSES[loss])]
    return [(f"{loss}-{seed}", 0) for seed in SEEDS]


def digest(*paths):
    hashed = hashlib.sha256()
    for path in paths:
        hashed.update(hashlib.sha256(Path(path).read_bytes()).digest())
    return hashed.hexdigest()


def program(*names):
    ending = ".exe" if os.name == "nt" else ""
    return str(Path(os.environ.get("BIN", ROOT / "target" / "release"), *names)) + ending


def the_make(wanted):
    """That of this processor. It stops if that is not one of these, before anything is computed."""
    make = subprocess.check_output([program("examples", "make")], text=True).strip()
    if make not in wanted:
        sys.exit(f"this has to run on {' or '.join(wanted)} and not on {make}, and nothing was computed")
    return make


def get_speech(harness, work):
    """Makes the speech if it is not there, and stops if it is other speech."""
    expected, seconds, skip = SPEECH
    source = os.environ.get("HARNESS_SOURCE", str(harness / "src"))
    options = ["calibration", seconds, str(work / "above-speech.wav"), expected, skip]
    subprocess.run([sys.executable, str(HERE / "speech.py"), *options], check=True,
                   env=os.environ | {"PYTHONPATH": source})


class Run:
    def __init__(self, harness, work, make):
        self.work, self.open, self.make = work, False, make
        self.loud, self.sim = [program("examples", "loud")], [program("brmble-sim")]
        for name in ("numbers", "frames"):
            (work / name).mkdir(exist_ok=True)
        self.made_with = {"code": self.code(), "programs": digest(self.loud[0], self.sim[0]), "make": make}
        self.speech_file = work / "above-speech.wav"
        # Only `speech` makes it. This stops if it is other speech.
        if not self.speech_file.exists():
            sys.exit("there is no speech, and `speech` makes it once for every machine")
        get_speech(harness, work)
        self.more_losses()
        traces = sorted((work / "traces").glob("*.json"))
        # Next to the sound is which speaker is where.
        speech = digest(self.speech_file, self.speech_file.with_suffix(".json"))
        self.made_with |= {"speech": speech, "traces": digest(*traces)}
        samples, rate = sf.read(self.speech_file)
        if rate != SR:
            sys.exit("the speech is not 48 kHz")
        self.clips = json.loads(self.speech_file.with_suffix(".json").read_text(encoding="utf-8"))["clips"]
        self.speech = Speech(samples, self.clips)
        self.witness = Witness(self.speech, int(os.environ.get("THREADS", 4)))

    def code(self):
        """What is in the repository, and nothing else may be there."""
        git = ["git", "-C", str(ROOT)]
        if subprocess.check_output([*git, "status", "--porcelain", "--", "crates", "harness", "Cargo.lock"]):
            sys.exit("there are changes that are not committed")
        trees = [*git, "rev-parse", "HEAD:crates", "HEAD:harness", "HEAD:Cargo.lock"]
        return hashlib.sha256(subprocess.check_output(trees)).hexdigest()

    def more_losses(self):
        """N3-3 is N3-5 with less loss, as N3-4 in exam_traces.py."""
        for seed in SEEDS:
            trace = json.loads((self.work / "traces" / f"N3-5-{seed}.json").read_text(encoding="utf-8"))
            [period] = trace["periods"]
            trace |= {"name": f"N3-3-{seed}", "description": "Random loss of 3%.", "periods": [period | {"loss": 0.03}]}
            path = self.work / "traces" / f"N3-3-{seed}.json"
            path.write_text(json.dumps(trace) + "\n", encoding="utf-8", newline="\n")

    def no_frames(self):
        """`rows` takes what is there, and that may be from another program."""
        for old in (self.work / "frames").iterdir():
            old.unlink()

    def rows(self, cell, trace, call=0, sound=None):
        """What `loud` says of each frame. It has levels, which the exam knew already, and none of the measures."""
        path = self.work / "frames" / f"{cell}.{trace}.{call}.json"
        if sound or not path.exists():
            command = [*self.loud, cell, str(self.speech_file), str(self.work / "traces" / f"{trace}.json"), str(path)]
            subprocess.run([*command, str(call), *([str(sound)] if sound else [])], check=True)
        return json.loads(path.read_text(encoding="utf-8"))

    def play(self, cell, trace, call=0):
        """What was heard, what comes out without any loss, and the rows. The file with the sound is deleted."""
        file = self.work / "sound.wav"
        rows = self.rows(cell, trace, call, file)
        both = sf.read(file, always_2d=True)[0].T
        file.unlink()
        return *both, rows

    def original(self, rows):
        return Original(self.speech, [row[0] for row in rows if row[4]])

    def closed(self, cell):
        if cell not in OPEN and not self.open:
            raise PermissionError(f"the numbers of {cell} are closed until the checks are done")

    def sums(self, cell, heard, rows):
        """Those of all frames, and those by kind of frame."""
        self.closed(cell)
        original = self.original(rows)
        return original.compare(heard), original.by_kind(heard, kinds(rows, len(self.speech.who)))

    def scores(self, cell, heard):
        self.closed(cell)
        return self.witness.scores(heard)

    def losses(self, cell):
        """For each loss the sums, all draws together, the same by kind of frame, and the scores."""
        sums, apart, scores = {}, {}, {}
        for loss in LOSSES:
            for trace, call in places(loss):
                heard, _, rows = self.play(cell, trace, call)
                whole, each = self.sums(cell, heard, rows)
                sums[loss], apart[loss] = sums.get(loss, 0) + whole, apart.get(loss, 0) + each
                # A72 is only in the report, and not for ViSQOL.
                if cell != "A72":
                    scores.setdefault(loss, []).append(self.scores(cell, heard))
        return sums, apart, scores


def kinds(rows, count):
    """The place in KINDS of each frame."""
    found = np.zeros(count, int)
    for number, kind, _, _, _, copies in rows:
        found[number] = {0: 3, 1: 4, 2: 2, 3: int(copies)}[kind]
    return found


def files_of_the_exam():
    """For each make which files were made on it, and for each file what the exam said about it. Every file has to be in
    the list of exactly one make."""
    known, table = (json.loads((HERE / "results" / name).read_text(encoding="utf-8"))
                    for name in ("exam.json", "exam-makes.json"))
    aside = {(about["cell"], about["trace"], about["draw"]): about for about in known["aside"]}
    files = {}
    for about in known["loud"]:
        cell, loss, draw = about["cell"], about["trace"], about["draw"]
        trace, call = (loss, draw) if loss in ("N5", "N6") else (f"{loss}-{101 + draw}", 0)
        files[f"{cell}.{trace}.{call}"] = (cell, trace, call), about, aside[cell, loss, draw]
    of_make = {make: table["files"][make] for make in MAKES}
    if not files or sorted(sum(of_make.values(), [])) != sorted(files):
        sys.exit("exam-makes.json does not have every file of the exam once")
    return of_make, files


def as_in_the_exam(run):
    """Check 7, on the files of the exam that `loud` made on this make: whether what the exam wrote down of each is the
    same. That is what it counted in the file and a hash of which frames there are, and not the file itself."""
    of_make, files = files_of_the_exam()
    same = {}
    for name in of_make[run.make]:
        (cell, trace, call), about, aside = files[name]
        loss, draw = about["trace"], about["draw"]
        rows = run.rows(cell, trace, call)
        new = {"cell": cell, "trace": loss, "draw": draw, "speakers": exam.counted(rows, run.clips),
               "frames": exam.frames_of(rows, run.clips),
               "finite": all(np.isfinite(level) for row in rows for level in row[3])}
        also = {"cell": cell, "trace": loss, "draw": draw, "behind": exam.behind(rows, run.clips)}
        if cell in ("A72", "X34"):
            on = {row[0] for row in run.rows("X34", trace, call) if row[5]}
            also["above 8 kHz"] = exam.above_8_khz(rows, on, run.clips)
        same[name] = json.dumps([new, also]) == json.dumps([about, aside])
    return same


def seven(run):
    """Check 7 on this make alone, for `checks` on the other. Which files are not the same is only in what it writes."""
    run.no_frames()
    found = {"made with": run.made_with, "same": as_in_the_exam(run)}
    path = run.work / f"seven.{run.make}.json"
    path.write_text(json.dumps(found, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(f"Check 7 on {run.make}:", "good" if all(found["same"].values()) else "not good")


def from_other_makes(run):
    """What `seven` found on the others. If that is not there check 7 was not run, and that is never good."""
    of_make, _ = files_of_the_exam()
    same = {}
    for make in MAKES:
        if make == run.make:
            continue
        try:
            found = json.loads((run.work / f"seven.{make}.json").read_text(encoding="utf-8"))
        except FileNotFoundError:
            sys.exit(f"check 7 was not run on {make}, so the checks are not run")
        if found["made with"] != run.made_with | {"make": make}:
            sys.exit(f"check 7 was run on {make} with something else")
        if sorted(found["same"]) != sorted(of_make[make]):
            sys.exit(f"check 7 was run on {make} with other files")
        same |= found["same"]
    return same


def stop_if_decided(run):
    if (run.work / "verdict.json").exists() or (HERE / "results" / OUTCOME).exists():
        sys.exit("there is a verdict already, and it runs once")


def checks(run):
    stop_if_decided(run)
    same = from_other_makes(run)
    path = run.work / "checks.json"
    path.unlink(missing_ok=True)
    run.no_frames()

    # First what does not depend on any loss.
    rows = run.rows("A72", FIRST)
    original = run.original(rows)
    bands = judged(original.frames())
    print("Judged:", ", ".join(bands) or "nothing", flush=True)
    for speaker, count, enough in zip(run.speech.speakers, original.noises, original.has_noise, strict=True):
        if not enough:
            print(f"{speaker} has {count} frames of noise and gets the median of the others")
    good = {"1": above_checks.check_1(original), "2": above_checks.check_2(original),
            "3": above_checks.check_3(original), "5": above_checks.check_5(original),
            "9": above_checks.check_9(original)}
    noise, next_to_original = above_checks.check_8(original)
    good |= {f"8 {name}": each for name, each in noise.items()}

    # Then speech without losses, which is the second channel of any trace.
    clean = {}
    for name, cell in {"72": "A72", "48": "A48", "33.6": "E34", "24": "A24"}.items():
        _, clean[name], _ = run.play(cell, FIRST)
    steps = [original.compare(sound) for sound in clean.values()]
    good |= {f"4 {band}": each for band, each in above_checks.check_4(steps).items()}
    # The place in time. This is all that is looked at of X34 and MX34.
    good["6"] = all(above_checks.check_6(run.speech, clean[name]) for name in ("72", "33.6"))
    for cell in [*OPEN, *CLOSED]:
        good["6"] &= above_checks.check_6(run.speech, run.play(cell, FIRST)[0])

    cut = above_checks.changed(run.speech, 8000, above_checks.TOP + 1, 0)
    scores = [run.witness.scores(sound) for sound in [*clean.values(), run.speech.sound, cut]]
    speaks = may_speak(scores[:4], scores[4], scores[5], run.clips)

    # One line for each number of frames that is another one.
    others = [[cell, loss, str(draw), speaker, band, str(new), str(count)]
              for cell in [*OPEN, *CLOSED] for loss in LOSSES for draw, place in enumerate(places(loss))
              for band, found, known in zip(BANDS, run.original(run.rows(cell, *place)).frames().tolist(),
                                            original.frames().tolist(), strict=True)
              for speaker, new, count in zip(run.speech.speakers, found, known, strict=True) if new != count]
    good["10"] = not others
    same |= as_in_the_exam(run)
    good["7"] = all(same.values())

    numbers = {cell: run.losses(cell) for cell in OPEN}
    widths = {}
    for loss in LOSSES:
        _, low, high = difference(numbers["M72"][0][loss], numbers["A72"][0][loss])
        widths[loss] = (high - low) / 2
    good["11"] = all(np.isfinite(width).all() for width in widths.values())

    kept = {cell: as_lists(*found) for cell, found in numbers.items()}
    kept["without loss"] = [each.tolist() for each in steps]
    (run.work / "numbers" / "open.json").write_text(json.dumps(kept), encoding="utf-8")

    for name in CHECKS:
        print(f"Check {name}: {'good' if good[name] else 'not good'}")
    print("ViSQOL", "may speak" if speaks else "may not speak")
    print("\nCheck 8, noise in the place of everything above 8 kHz next to the original. It has no say:")
    table(["Band", *MEASURES[:-1]], [[band, *(f"{value:.3f}" for value in each)]
                                     for band, each in zip(BANDS, next_to_original, strict=True)])
    print("\nCheck 10, frames that count:")
    table(["Speaker", *BANDS], [[speaker, *map(str, each)] for speaker, each in
                                zip(run.speech.speakers, original.frames().T.tolist(), strict=True)])
    if others:
        print("\nCheck 10, where it is another number:")
        table(["", "Loss", "Draw", "Speaker", "Band", "Frames", "And not"], others)
    print("\nCheck 11, half of the width of the interval of M72 minus A72. * is more than the margin:")
    names = list(MARGINS)
    table(["Loss", "Band", *names], [
        [loss, band, *(f"{width[row, place]:.3f}{'*' * int(width[row, place] > MARGINS[name])}"
                       for place, name in enumerate(names))]
        for loss, width in widths.items() for row, band in enumerate(BANDS)])
    not_good = [name for name in CHECKS if not good[name]]
    found = {"made with": run.made_with, "judged": bands, "not good": not_good, "speaks": bool(speaks),
             "other files in 7": sorted(name for name, is_same in same.items() if not is_same)}
    path.write_text(json.dumps(found, indent=1) + "\n", encoding="utf-8", newline="\n")


def as_lists(sums, apart, scores):
    """For a file."""
    sums, apart = ({loss: each.tolist() for loss, each in found.items()} for found in (sums, apart))
    return {"sums": sums, "by kind": apart, "scores": scores}


def verdict(run, accepted):
    stop_if_decided(run)
    path = run.work / "verdict.json"
    try:
        found = json.loads((run.work / "checks.json").read_text(encoding="utf-8"))
        kept = json.loads((run.work / "numbers" / "open.json").read_text(encoding="utf-8"))
    except FileNotFoundError:
        sys.exit("the checks were not done")
    if found["made with"] != run.made_with:
        sys.exit("the checks were done with something else")
    if sorted(accepted) != sorted(found["not good"]):
        sys.exit(f"not good, and not named: {', '.join(found['not good']) or 'nothing'}")
    attempt = int(os.environ.get("ATTEMPT", 1))
    if attempt > 4:
        sys.exit("it broke down too often")

    run.open = True
    known = {cell: {loss: np.array(each) for loss, each in kept[cell]["sums"].items()} for cell in OPEN}
    numbers = {cell: run.losses(cell) for cell in CLOSED}
    sides = {cell: sums for cell, (sums, _, _) in numbers.items()}
    apart = {cell: {loss: np.array(each) for loss, each in kept[cell]["by kind"].items()} for cell in OPEN}
    apart |= {cell: each for cell, (_, each, _) in numbers.items()}
    scores = {cell: each for cell, (_, _, each) in numbers.items()}
    worse = against(scores, kept["M72"]["scores"], run.clips) if found["speaks"] else []
    outcome, why, rows = decide(sides, known["M72"], found["judged"], found["not good"], worse)

    text = {"made with": run.made_with, "attempt": attempt, "outcome": outcome, "why": why, "rows": rows,
            "numbers": {cell: as_lists(*found) for cell, found in numbers.items()}}
    path.write_text(json.dumps(text) + "\n", encoding="utf-8", newline="\n")
    print(f"Outcome: {outcome}. {why}.")
    not_judged = [name for name in BANDS if name not in found["judged"]]
    print(f"Not judged: {', '.join(not_judged) or 'nothing'}. Attempt {attempt}.")
    without_s = [band for band in found["judged"] if "S" not in decides(band, found["not good"])]
    if without_s:
        print(f"S did not decide in {', '.join(without_s)}.")
    if not found["speaks"]:
        print("ViSQOL could not speak.")
    report(run, sides, apart, known, kept, scores, rows)


def with_interval(mean, low, high):
    return f"{mean:+.3f} [{low:+.3f}, {high:+.3f}]"


def report(run, sides, apart, known, kept, scores, rows):
    print("\nMinus M72, with the interval. L and S in dB, T in percentage points:")
    table(["", "Loss", "Band", "", "Difference"], [[*row[:4], with_interval(*row[4:])] for row in rows])
    head = ["", "Loss", "Band", "L", "S", "T", "S of 500 Hz", *MEASURES[4:-1]]

    def differences(title, pairs):
        print(f"\n{title}:")
        found = ((name, loss, difference(a, b)) for name, loss, a, b in pairs)
        table(head, [[name, loss, band, *(with_interval(*each) for each in more[:, row].T)]
                     for name, loss, more in found for row, band in enumerate(BANDS)])

    differences("Without a say: the same for all bands, also with pieces of 500 Hz and with single frames", [
        (cell, loss, sums[loss], known["M72"][loss]) for cell, sums in sides.items() for loss in LOSSES])
    differences("Without a say: minus A72", [
        (cell, loss, sums[loss], known["A72"][loss]) for cell, sums in sides.items() for loss in LOSSES])

    def averages(title, named):
        print(f"\n{title}:")
        table(head, [[name, loss, band, *(f"{value:.3f}" for value in average(sums)[row])]
                     for name, loss, sums in named for row, band in enumerate(BANDS)])

    without = zip(["72", "48", "33.6", "24"], kept["without loss"], strict=True)
    averages("Without a say: no losses", [(name, "none", np.array(sums)) for name, sums in without])
    print("\nWithout a say: by kind of frame:")
    rows = []
    for cell, losses in apart.items():
        for loss, sums in losses.items():
            for (row, band), (place, kind) in product(enumerate(BANDS), enumerate(KINDS)):
                *whole, count = sums[row, place].sum(axis=0)
                if count:
                    shares = np.array(whole) / count * [1, 1, 100]
                    rows.append([cell, loss, band, kind, *(f"{share:.3f}" for share in shares), f"{count:.0f}"])
    table(["", "Loss", "Band", "Kind", *BY_KIND], rows)
    print("\nViSQOL for 48 kHz, minus M72:")
    table(["", *LOSSES], [[cell, *(with_interval(*more(each[loss], kept["M72"]["scores"][loss], run.clips))
                                   for loss in LOSSES)] for cell, each in scores.items()])
    played = {loss: with_playout(run, loss) for loss in ("N4", "N5")}
    differences("Without a say: with the playout of both", [
        ("X34", loss, sums["X34"], sums["M72"]) for loss, (sums, _) in played.items()])
    print("\nFrames left out there, for both if one of them skipped or repeated something in it. Many of those are "
          "where\npackets were lost, so both look better there than they sounded:")
    table(["Loss", "Frames that count", *(f"{what} by {cell}" for cell in PLAYED for what in ("Skipped", "Repeated")),
           "Left out"], [[loss, *map(str, counts)] for loss, (_, counts) in played.items()])


def play_later(run, cell, trace, runs):
    """Lets brmble-sim play, and gives its files and by how much each begins later than the speech, for each call."""
    run.closed(cell)
    folder = run.work / "played" / cell
    receiver = "mumble-tuned" if cell.startswith("M") else "brmble"
    sender = "switch" if cell in CLOSED else "never"
    minutes = len(run.speech.sound) / SR / 60 * runs
    # As in exam.sh.
    options = ["--lead-ms", "5", "--coder", "low-delay", "--bitrate", "72000", "--json", "--voice-activity",
               "--receivers", receiver, "--sender", sender, "--minutes", f"{minutes:g}", "--runs", str(runs)]
    files = ["--speech", str(run.speech_file), "--out", str(folder), str(run.work / "traces" / f"{trace}.json")]
    lines = subprocess.check_output([*run.sim, *options, *files], text=True).splitlines()
    # The file begins with the first callback, and that is so much later than the speech.
    phases = {line["run"]: line["phase_us"] / 1e6 for line in map(json.loads, lines) if line["run"] is not None}
    found = {}
    for call in range(runs):
        [file] = folder.glob(f"{trace}.*.{call}.wav")
        found[call] = file, phases[call]
    return found


def with_playout(run, loss):
    """The sums of what brmble-sim plays for each of PLAYED, each frame next to its own original by the delay in the
    log. Then how many frames count, how many of those each of them skipped and repeated, and how many were left out."""
    sums, counts, calls = dict.fromkeys(PLAYED, 0), np.zeros(2 + 2 * len(PLAYED), int), {}
    for trace, call in places(loss):
        calls.setdefault(trace, []).append(call)
    for trace, numbers in calls.items():
        files = {cell: play_later(run, cell, trace, len(numbers)) for cell in PLAYED}
        rows = run.rows(PLAYED[0], trace)
        original, sent = run.original(rows), np.array([row[0] for row in rows if row[4]])
        counting = np.any(original.counting, axis=0)
        for call in numbers:
            logs = {cell: read_log(files[cell][call][0].with_suffix(".log")) for cell in PLAYED}
            wrong = [each for log in logs.values() for each in out_of_place(*log, sent, len(counting))]
            left_out = np.any(wrong, axis=0)
            counts += [(each & counting).sum() for each in (counting, *wrong, left_out)]
            for cell, (codec, delays) in logs.items():
                file, phase = files[cell][call]
                heard = sf.read(file)[0][:, 1]
                starts = places_in(codec, delays, phase, len(counting))
                sums[cell] = sums[cell] + original.without(left_out).compare(heard, starts=starts)
        shutil.rmtree(run.work / "played")
    return sums, counts.tolist()


def places_in(codec, delays, phase, count):
    """The first sample of the window for each frame, in sound that was played later. A callback that ends at a time
    plays what was said as long before as its delay, and the coder comes on top. The sound begins at `phase`."""
    middles = (np.arange(count) + 0.5) / 100 + codec / 1000
    said = np.maximum.accumulate(delays[:, 0] - delays[:, 1] / 1000)
    callback = np.minimum(np.searchsorted(said, middles), len(said) - 1)
    return np.round((middles + delays[callback, 1] / 1000 - phase) * SR).astype(int) - SR // 100


def out_of_place(codec, delays, sent, count):
    """Which frames have something in their window that was skipped, and which something that was repeated. For those
    `places_in` cannot say where they are. `sent` are the numbers of the frames that were sent, in order.

    A callback plays 10 ms, up to what was said as long before its end as its delay. So where the delay changes, the
    sound between two callbacks does not fit together: with a hole it was skipped, and else it was repeated or
    something was put in between. Where exactly in a callback that is, the log does not say. A hole after which the
    delay is the same was silent, and nothing is out of its place."""
    ends = delays[:, 0] - delays[:, 1] / 1000
    begins = ends - CALLBACK
    changed = np.diff(delays[:, 1]) / 1000
    hole = begins[1:] - ends[:-1] > ROUNDING
    at_once = np.diff(delays[:, 0]) < 1.5 * CALLBACK
    skipped = hole & (np.abs(changed) > ROUNDING)
    repeated = ~hole & (changed > ROUNDING)
    pieces = {
        "skipped": [(-np.inf, begins[0]), (ends[-1], np.inf),
                    *zip(ends[:-1][skipped], np.where(at_once, ends[1:], begins[1:])[skipped], strict=True)],
        "repeated": list(zip(np.minimum(ends[:-1], begins[1:])[repeated], np.maximum(ends[:-1], ends[1:])[repeated],
                             strict=True)),
    }
    # The window of each frame in what the coder gives, but only as far as it was sent.
    breaks = np.flatnonzero(np.diff(sent) > 1)
    lengths = np.diff([0, *(breaks + 1), len(sent)])
    first, last = (np.repeat(sent[edges], lengths) for edges in (np.r_[0, breaks + 1], np.r_[breaks, len(sent) - 1]))
    middles = (sent + 0.5) / 100 + codec / 1000
    low = np.maximum(middles - 0.01, first / 100) + ROUNDING
    high = np.minimum(middles + 0.01, (last + 1) / 100) - ROUNDING
    found = []
    for each in pieces.values():
        touched = np.zeros(count, bool)
        for start, end in each:
            touched[sent[np.searchsorted(high, start, "right") : np.searchsorted(low, end)]] = True
        found.append(touched)
    return found


def main():
    steps = {"seven": seven, "checks": checks, "verdict": lambda run: verdict(run, sys.argv[4:])}
    if len(sys.argv) < 4 or sys.argv[3] not in ["speech", *steps]:
        sys.exit(__doc__)
    harness = Path(sys.argv[1])
    if sys.argv[3] == "speech":
        get_speech(harness, Path(sys.argv[2]))
        return
    make = the_make(MAKES if sys.argv[3] == "seven" else [MAKE])
    # For what scores the sound, also in its own processes.
    sys.path.append(os.environ.get("HARNESS_SOURCE", str(harness / "src")))
    run = Run(harness, Path(sys.argv[2]), make)
    steps[sys.argv[3]](run)
    run.witness.close()


if __name__ == "__main__":
    main()
