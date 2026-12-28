"""The verdict of the second exam for copies inside 72 kb/s, by the rules in README.md.

    python exam.py pack WORK results     # writes exam.csv and exam.json from what exam.sh made
    python exam.py results

Written before any score of this exam. The intervals draw whole speakers, as in trial.py."""

import csv
import json
import sys
from pathlib import Path

import numpy as np
from tables import lines, missing
from trial import difference

CELLS = ["A72", "X34", "M72", "MX34"]
REAL = ["N4", "N5", "N6"]
LOUD = ["N3-5", "N3-10", *REAL]
MINUTE = 6000
# What is counted for rule 11, in the order of `counted`.
COLUMNS = ["a", "b", "d", "e", "f", "frames", "restored loud", "restored", "first loud", "first"]


def most(part, now):
    """Rule 11: how much above A72 the end of the interval may be, per minute of speech. `now` is what A72 has."""
    return {"a": 0.25 * now, "b": 1.0, "d": 0.5}[part]


def with_allowance(now):
    """As much as rule 4 allows."""
    return now + max(0.5, 0.1 * now)


def place(name, call):
    """N4-103 and call 0 is the third draw of N4, and N5 and call 2 that of N5."""
    trace, seed = name.rsplit("-", 1) if name[-4:-3] == "-" else (name, None)
    return trace, int(seed) - 101 if seed else int(call)


def counted(path, clips):
    """For each speaker the numbers of COLUMNS. The frames are those of loud.py."""
    rows = json.loads(path.read_text(encoding="utf-8"))
    number, kind = (np.array([row[column] for row in rows]) for column in (0, 1))
    over, level = (np.array([row[3][column] for row in rows]) for column in (0, 4))
    loud, first, restored = over > 6, kind == 1, kind == 2
    found = {}
    for clip in clips:
        inside = (number >= clip["start_s"] * 100) & (number <= clip["end_s"] * 100)
        # Loud frames in a row are one moment.
        where = number[loud & inside]
        rows_of_loud = np.split(where, np.flatnonzero(np.diff(where) != 1) + 1)
        sums = [loud, loud & (level > -30), over > 12, None, over > 18, np.ones(len(rows), bool),
                loud & restored, restored, loud & first, first]
        sums = [sum(len(row) >= 3 for row in rows_of_loud) if frames is None else int(frames[inside].sum())
                for frames in sums]
        found[clip["speaker"]] = [a + b for a, b in zip(found.get(clip["speaker"], [0] * len(sums)), sums, strict=True)]
    return found


def switched(copies, clips):
    """Seconds of speech, those with copies, and how often they went on or off before the end."""
    both = [max(0, min(end, clip["end_s"]) - max(start, clip["start_s"])) for start, end in copies for clip in clips]
    end = max(clip["end_s"] for clip in clips)
    changes = sum((start < end) + (stop < end) for start, stop in copies)
    return [sum(clip["end_s"] - clip["start_s"] for clip in clips), sum(both), changes]


def pack(work, out):
    clips = json.loads((work / "exam-speech.json").read_text(encoding="utf-8"))["clips"]
    scores, reports, loud = {}, [], {}
    for path in sorted((work / "results").glob("*.*.jsonl")):
        cell = path.name.split(".")[0]
        for line in lines(path):
            if line["run"] is None:
                continue
            trace, draw = place(line["trace"], line["run"])
            report = line["report"]
            kept = {name: report[name] for name in ("codec_ms", "speech_ms", "gaps", "jumps")}
            kept |= {name: round(report["delay_without_codec"][name], 3) for name in ("p50", "p95")}
            reports.append({"cell": cell, "trace": trace, "draw": draw, **kept, "missing": round(missing(report), 3),
                            "switch": switched(line["copies"][0], clips)})
        with open(path.with_suffix(".csv"), encoding="utf-8") as file:
            for row in csv.DictReader(file):
                for metric in ("plcmos", "visqol"):
                    if row[metric]:
                        key = metric, *place(row["trace"], row["call"]), int(row["clip"])
                        scores.setdefault(key, {})[cell] = f"{float(row[metric]):.4f}"
    for path in sorted((work / "frames").glob("*.json")):
        cell, name, call = path.stem.split(".")
        trace, _ = place(name, call)
        speakers = loud.setdefault(trace, {}).setdefault(cell, {})
        for speaker, sums in counted(path, clips).items():
            speakers[speaker] = [a + b for a, b in zip(speakers.get(speaker, [0] * len(sums)), sums, strict=True)]
    full = []
    for line in lines(work / "results" / "line.jsonl"):
        told = [[sum(news[column] for news in talker) for column in (1, 2)] for talker in line["news"]]
        about = {name: line[name] for name in ("line", "cell", "talkers", "share", "voice_activity", "run")}
        full.append(about | {"packets": told, "missing": [round(one, 3) for one in line["missing"]]})
    out.mkdir(parents=True, exist_ok=True)
    found = {"reports": reports, "loud": loud, "line": full}
    text = json.dumps(found, separators=(",", ":")).replace('{"cell"', '\n{"cell"').replace('{"line"', '\n{"line"')
    (out / "exam.json").write_text(text + "\n", encoding="utf-8", newline="\n")
    with open(out / "exam.csv", "w", encoding="utf-8", newline="\n") as file:
        table = csv.writer(file, lineterminator="\n")
        table.writerow(["metric", "trace", "draw", "clip", "speaker", *CELLS])
        for key, by_cell in sorted(scores.items()):
            table.writerow([*key, clips[key[3]]["speaker"], *(by_cell.get(cell, "") for cell in CELLS)])


class Exam:
    def __init__(self, directory):
        found = json.loads((directory / "exam.json").read_text(encoding="utf-8"))
        self.reports, self.loud, self.line = found["reports"], found["loud"], found["line"]
        self.scores, self.passed = {}, True
        with open(directory / "exam.csv", encoding="utf-8") as file:
            for row in csv.DictReader(file):
                for cell in CELLS:
                    if row[cell]:
                        scores = self.scores.setdefault((cell, row["metric"], row["trace"]), {})
                        scores[row["speaker"], row["clip"], row["draw"]] = float(row[cell])

    def rule(self, number, text, ok):
        self.passed &= bool(ok)
        print(f"{number:>3}. {'yes' if ok else 'NO '} {text}")

    def score(self, a, b, trace, metric="plcmos"):
        a, b = (self.scores[cell, metric, trace] for cell in (a, b))
        if a.keys() != b.keys():
            sys.exit(f"{trace}: not the same clips")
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
            self.rule(1, f"{trace}: each draw alone " + " ".join(f"{one:+.3f}" for one in draws), min(draws) >= 0.15)
        for number, trace, other, limit in [(2, "N4", "M72", 15), (3, "N1", "A72", 1), (3, "N2", "A72", 1)]:
            more = [self.delay("X34", trace, name) - self.delay(other, trace, name) for name in ("p50", "p95")]
            self.rule(number, f"{trace}: p50 {more[0]:+.1f} and p95 {more[1]:+.1f} ms against {other}, at most {limit}",
                      max(more) <= limit)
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
                          max(switch[1:] - never[1:]) <= 0.5)

    def too_loud(self):
        for trace in LOUD:
            found = {cell: np.array(list(self.loud[trace][cell].values())) for cell in ("X34", "A72", "M72")}
            frames = found["X34"][:, COLUMNS.index("frames")]
            if any(not np.array_equal(frames, sums[:, COLUMNS.index("frames")]) for sums in found.values()):
                sys.exit("not the same speech")
            rates = {cell: dict(zip(COLUMNS, sums.sum(axis=0) / frames.sum() * MINUTE, strict=True))
                     for cell, sums in found.items()}
            for part in "abd":
                own, column = rates["X34"][part], COLUMNS.index(part)
                for other in ("M72", "A72"):
                    sums = np.stack([found["X34"][:, column] - found[other][:, column], frames], axis=1)
                    drawn = sums[np.random.default_rng(1).integers(0, len(sums), (4000, len(sums)))].sum(axis=1)
                    low, high = np.percentile(drawn[:, 0] / drawn[:, 1] * MINUTE, [2.5, 97.5])
                    more = own - rates[other][part]
                    text = f"{part}, {trace}: {own:.1f} per minute"
                    text += f", {more:+.1f} [{low:+.1f}, {high:+.1f}] against {other}"
                    if other == "M72":
                        self.rule(11, text, high < 0)
                        continue
                    limit = most(part, rates["A72"][part])
                    if more <= 0 and high > limit:
                        text += ": the exam cannot decide"
                    self.rule(11, f"{text}, limit {limit:.1f}", more <= 0 and high <= limit)
            for part in "ef":
                own = rates["X34"][part]
                for other in ("M72", "A72"):
                    limit = with_allowance(rates[other][part])
                    text = f"{part}, {trace}: {own:.2f} per minute, {other} {rates[other][part]:.2f}, limit {limit:.2f}"
                    self.rule(11, text, own <= limit)
            restored, first = found["X34"][:, 6:8].sum(axis=0), found["A72"][:, 8:10].sum(axis=0)
            own, other = 100 * restored[0] / restored[1], 100 * first[0] / first[1]
            text = f"c, {trace}: {own:.2f}% of {restored[1]} restored frames"
            self.rule(11, f"{text}, A72 {other:.2f}% of {first[1]} first good ones", own <= other)

    def switch(self):
        for trace in ("N3-4", "N3-5"):
            speech, _, changes = np.sum([report["switch"] for report in self.of("X34", trace)], axis=0)
            rate = changes / speech * 60
            self.rule(12, f"{trace}: {rate:.2f} changes per minute of speech", rate <= 2)
            self.calm(12, trace)
            self.not_worse(12, trace)
        for trace in REAL:
            speech, on, _ = np.sum([report["switch"] for report in self.of("X34", trace)], axis=0)
            self.rule(13, f"{trace}: copies in {on / speech * 100:.1f}% of the speech", on >= 0.8 * speech)
        self.rule(13, "N1: never", all(not report["switch"][2] for report in self.of("X34", "N1")))
        self.not_worse(14, "N7")

    def judge(self):
        self.helps()
        self.full_line()
        self.too_loud()
        self.switch()
        print(f"\nX34 {'passes' if self.passed else 'does not pass'}. Rule 15 is a test of brmble-testkit.")


def main():
    if sys.argv[1] == "pack":
        pack(Path(sys.argv[2]), Path(sys.argv[3]))
        return
    Exam(Path(sys.argv[1])).judge()


if __name__ == "__main__":
    main()
