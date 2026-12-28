"""Tries the verdict of exam.py on numbers by chance, with something wrong on purpose each time.

    python test_exam.py

Needs only numpy. X34 is much better than the others in these numbers, so without a fault it passes."""

import contextlib
import copy
import io
import json
import math
import random
import re
import sys
import tempfile
from pathlib import Path

import exam
import numpy as np

# Fewer clips than in the exam, for speed.
exam.CLIPS = 20
BETTER = 0.3


def made(work, name, trace):
    about = {"code": "c", "programs": "p", "speech": "s", "trace": trace}
    (work / "results" / f"{name}.made.json").write_text(json.dumps(about), encoding="utf-8")


def sent(clips):
    """The frames that are sent: a clip and 200 ms more."""
    return [range(int(clip["start_s"] * 100), int(clip["end_s"] * 100) + 21) for clip in clips]


def reports(cell, name, runs, better, speech_ms):
    for run in [*range(runs), None]:
        missing = 2000 if cell == "E72w" else 3000
        report = {"codec_ms": 2.5, "speech_ms": speech_ms, "gaps": 3, "jumps": 1, "silent_ms": missing,
                  "plain_ms": missing, "deep_ms": 0, "delay_without_codec": {"p50": 25.6 + better, "p95": 26.1}}
        line = {"trace": name, "run": run, "report": report}
        if run is not None and cell != "E72w":
            line |= {"copies": [[[2.0, 900.0]] if better else []], "while_on": [98.0 if better else 0.0]}
        yield json.dumps(line) + "\n"


def frames(cell, clips, better, chance):
    for piece in sent(clips):
        for number in range(piece.start, piece.stop + 20):
            kind = chance.choice([0, 1, *([2] if cell == "X34" else []), *[3] * 8])
            over = chance.gauss(-4 if better else -2, 2 if better else 4)
            yield number, kind, 0, [over, 0, 0, 0, -20, -20, -50, -49, -20], number in piece, bool(better)


def make(work):
    """Everything that exam.sh writes."""
    chance = random.Random(5)
    for name in ("results", "frames"):
        (work / name).mkdir(parents=True)
    results = work / "results"
    clips = [{"start_s": 1 + 7 * n, "end_s": 6.5 + 7 * n, "speaker": f"p{n % exam.SPEAKERS}"}
             for n in range(exam.CLIPS)]
    (work / "exam-speech.json").write_text(json.dumps({"sha256": exam.SPEECH, "clips": clips}), encoding="utf-8")
    for cell, trace in ((cell, trace) for cell, traces in exam.TRACES.items() for trace in traces):
        better = BETTER if cell == "X34" and trace not in ("N1", "N2") else 0
        for name in exam.names_of(trace):
            runs = exam.DRAWS[trace] // len(exam.names_of(trace))
            made(work, f"{cell}.{name}", name)
            text = "".join(reports(cell, name, runs, better, 10 * sum(map(len, sent(clips)))))
            (results / f"{cell}.{name}.jsonl").write_text(text, encoding="utf-8")
            if cell == "E72w":
                (results / f"{cell}.{name}.losses.json").write_text("[3000, 1000]", encoding="utf-8")
                continue
            text = "trace,receiver,call,clip,delay_without_codec_ms,plcmos,visqol\n"
            for run in range(runs):
                for clip in range(len(clips)):
                    visqol = 4 + chance.gauss(0, 0.02) if (cell, trace) in exam.VISQOL else ""
                    text += f"{name},x,{run},{clip},25.6,{3 + better + chance.gauss(0, 0.05)},{visqol}\n"
                if trace in exam.LOUD and cell != "MX34":
                    rows = list(frames(cell, clips, better, chance))
                    (work / "frames" / f"{cell}.{name}.{run}.json").write_text(json.dumps(rows), encoding="utf-8")
            (results / f"{cell}.{name}.csv").write_text(text, encoding="utf-8")
    cases = [("server", talkers, share) for talkers in (1, 4) for share in (80, 100)] + [("listener", 4, 100)]
    with open(results / "line.jsonl", "w", encoding="utf-8") as file:
        every = exam.product(cases, (True, False), ("never", "switch"), (0, 1))
        for (line, talkers, share), pauses, cell, run in every:
            file.write(json.dumps({"line": line, "cell": cell, "talkers": talkers, "share": share, "run": run,
                                   "voice_activity": pauses, "packets": [[900, 100]] * talkers,
                                   "missing": [5.5] * talkers}) + "\n")
    made(work, "line", "n")
    (results / "test.made.json").write_text('{"code": "c", "passed": true}', encoding="utf-8")


def verdict(directory, is_try=False):
    said = io.StringIO()
    with contextlib.redirect_stdout(said), contextlib.redirect_stderr(said):
        outcome = exam.verdict(directory, is_try)
    return outcome, said.getvalue()


def changed(path, old, new):
    """The file with the first place that looks like `old` changed, and what it was."""
    text = path.read_text(encoding="utf-8")
    assert re.search(old, text), (path, old)
    path.write_text(re.sub(old, new, text, count=1), encoding="utf-8")
    return {path: text}


def less(paths, keep):
    """Files with loud frames that have only some of their rows."""
    assert paths
    texts = {path: path.read_text(encoding="utf-8") for path in paths}
    for path, text in texts.items():
        rows = json.loads(text)
        kept = keep(rows)
        assert 0 < len(kept) < len(rows)
        path.write_text(json.dumps(kept), encoding="utf-8")
    return texts


def half(rows):
    return rows[: len(rows) // 2]


def without_a_clip(rows):
    """Clip 3 is there from 22 s on."""
    return [row for row in rows if not 2200 <= row[0] < 2900]


def removed(*paths):
    assert paths
    texts = {path: path.read_text(encoding="utf-8") for path in paths}
    for path in paths:
        path.unlink()
    return texts


def faults(work):
    """What is wrong each time. Each gives the files as they were."""
    results, x34 = work / "results", work / "frames" / "X34.N4-101.0.json"
    draw = [work / "frames" / f"{cell}.N4-101.0.json" for cell in ("A72", "X34", "M72")]
    everywhere = list((work / "frames").glob("*.json"))
    return {
        "loud frames stop halfway": lambda: less([x34], half),
        "loud frames stop halfway in all cells of a draw": lambda: less(draw, half),
        "a clip has no loud frames": lambda: less([x34], without_a_clip),
        "a clip has no loud frames anywhere": lambda: less(everywhere, without_a_clip),
        "a loud frame is there twice": lambda: less([x34], lambda rows: [rows[0], *rows[:-2]]),
        "a file with loud frames is torn off": lambda: changed(x34, r"(?s).{1000}$", ""),
        "a file with scores is no text": lambda: changed(results / "X34.N6.csv", r"plcmos", "x"),
        "the full line is torn off": lambda: changed(results / "line.jsonl", r"(?s).{20}$", ""),
        "the scores of one draw are missing": lambda: removed(results / "X34.N4-103.csv"),
        "one draw is missing everywhere": lambda: removed(*work.glob("*/*.N4-105.*")),
        "loud frames are missing": lambda: removed(work / "frames" / "A72.N5.3.json"),
        "the full line is empty": lambda: changed(results / "line.jsonl", r"(?s).+", ""),
        "the full line is missing": lambda: removed(results / "line.jsonl"),
        "one case of the full line is missing": lambda: changed(results / "line.jsonl", r"[^\n]*\n", ""),
        "rule 15 was not tested": lambda: removed(results / "test.made.json"),
        "a score is NaN": lambda: changed(results / "X34.N6.csv", r"(\n(?:[^,\n]*,){5})[^,]*", r"\1nan"),
        "a listener is NaN": lambda: changed(results / "line.jsonl", r'"missing": \[5.5', '"missing": [NaN'),
        "a loud frame is infinite": lambda: changed(x34, r"\[-?\d+\.\d+", "[Infinity"),
        "other losses for one cell": lambda: changed(results / "M72.N7.made.json", '"N7"', '"N6"'),
        "other programs for one cell": lambda: changed(results / "M72.N7.made.json", '"p"', '"q"'),
        "other code for rule 15": lambda: changed(results / "test.made.json", '"c"', '"b"'),
        "other speech": lambda: changed(work / "exam-speech.json", '"sha256": "....', '"sha256": "0000'),
        "the simulator is wrong": lambda: changed(results / "E72w.N5.losses.json", "1000", "1300"),
    }


def with_loud_frames(found, a72, more):
    """The numbers with so many loud frames per minute in A72 on N6, and `more` in X34 for each speaker."""
    found = copy.deepcopy(found)
    a, count = exam.COLUMNS.index("a"), exam.COLUMNS.index("frames")
    for one in found["loud"]:
        if one["trace"] == "N6":
            for sums, extra in zip(one["speakers"].values(), more, strict=True):
                rate = {"A72": a72, "X34": a72 + extra, "M72": 100}[one["cell"]]
                sums[a] = rate * sums[count] / exam.MINUTE
    return found


def ceiling(packed, out):
    """Rule 11a asks for at most 25% of A72, and never for more than 5.0 per minute."""
    found = json.loads((packed / "exam.json").read_text(encoding="utf-8"))
    (out / "exam.csv").write_bytes((packed / "exam.csv").read_bytes())
    # Up for some speakers and down for others, so that the average is 0. The end of the interval grows with the size.
    x34 = [one["speakers"].values() for one in found["loud"] if (one["cell"], one["trace"]) == ("X34", "N6")]
    count = np.sum([[sums[exam.COLUMNS.index("frames")] for sums in speakers] for speakers in x34], axis=0)
    shape = np.array([1, -1] * (exam.SPEAKERS // 2), dtype=float)
    shape -= np.average(shape, weights=count)
    end = exam.interval(shape * count / exam.MINUTE, count)[1]
    for a72, high, wanted in [(24, 4.99, "yes"), (24, 5.01, "?"), (16, 3.99, "yes"), (16, 4.01, "?")]:
        # A bit below 0, so that rounding does not make the average positive.
        more = (shape * high / end - 1e-6).tolist()
        text = json.dumps(with_loud_frames(found, a72, more))
        (out / "exam.json").write_text(text, encoding="utf-8")
        outcome, said = verdict(out)
        line = next(line for line in said.splitlines() if " a, N6: " in line and "against A72" in line)
        good = line.split()[1] == wanted and outcome == ("PASSED" if wanted == "yes" else "UNDECIDED")
        yield f"a at {a72} in A72 and an upper end of {high}: {outcome}, {line.strip()}", good


def main():
    good = True

    def tell(text, ok):
        nonlocal good
        good &= ok
        print("ok   " if ok else "WRONG", text)

    with tempfile.TemporaryDirectory() as room:
        room = Path(room)
        work, packed, other = room / "work", room / "packed", room / "other"
        make(work)
        other.mkdir()
        exam.pack([work], packed)
        outcome, said = verdict(packed)
        tell(f"nothing is wrong: {outcome}", outcome == "PASSED")
        if outcome != "PASSED":
            print(said)
        tell("a try is never a verdict", verdict(packed, is_try=True)[0] == "TRY. That is no verdict")
        for what, ok in ceiling(packed, other):
            tell(what, ok)
        for what, spoil in faults(work).items():
            before = spoil()
            exam.pack([work], other)
            outcome, said = verdict(other)
            tell(f"{what}: {outcome}. {said.splitlines()[0][:90]}", outcome.startswith("UNDECIDED. A check"))
            # Only a try leaves out the check of the simulator.
            wrong = "TRY. That is no verdict" + ", and something is wrong" * (what != "the simulator is wrong")
            tell(f"{what}, as a try", verdict(other, is_try=True)[0] == wrong)
            for path, text in before.items():
                path.write_text(text, encoding="utf-8")
        exam.pack([work, work], other)
        tell("everything is there twice", verdict(other)[0].startswith("UNDECIDED. A check"))
        before = changed(work / "results" / "test.made.json", "true", "false")
        exam.pack([work], other)
        tell("rule 15 failed", verdict(other)[0] == "NOT PASSED")
        for path, text in before.items():
            path.write_text(text, encoding="utf-8")
        before = changed(work / "exam-speech.json", r"\{", "")
        try:
            exam.pack([work], other)
            tell("the speech cannot be read", False)
        except ValueError:
            tell("the speech cannot be read, and no older numbers are left", not list(other.glob("*")))
        for path, text in before.items():
            path.write_text(text, encoding="utf-8")
        exam.pack([work], other)
        (other / "exam.json").write_text("{}", encoding="utf-8")
        tell("a file that says nothing", verdict(other)[0].startswith("UNDECIDED. The verdict"))
        assert math.isclose(exam.most("a", 8), 2) and exam.most("a", 40) == 5
    sys.exit(not good)


if __name__ == "__main__":
    main()
