"""Does our noise suppression take away as much as that of Mumble, and cut no more?

    python against_mumble.py OUT [SENTENCES]

OUT comes from `examples/suppression.rs` with the ways of WAYS. The rules are below. They were fixed before the first
score, and README.md says why they are what they are. ViSQOL uses the first SENTENCES of each speaker, 20 if not given.
"""

import json
import os
import sys
from multiprocessing import Pool
from pathlib import Path

import numpy as np
import score
from brmble_harness import stats

OURS, BASE = "engine", "nothing"
# Only the default of Mumble decides. The others are reported.
THEIRS, THEIR_BASE = "mumble-speex", "mumble-off"
WAYS = [OURS, BASE, THEIRS, "mumble-rnnoise", "mumble-both", THEIR_BASE]
DECIDES = (-40.0, -15.0)  # noise in dB from the voice; -5 is only reported
CUT_MS = 20  # `measure::CUT`: more than this lost of the first or last 100 ms

# The rules. All intervals are 95%, over speakers and not over sentences.
LESS_DB = 1.0  # so much less noise than Mumble may ours take away, from the rule of choice in the README
CUT_SHARE = 0.01  # so many more sentences than Mumble may ours cut: a PROPOSAL, the owner has not seen it yet
OWN_CUT_SHARE = 0.01  # `measure::CUT_SHARE`, for ours alone
VISQOL = score.MARGIN  # so much more ViSQOL may ours cost


def base(way):
    return THEIR_BASE if way.startswith("mumble-") else BASE


def visqol(out, sentences):
    """{way: ViSQOL of each sentence}, and the speaker of each sentence."""
    clips = sorted(p.name for p in (out / "speech").iterdir() if int(p.stem.split("_")[1]) < sentences)
    jobs = [(out / "speech" / clip, out / "clean" / way / clip) for way in WAYS for clip in clips]
    with Pool(int(os.environ.get("HARNESS_WORKERS", 4))) as pool:
        found = [s["visqol"] for s in pool.map(score.score, jobs, chunksize=4)]
    n = len(clips)
    return {way: np.array(found[k * n : (k + 1) * n]) for k, way in enumerate(WAYS)}, [c.split("_")[0] for c in clips]


def main(out, sentences):
    rows = [json.loads(line) for line in (out / "speakers.jsonl").read_text().splitlines()]
    found = {(row["way"], row["speaker"]): row for row in rows}
    speakers = sorted({row["speaker"] for row in rows})
    missing = [(w, s) for w in WAYS for s in speakers if (w, s) not in found]
    if missing:
        sys.exit(f"not in {out}: {missing}")
    noises = found[OURS, speakers[0]]["noise_db"]
    lines, answers = [], []

    def answer(what, interval, good, unit=""):
        text = f"{interval['mean']:+.3g}{unit} ({interval['low']:+.3g} to {interval['high']:+.3g})"
        answers.append(good)
        lines.append(f"| {what} | {text} | {'yes' if good else 'NO'} |")

    def less(way, place, n):
        """How much noise a way takes away, more than its own chain without suppression."""
        key = f"noise_less{place}_db"
        return np.array([found[way, s][key][n] - found[base(way), s][key][n] for s in speakers])

    def cuts(way, edge, n):
        """[whether it is cut] for all sentences, and the speaker of each."""
        lost = [(ms > CUT_MS, s) for s in speakers for ms in found[way, s][f"{edge}_lost_ms"][n]]
        return np.array([cut for cut, _ in lost], float), [s for _, s in lost]

    lines += ["| Ours minus the default of Mumble | Difference, 95% | Good enough |", "|---|---|---|"]
    for n, noise in enumerate(noises):
        if noise not in DECIDES:
            continue
        for place, name in (("", "before"), ("_after", "just after")):
            d = stats.paired_interval(less(OURS, place, n) - less(THEIRS, place, n), {"speaker": speakers})
            answer(f"Noise at {noise:.0f} dB taken away {name} a sentence", d, d["low"] >= -LESS_DB, " dB")
        for edge in ("start", "end"):
            (ours, who), (theirs, _) = cuts(OURS, edge, n), cuts(THEIRS, edge, n)
            d = stats.paired_interval(100 * (ours - theirs), {"speaker": who})
            good = d["high"] <= 100 * CUT_SHARE and ours.mean() <= OWN_CUT_SHARE
            name = f"{edge.capitalize()}s cut, noise at {noise:.0f} dB ({ours.sum():.0f} and {theirs.sum():.0f})"
            answer(name, d, good, " points")
    scores, who = visqol(out, sentences)
    cost = {way: scores[way] - scores[base(way)] for way in WAYS}
    d = stats.paired_interval(cost[OURS] - cost[THEIRS], {"speaker": who})
    answer("ViSQOL of clean speech", d, d["low"] > -VISQOL)

    head = [f"{x:.0f}" for x in noises]
    lines += ["", f"Everything per way. Noise at {' / '.join(head)} dB from the voice, which is at -26 dBFS.", ""]
    lines += [
        "| | Starts cut | Ends cut | Noise less before, dB | Just after, dB | **Left before, dBFS** "
        "| Left just after, dBFS | 8 to 16 kHz, dB | Clicks gone | ViSQOL |",
        "|---" * 10 + "|",
    ]
    for way in WAYS:

        def mean(key, n, way=way):
            return f"{np.mean([found[way, s][key][n] for s in speakers]):.1f}"

        def each(cell):
            return " / ".join(cell(n) for n in range(len(noises)))

        cells = [each(lambda n, e=e: f"{cuts(way, e, n)[0].sum():.0f}") for e in ("start", "end")]  # noqa: B023
        cells += [each(lambda n, p=p: f"{less(way, p, n).mean():.1f}") for p in ("", "_after")]  # noqa: B023
        cells += [each(lambda n, p=p: mean(f"noise_left{p}_dbfs", n)) for p in ("", "_after")]  # noqa: B023
        cells += [f"{np.mean([found[way, s]['treble_db'] for s in speakers]):+.1f}"]
        cells += [f"{sum(found[way, s]['clicks_gone'] for s in speakers)}"]
        cells += [f"{scores[way].mean():.2f}, {cost[way].mean():+.3f}"]
        lines.append(f"| `{way}` | " + " | ".join(cells) + " |")
    text = "\n".join(lines) + "\n"
    (out / "against_mumble.md").write_text(text)
    print(text)
    print(f"{sum(answers)} of {len(answers)} are good enough.")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3):
        sys.exit(__doc__)
    main(Path(sys.argv[1]), *map(int, sys.argv[2:] or [20]))
