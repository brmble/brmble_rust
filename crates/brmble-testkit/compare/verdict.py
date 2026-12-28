"""The verdict of the trial with lost packets, by the rules that were fixed before any score was seen.

    python verdict.py WORK/results

The rules are in README.md in this directory."""

import sys
from pathlib import Path

from tables import missing
from trial import TRACES, difference, load

LOSSY = ["N4", "N5", "N6"]


def main():
    reports, found = load(Path(sys.argv[1]))

    def score(a, b, trace, metric="plcmos"):
        return difference(found[a][metric][trace], found[b][metric][trace])

    def delay(cell, trace, name):
        report = reports[cell, trace]
        return report["delay_without_codec"][name] + report["codec_ms"]

    def events(cell, trace):
        report = reports[cell, trace]
        return (report["gaps"] + report["jumps"]) * 60000 / report["speech_ms"]

    def rule(number, text, ok):
        print(f"    {number}. {'yes' if ok else 'NO '} {text}")
        return ok

    print("Check of the simulator, always waiting: part of the missing speech that the copy brought back")
    for trace in TRACES:
        without = missing(reports["A72", trace])
        if without > 0:
            print(f"    {trace}: {100 - 100 * missing(reports['E72w', trace]) / without:.1f}%")

    won = {}
    for name in ("E", "B"):
        cell = f"{name}72"
        print(f"\n{cell}")
        ok = []
        for trace in LOSSY:
            mumble, own = score(cell, "M72", trace), score(cell, "A72", trace)
            text = "{}: {:+.3f} [{:+.3f}, {:+.3f}] against M72, {:+.3f} [{:+.3f}, {:+.3f}] against A72"
            ok.append(rule(1, text.format(trace, *mumble, *own), mumble[0] >= 0.15 and mumble[1] > 0 and own[1] > 0))
        for trace, other, limit, number in [("N4", "M72", 15, 2), ("N2", "A72", 1, 3), ("N1", "A72", 1, 3)]:
            more = [delay(cell, trace, name) - delay(other, trace, name) for name in ("p50", "p95")]
            text = f"{trace}: {more[0]:+.1f} and {more[1]:+.1f} ms against {other}, at most {limit}"
            ok.append(rule(number, text, max(more) <= limit))
        for trace in LOSSY:
            own, mumble = events(cell, trace), events("M72", trace)
            text = f"{trace}: {own:.1f} events per minute, M72 {mumble:.1f}"
            ok.append(rule(4, text, own <= mumble + max(0.5, 0.1 * mumble)))
        if name == "B":
            for trace, metric in [("N1", "plcmos"), ("N1", "visqol"), ("N4", "plcmos")]:
                mean, low, high = score("MB72", "M72", trace, metric)
                text = f"{trace}, {metric}: MB72 {mean:+.3f} [{low:+.3f}, {high:+.3f}] against M72"
                ok.append(rule(5, text, low >= -0.10))
        for metric in ("plcmos", "visqol"):
            mean, low, high = score(cell, "A72", "N1", metric)
            text = f"N1, {metric}: {mean:+.3f} [{low:+.3f}, {high:+.3f}] against A72"
            ok.append(rule(6, text, low >= -0.10))
        won[name] = all(ok)
        print(f"    {cell} {'wins' if won[name] else 'does not win'}")

    print("\nGain over A72 at each step of loss, for the switching")
    for name in ("E72", "B72"):
        steps = {trace: score(name, "A72", trace) for trace in ("N3-2", "N3-5", "N3-10")}
        cells = [f"{trace} {mean:+.3f} [{low:+.3f}, {high:+.3f}]" for trace, (mean, low, high) in steps.items()]
        print(f"    {name}: {', '.join(cells)}")

    if won["E"] and won["B"]:
        better = all(score("B72", "E72", trace)[0] >= 0.10 for trace in LOSSY)
        print(f"\nBoth win, so {'B' if better else 'E'}")
    elif any(won.values()):
        print(f"\n{'E' if won['E'] else 'B'} wins")
    else:
        print("\nNobody wins")


if __name__ == "__main__":
    main()
