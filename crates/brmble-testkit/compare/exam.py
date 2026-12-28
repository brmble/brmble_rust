"""The verdict of the second exam for copies inside 72 kb/s, by the rules in README.md.

    python exam.py pack WORK... results  # writes exam.csv and exam.json from what exam.sh made, on one computer or more
    python exam.py results
    python exam.py try results [SHA256 CLIPS SPEAKERS]
                                         # never a verdict: without the check of the simulator, and with other speech

Written before any score of this exam. The intervals draw whole speakers, as in trial.py. There are three outcomes:
passed, not passed and undecided. If anything is missing, is there twice, is no number, or was made with something else,
nothing is judged and the outcome is undecided. Nothing is rounded before it is compared."""

import csv
import hashlib
import json
import math
import sys
import traceback
from collections import Counter
from itertools import product
from pathlib import Path

import numpy as np
from pack import brought_back, slots
from tables import lines, missing
from trial import difference

CELLS = ["A72", "X34", "M72", "MX34"]
REAL = ["N4", "N5", "N6"]
LOUD = ["N3-5", "N3-10", *REAL]
MINUTE = 6000

# What has to be there. The speech is that of speech.py, with its hash.
SPEECH, CLIPS, SPEAKERS = "9fd9179cba0322720a633038787fbdaa5d1e65cbdf52b9305320c46e9a55fc32", 111, 10
DRAWS = {"N1": 1, "N2": 1, "N3-4": 5, "N3-5": 5, "N3-10": 5, "N4": 5, "N42": 5, "N5": 5, "N6": 3, "N7": 1}
TRACES = {"A72": list(DRAWS), "X34": list(DRAWS), "M72": list(DRAWS), "MX34": ["N1", "N3-5", "N4"], "E72w": REAL}
VISQOL = {(cell, "N1") for cell in CELLS} | {(cell, "N3-5") for cell in ("M72", "MX34")}

# What is counted for rule 11, in the order of `counted`.
COLUMNS = ["a", "b", "d", "e", "f", "frames", "restored loud", "restored", "first loud", "first", "silent"]
# Frames behind a clip that are counted apart: voice activation holds 200 ms, and then a gap can go on.
BEHIND = 40


def most(part, now):
    """Rule 11: how much above A72 the end of the interval may be, per minute of speech. `now` is what A72 has."""
    return {"a": min(0.25 * now, 5.0), "b": 1.0, "d": 0.5}[part]


def with_allowance(now):
    """As much as rule 4 allows."""
    return now + max(0.5, 0.1 * now)


def interval(more, frames):
    """95%, per minute of speech, of how many more loud frames each speaker has in so many frames."""
    sums = np.stack([more, frames], axis=1)
    drawn = sums[np.random.default_rng(1).integers(0, len(sums), (4000, len(sums)))].sum(axis=1)
    return np.percentile(drawn[:, 0] / drawn[:, 1] * MINUTE, [2.5, 97.5])


def place(name, call):
    """N4-103 and call 0 is the third draw of N4, and N5 and call 2 that of N5."""
    trace, seed = name.rsplit("-", 1) if name[-4:-3] == "-" else (name, None)
    return trace, int(seed) - 101 if seed else int(call)


def counted(rows, clips):
    """For each speaker the numbers of COLUMNS. The frames are those of loud.py."""
    number, kind = (np.array([row[column] for row in rows]) for column in (0, 1))
    over, level, original = (np.array([row[3][column] for row in rows]) for column in (0, 4, 8))
    said = np.array([row[4] for row in rows])
    loud, first, restored = over > 6, kind == 1, kind == 2
    found = {}
    for clip in clips:
        inside = said & (number >= clip["start_s"] * 100) & (number <= clip["end_s"] * 100)
        # Loud frames in a row are one moment.
        where = number[loud & inside]
        moments = np.split(where, np.flatnonzero(np.diff(where) != 1) + 1)
        sums = [loud, loud & (level > -30), over > 12, None, over > 18, said,
                loud & restored, restored, loud & first, first, (level < -60) & (original > -45)]
        sums = [sum(len(row) >= 3 for row in moments) if frames is None else int(frames[inside].sum())
                for frames in sums]
        found[clip["speaker"]] = [a + b for a, b in zip(found.get(clip["speaker"], [0] * len(sums)), sums, strict=True)]
    return found


def frames_of(rows, clips):
    """Which frames a file has: whether each is there once and in order, how many are sent, in how many of the clips
    they are, and a hash of all."""
    numbers, sent = [row[0] for row in rows], np.array([row[0] for row in rows if row[4]])
    clips = sum(bool(((sent >= clip["start_s"] * 100) & (sent <= clip["end_s"] * 100)).any()) for clip in clips)
    which = hashlib.sha256(json.dumps([[row[0], row[4]] for row in rows]).encode()).hexdigest()
    return {"in order": numbers == sorted(set(numbers)), "sent": len(sent), "clips": clips, "which": which}


def behind(rows, clips):
    """How many frames behind the clips are more than 6, 12 and 18 dB too loud."""
    number, over = np.array([row[0] for row in rows]), np.array([row[3][0] for row in rows])
    after = sum((number > clip["end_s"] * 100) & (number <= clip["end_s"] * 100 + BEHIND) for clip in clips) > 0
    return [int((after & (over > limit)).sum()) for limit in (6, 12, 18)]


def above_8_khz(rows, on, clips):
    """The power there without any loss, and that of the original, in the frames that have copies."""
    number, levels = np.array([row[0] for row in rows]), np.array([row[3][6:8] for row in rows])
    inside = sum((number >= clip["start_s"] * 100) & (number <= clip["end_s"] * 100) for clip in clips) > 0
    return (10 ** (levels[inside & np.isin(number, list(on))] / 10)).sum(axis=0).tolist()


def switched(copies, clips):
    """Seconds of speech, those with copies, and how often they went on or off before the end."""
    both = [max(0, min(end, clip["end_s"]) - max(start, clip["start_s"])) for start, end in copies for clip in clips]
    end = max(clip["end_s"] for clip in clips)
    changes = sum((start < end) + (stop < end) for start, stop in copies)
    return [sum(clip["end_s"] - clip["start_s"] for clip in clips), sum(both), changes]


def losses(path, minutes):
    """Slots that are lost in the first minutes of a trace, and those that copies can bring back."""
    lost = slots(json.loads(path.read_text(encoding="utf-8")))[: minutes * 3000]
    print(json.dumps([sum(lost), brought_back(lost)]))


def pack(works, out):
    # A verdict on older numbers would be worse than none.
    for name in ("exam.json", "exam.csv"):
        (out / name).unlink(missing_ok=True)
    files, faults = {}, []
    for work in works:
        for path in sorted([*(work / "results").glob("*"), *(work / "frames").glob("*.json")]):
            if path.name in files:
                faults.append(f"{path.name} is there twice")
            files[path.name] = path
    speech = json.loads((works[0] / "exam-speech.json").read_text(encoding="utf-8"))
    clips = [{name: clip[name] for name in ("start_s", "end_s", "speaker")} for clip in speech["clips"]]
    scores, reports, loud, made, computed, aside, full = {}, [], [], {}, [], [], []

    def take(name, path):
        cell, *middle = name.split(".")[:-1]
        if name.endswith(".made.json"):
            made[name.removesuffix(".made.json")] = json.loads(path.read_text(encoding="utf-8"))
        elif name.endswith(".losses.json"):
            computed.append([place(middle[0], 0)[0], *json.loads(path.read_text(encoding="utf-8"))])
        elif name.endswith(".jsonl") and middle:
            for line in lines(path):
                if line["run"] is None:
                    continue
                trace, draw = place(line["trace"], line["run"])
                report = line["report"]
                kept = {name: report[name] for name in ("codec_ms", "speech_ms", "gaps", "jumps")}
                kept |= {name: report["delay_without_codec"][name] for name in ("p50", "p95")}
                kept |= {"missing": missing(report)}
                if "copies" in line:
                    kept |= {"switch": switched(line["copies"][0], clips), "while_on": line["while_on"][0]}
                reports.append({"cell": cell, "trace": trace, "draw": draw, **kept})
        elif name == "line.jsonl":
            names = "line", "cell", "talkers", "share", "voice_activity", "run", "packets", "missing"
            full.extend({name: line[name] for name in names} for line in lines(path))
        elif name.endswith(".csv"):
            with open(path, encoding="utf-8") as file:
                for row in csv.DictReader(file):
                    for metric in ("plcmos", "visqol"):
                        if row[metric]:
                            key = metric, *place(row["trace"], row["call"]), int(row["clip"])
                            if cell in scores.setdefault(key, {}):
                                faults.append(f"{cell} has {key} twice")
                            scores[key][cell] = row[metric]
        elif path.parent.name == "frames":
            trace, draw = place(*middle)
            rows = json.loads(path.read_text(encoding="utf-8"))
            loud.append({"cell": cell, "trace": trace, "draw": draw, "speakers": counted(rows, clips),
                         "frames": frames_of(rows, clips),
                         "finite": all(math.isfinite(level) for row in rows for level in row[3])})
            about = {"cell": cell, "trace": trace, "draw": draw, "behind": behind(rows, clips)}
            with_copies = files.get(name.replace(f"{cell}.", "X34.", 1))
            if cell in ("A72", "X34") and with_copies:
                on = {row[0] for row in json.loads(with_copies.read_text(encoding="utf-8")) if row[5]}
                about["above 8 kHz"] = above_8_khz(rows, on, clips)
            aside.append(about)

    for name, path in sorted(files.items()):
        try:
            take(name, path)
        except Exception as error:
            faults.append(f"{name} cannot be read: {type(error).__name__}")
    out.mkdir(parents=True, exist_ok=True)
    found = {"speech": speech["sha256"], "clips": clips, "faults": faults, "made": made, "computed": computed,
             "reports": reports, "loud": loud, "aside": aside, "line": full}
    text = json.dumps(found, separators=(",", ":")).replace('{"cell"', '\n{"cell"').replace('{"line"', '\n{"line"')
    (out / "exam.json").write_text(text + "\n", encoding="utf-8", newline="\n")
    with open(out / "exam.csv", "w", encoding="utf-8", newline="\n") as file:
        table = csv.writer(file, lineterminator="\n")
        table.writerow(["metric", "trace", "draw", "clip", "speaker", *CELLS])
        for key, by_cell in sorted(scores.items()):
            table.writerow([*key, clips[key[3]]["speaker"], *(by_cell.get(cell, "") for cell in CELLS)])


def all_finite(found):
    if isinstance(found, dict):
        return all(all_finite(one) for one in found.values())
    if isinstance(found, list):
        return all(all_finite(one) for one in found)
    return not isinstance(found, float) or math.isfinite(found)


class Exam:
    def __init__(self, directory):
        found = json.loads((directory / "exam.json").read_text(encoding="utf-8"))
        self.found, self.reports, self.line = found, found["reports"], found["line"]
        self.scores, self.outcomes, self.twice = {}, [], False
        with open(directory / "exam.csv", encoding="utf-8") as file:
            for row in csv.DictReader(file):
                for cell in CELLS:
                    if row[cell]:
                        scores = self.scores.setdefault((cell, row["metric"], row["trace"]), {})
                        key = row["speaker"], int(row["clip"]), int(row["draw"])
                        self.twice |= key in scores
                        scores[key] = float(row[cell])
        self.loud = {}
        for one in found["loud"]:
            speakers = self.loud.setdefault(one["trace"], {}).setdefault(one["cell"], {})
            for speaker, sums in one["speakers"].items():
                speakers[speaker] = np.array(sums) + speakers.get(speaker, 0)

    def faults(self):
        """Everything that is not as it has to be."""
        found, clips = self.found, self.found["clips"]
        faults = list(found["faults"]) + ["a score is there twice"] * self.twice

        def same(what, there, wanted):
            there, wanted = Counter(list(there)), Counter(wanted)
            for word, others in (("missing", wanted - there), ("too much", there - wanted)):
                if others:
                    some = ", ".join(str(one) for one in list(others)[:3])
                    faults.append(f"{what}: {others.total()} {word}, as {some}")

        def cells(names, traces):
            return [(cell, trace, draw) for cell in names for trace in TRACES[cell] if trace in traces
                    for draw in range(DRAWS[trace])]

        def keys(rows):
            return [(row["cell"], row["trace"], row["draw"]) for row in rows]

        if (found["speech"], len(clips), len({clip["speaker"] for clip in clips})) != (SPEECH, CLIPS, SPEAKERS):
            faults.append("this is other speech")
        same("reports", keys(self.reports), cells(TRACES, DRAWS))
        same("loud frames", keys(found["loud"]), cells(["A72", "X34", "M72"], LOUD))
        same("speakers of loud frames", [len(one["speakers"]) for one in found["loud"]],
             [SPEAKERS] * len(found["loud"]))
        # Every call has the same speech, so it has the same frames. The simulator says how long that speech is.
        length = {key: report["speech_ms"] for key, report in zip(keys(self.reports), self.reports, strict=True)}
        for key, one in zip(keys(found["loud"]), found["loud"], strict=True):
            frames = one["frames"]
            whole = frames["in order"] and frames["clips"] == len(clips) and 10 * frames["sent"] == length.get(key)
            if not whole:
                faults.append(f"not all frames are there once: {key}")
        if len({one["frames"]["which"] for one in found["loud"]}) > 1:
            faults.append("not the same frames everywhere")
        wanted = [(cell, "plcmos", *rest) for cell, *rest in cells(CELLS, DRAWS)]
        wanted += [(cell, "visqol", *rest) for cell, *rest in cells(CELLS, DRAWS) if (cell, rest[0]) in VISQOL]
        there = [(*key, draw, clip, speaker) for key, scores in self.scores.items() for speaker, clip, draw in scores]
        same("scores", there, [(*key, number, clip["speaker"]) for key in wanted for number, clip in enumerate(clips)])
        cases = [("server", *case) for case in product((1, 4), (80, 100), (True, False))]
        cases += [("listener", 4, 100, pauses) for pauses in (True, False)]
        names = "line", "talkers", "share", "voice_activity", "cell", "run"
        same("cases of a full line", [tuple(row[name] for name in names) for row in self.line],
             [(*case, cell, run) for case in cases for cell in ("never", "switch") for run in (0, 1)])
        if any(len(row[name]) != row["talkers"] for row in self.line for name in ("packets", "missing")):
            faults.append("a full line without all its talkers")
        same("losses", [one[0] for one in found["computed"]], [trace for trace in REAL for _ in names_of(trace)])

        made = found["made"]
        files = {cell: [name for trace in traces for name in names_of(trace)] for cell, traces in TRACES.items()}
        wanted = [f"{cell}.{name}" for cell in files for name in files[cell]]
        same("notes of what was used", made, [*wanted, "line", "test"])
        for about in ("code", "programs", "speech"):
            if len({one.get(about) for name, one in made.items() if name != "test" or about == "code"}) != 1:
                faults.append(f"not everything was made with the same {about}")
        for trace in {name for names in files.values() for name in names}:
            if len({one["trace"] for name, one in made.items() if name.split(".")[1:] == [trace]}) > 1:
                faults.append(f"not the same losses in {trace}")
        scores = [list(scores.values()) for scores in self.scores.values()]
        if not all_finite([found, scores]) or not all(one["finite"] for one in found["loud"]):
            faults.append("something is no number")
        return faults

    def simulator(self):
        """Whether always waiting for copies brings back as much of the speech as the losses say."""
        print("Check of the simulator: part of the missing speech that copies bring back if we always wait for them")
        good = True
        for trace in REAL:
            waits, never = (sum(one["missing"] for one in self.of(cell, trace)) for cell in ("E72w", "A72"))
            lost, back = np.sum([one[1:] for one in self.found["computed"] if one[0] == trace], axis=0)
            back, computed = 100 - 100 * waits / never, 100 * back / lost
            good &= bool(abs(back - computed) <= 5)
            print(f"     {trace}: {back:.1f}%, computed {computed:.1f}%, at most 5 points apart")
        return good

    def rule(self, number, text, ok, decides=True):
        outcome = "?" if not decides else "yes" if ok else "NO"
        self.outcomes.append(outcome)
        print(f"{number:>3}. {outcome:<3} {text}")

    def score(self, a, b, trace, metric="plcmos"):
        a, b = (self.scores[cell, metric, trace] for cell in (a, b))
        return difference(a, b)

    def draws(self, a, b, trace):
        """The mean of each draw alone."""
        a, b = (self.scores[cell, "plcmos", trace] for cell in (a, b))
        found = {}
        for key in a:
            found.setdefault(int(key[2]), []).append(a[key] - b[key])
        return [np.mean(found[draw]) for draw in sorted(found)]

    def of(self, cell, trace):
        return [report for report in self.reports if (report["cell"], report["trace"]) == (cell, trace)]

    def delay(self, cell, trace, name):
        return np.mean([report[name] + report["codec_ms"] for report in self.of(cell, trace)])

    def events(self, cell, trace):
        found = self.of(cell, trace)
        return sum(r["gaps"] + r["jumps"] for r in found) * 60000 / sum(r["speech_ms"] for r in found)

    def calm(self, number, trace):
        own, other = self.events("X34", trace), self.events("M72", trace)
        self.rule(number, f"{trace}: {own:.1f} gaps and jumps per minute, M72 {other:.1f}",
                  own <= with_allowance(other))

    def not_worse(self, number, trace):
        mean, low, high = self.score("X34", "A72", trace)
        text = f"{trace}: PLCMOS {mean:+.3f} [{low:+.3f}, {high:+.3f}] against A72"
        self.rule(number, text, mean >= 0 and low > -0.05)

    def helps(self):
        for trace in REAL:
            (mean, low, high), own = self.score("X34", "M72", trace), self.score("X34", "A72", trace)
            text = "{}: PLCMOS {:+.3f} [{:+.3f}, {:+.3f}] against M72, {:+.3f} [{:+.3f}, {:+.3f}] against A72"
            self.rule(1, text.format(trace, mean, low, high, *own), mean >= 0.15 and low > 0 and own[1] > 0)
            draws = self.draws("X34", "M72", trace)
            rest = np.mean(sorted(draws)[:-1])
            text = f"{trace}: {rest:+.3f} against M72 without the best draw, at least 0.10. Draws: "
            text += " ".join(f"{one:+.3f}" for one in draws) + f", spread {np.std(draws, ddof=1):.3f}"
            self.rule(1, text, rest >= 0.10)
        for number, trace, other, limit in [(2, "N4", "M72", 15), (3, "N1", "A72", 1), (3, "N2", "A72", 1)]:
            more = [self.delay("X34", trace, name) - self.delay(other, trace, name) for name in ("p50", "p95")]
            self.rule(number, f"{trace}: p50 {more[0]:+.1f} and p95 {more[1]:+.1f} ms against {other}, at most {limit}",
                      all(one <= limit for one in more))
        for trace in REAL:
            self.calm(4, trace)
        both = "plcmos", "visqol"
        checks = [(5, "MX34", "M72", trace, metric) for trace in ("N1", "N3-5") for metric in both]
        checks += [(5, "MX34", "M72", "N4", "plcmos"), *((6, "X34", "A72", "N1", metric) for metric in both)]
        for number, a, b, trace, metric in checks:
            mean, low, high = self.score(a, b, trace, metric)
            self.rule(number, f"{trace}, {metric}: {a} {mean:+.3f} [{low:+.3f}, {high:+.3f}] against {b}", low >= -0.10)
        for trace in ("N3-5", "N3-10"):
            mean, low, high = self.score("X34", "A72", trace)
            self.rule(8, f"{trace}: PLCMOS {mean:+.3f} [{low:+.3f}, {high:+.3f}] against A72", mean >= 0.10 and low > 0)

    def full_line(self):
        cases = {}
        for row in self.line:
            key = row["line"], row["talkers"], row["share"], row["voice_activity"]
            cases.setdefault(key, {}).setdefault(row["cell"], []).append(row)
        for (side, talkers, share, pauses), by_cell in cases.items():
            about = f"{talkers} on a line of {share}%, {'with pauses' if pauses else 'nonstop'}"
            if side == "server":
                lost = {}
                for cell, rows in by_cell.items():
                    got, gone = np.sum([packets for row in rows for packets in row["packets"]], axis=0)
                    lost[cell] = 100 * gone / (got + gone)
                self.rule(9, f"{about}: {lost['switch']:.2f}% of the packets lost, A72 {lost['never']:.2f}%",
                          lost["switch"] <= lost["never"] + 0.5)
            else:
                gone = {cell: np.mean([row["missing"] for row in rows], axis=0) for cell, rows in by_cell.items()}
                never, switch = gone["never"], gone["switch"]
                text = ", ".join(f"{one:.2f} to {other:.2f}%" for one, other in zip(never, switch, strict=True))
                self.rule(9, f"{about}, of a listener, the first has a bad network: missing {text}",
                          all(switch[1:] - never[1:] <= 0.5))

    def too_loud(self):
        for trace in LOUD:
            found = {cell: np.array([self.loud[trace][cell][speaker] for speaker in sorted(self.loud[trace][cell])])
                     for cell in ("X34", "A72", "M72")}
            frames = found["X34"][:, COLUMNS.index("frames")]
            rates = {cell: dict(zip(COLUMNS, sums.sum(axis=0) / frames.sum() * MINUTE, strict=True))
                     for cell, sums in found.items()}
            for part in "abd":
                own, column = rates["X34"][part], COLUMNS.index(part)
                for other in ("M72", "A72"):
                    low, high = interval(found["X34"][:, column] - found[other][:, column], frames)
                    more = own - rates[other][part]
                    text = f"{part}, {trace}: {own:.1f} per minute"
                    text += f", {more:+.1f} [{low:+.1f}, {high:+.1f}] against {other}"
                    if other == "M72":
                        self.rule(11, text, high < 0)
                        continue
                    limit = most(part, rates["A72"][part])
                    # The mean is good, but ten speakers are too few to say so.
                    self.rule(11, f"{text}, limit {limit:.1f}", more <= 0, decides=more > 0 or high <= limit)
            for part in "ef":
                own = rates["X34"][part]
                for other in ("M72", "A72"):
                    limit = with_allowance(rates[other][part])
                    text = f"{part}, {trace}: {own:.2f} per minute, {other} {rates[other][part]:.2f}, limit {limit:.2f}"
                    self.rule(11, text, own <= limit)
            restored, first = found["X34"][:, 6:8].sum(axis=0), found["A72"][:, 8:10].sum(axis=0)
            own, other = (100 * part[0] / max(part[1], 1) for part in (restored, first))
            text = f"c, {trace}: {own:.2f}% of {restored[1]} restored frames"
            self.rule(11, f"{text}, A72 {other:.2f}% of {first[1]} first good ones", own <= other,
                      decides=restored[1] > 0 and first[1] > 0)

    def switch(self):
        for trace in ("N3-4", "N3-5"):
            found = self.of("X34", trace)
            speech, _, changes = np.sum([report["switch"] for report in found], axis=0)
            sent = changes / sum(report["speech_ms"] for report in found) * 60000
            rate = changes / speech * 60
            self.rule(12, f"{trace}: {rate:.2f} changes per minute of the clips, {sent:.2f} of what is sent", rate <= 2)
            self.calm(12, trace)
            self.not_worse(12, trace)
        for trace in REAL:
            found = self.of("X34", trace)
            speech, on, _ = np.sum([report["switch"] for report in found], axis=0)
            sent = np.mean([report["while_on"] for report in found])
            text = f"{trace}: copies in {on / speech * 100:.1f}% of the clips, {sent:.1f}% of what is sent"
            self.rule(13, text, on >= 0.8 * speech)
        self.rule(13, "N1: never", all(not report["switch"][2] for report in self.of("X34", "N1")))
        self.not_worse(14, "N7")
        self.rule(15, "no packet is larger than without copies", self.found["made"]["test"]["passed"] is True)

    def aside(self):
        print("\nFor the report only:")
        for a, b in (("X34", "M72"), ("X34", "A72"), ("A72", "M72")):
            mean, low, high = self.score(a, b, "N42")
            text = f"PLCMOS of {a} {mean:+.3f} [{low:+.3f}, {high:+.3f}] against {b}"
            print(f"     N42, the losses of N4 with the delays of N2: {text}")
        for trace in ("N42", "N5", "N6"):
            for cell in ("X34", "A72", "M72"):
                p50, p95 = (self.delay(cell, trace, name) for name in ("p50", "p95"))
                gone = np.mean([report["missing"] for report in self.of(cell, trace)])
                print(f"     {trace}, {cell}: delay p50 {p50:.1f} and p95 {p95:.1f} ms, missing {gone:.2f}%")
        for trace in LOUD:
            found = {}
            for one in self.found["aside"]:
                if one["trace"] == trace:
                    found.setdefault(one["cell"], []).append(one)
            level = {}
            for cell in ("X34", "A72"):
                sound, original = np.sum([one["above 8 kHz"] for one in found[cell]], axis=0)
                level[cell] = 10 * math.log10(sound / original) if sound > 0 and original > 0 else math.nan
            text = " and ".join(f"{cell} {one:+.1f} dB" for cell, one in level.items())
            print(f"     {trace}, above 8 kHz while copies are on: {text} against the original, without the losses")
            for cell in ("X34", "A72", "M72"):
                sums = np.sum([one["behind"] for one in found[cell]], axis=0)
                text = f"{sums[0]}, {sums[1]} and {sums[2]} frames more than 6, 12 and 18 dB too loud"
                print(f"     {trace}, {cell}: {text} in the {10 * BEHIND} ms behind the clips")
                sums = sum(self.loud[trace][cell].values())
                silent = sums[COLUMNS.index("silent")] / sums[COLUMNS.index("frames")] * MINUTE
                print(f"     {trace}, {cell}: {silent:.1f} frames per minute of silence where the original has speech")

    def judge(self, is_try=False):
        faults = self.faults()
        if faults:
            print("\n".join(faults))
        # A try has too little speech for the check of the simulator.
        if faults or (not self.simulator() and not is_try):
            return "UNDECIDED. A check failed, so nothing is judged"
        self.helps()
        self.full_line()
        self.too_loud()
        self.switch()
        self.aside()
        return "NOT PASSED" if "NO" in self.outcomes else "UNDECIDED" if "?" in self.outcomes else "PASSED"


def verdict(directory, is_try=False):
    try:
        outcome = Exam(directory).judge(is_try)
    except Exception:
        traceback.print_exc()
        outcome = "UNDECIDED. The verdict itself broke down"
    if is_try:
        return "TRY. That is no verdict" + ", and something is wrong" * outcome.startswith("UNDECIDED. ")
    return outcome


def names_of(trace):
    """The files with losses for a trace. The real ones have all draws in one."""
    return [trace] if trace in ("N5", "N6", "N7") else [f"{trace}-{101 + draw}" for draw in range(DRAWS[trace])]


def main():
    global SPEECH, CLIPS, SPEAKERS
    if sys.argv[1] == "pack":
        *works, out = map(Path, sys.argv[2:])
        try:
            pack(works, out)
        except Exception:
            traceback.print_exc()
            sys.exit("\nX34: UNDECIDED. The numbers cannot be read.")
    elif sys.argv[1] == "losses":
        losses(Path(sys.argv[2]), int(sys.argv[3]))
    elif sys.argv[1] == "try":
        directory, *speech = sys.argv[2:]
        if speech:
            SPEECH, CLIPS, SPEAKERS = speech[0], int(speech[1]), int(speech[2])
        print(f"\nX34: {verdict(Path(directory), is_try=True)}.")
    else:
        directory, = sys.argv[1:]
        print(f"\nX34: {verdict(Path(directory))}.")


if __name__ == "__main__":
    main()
