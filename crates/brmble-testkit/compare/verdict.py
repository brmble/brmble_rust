"""The verdict of the trial with lost packets, by its rules. All but one were fixed before any score was seen.

    python verdict.py results [t]

The rules are in README.md in this directory. It stops if the check of the simulator fails. With `t` the intervals are
t-intervals over the speakers, only to see whether that would change anything."""

import json
import sys
from pathlib import Path

from pack import LOSSY
from tables import missing
from trial import difference, difference_t, load

STEPS = {"N3-2": 2, "N3-5": 5, "N3-10": 10}


class Trial:
    def __init__(self, directory, difference):
        self.reports, self.found = load(directory)
        self.difference = difference

    def score(self, a, b, trace, metric="plcmos"):
        return self.difference(self.found[a][metric][trace], self.found[b][metric][trace])

    def delay(self, cell, trace, name):
        report = self.reports[cell, trace]
        return report["delay_without_codec"][name] + report["codec_ms"]

    def events(self, cell, trace):
        report = self.reports[cell, trace]
        return (report["gaps"] + report["jumps"]) * 60000 / report["speech_ms"]

    def check(self, computed):
        """Whether always waiting brings back as much missing speech as the losses say."""
        print("Check of the simulator, always waiting: part of the missing speech that the copy brought back")
        good = True
        for trace in LOSSY:
            back = 100 - 100 * missing(self.reports["E72w", trace]) / missing(self.reports["A72", trace])
            good &= abs(back - computed[trace]) <= 5
            print(f"    {trace}: {back:.1f}%, computed {computed[trace]:.1f}%, at most 5 points apart")
        return good

    def judge(self, cell, us, mumble, to_mumble=None):
        """A candidate against us and tuned Mumble without it. `to_mumble` is what listeners with Mumble get of it, if
        that is something else than now."""
        print(f"\n{cell} against {mumble} and {us}")
        passed = True

        def rule(number, text, ok):
            nonlocal passed
            passed &= bool(ok)
            print(f"    {number}. {'yes' if ok else 'NO '} {text}")

        for trace in LOSSY:
            other, own = self.score(cell, mumble, trace), self.score(cell, us, trace)
            text = "{}: {:+.3f} [{:+.3f}, {:+.3f}] against {}, {:+.3f} [{:+.3f}, {:+.3f}] against {}"
            ok = other[0] >= 0.15 and other[1] > 0 and own[1] > 0
            rule(1, text.format(trace, *other, mumble, *own, us), ok)
        for trace, other, limit, number in [("N4", mumble, 15, 2), ("N2", us, 1, 3), ("N1", us, 1, 3)]:
            more = [self.delay(cell, trace, name) - self.delay(other, trace, name) for name in ("p50", "p95")]
            text = f"{trace}: {more[0]:+.1f} and {more[1]:+.1f} ms against {other}, at most {limit}"
            rule(number, text, max(more) <= limit)
        for trace in LOSSY:
            own, other = self.events(cell, trace), self.events(mumble, trace)
            text = f"{trace}: {own:.1f} events per minute, {mumble} {other:.1f}"
            rule(4, text, own <= other + max(0.5, 0.1 * other))
        checks = [(6, cell, us, "N1", metric) for metric in ("plcmos", "visqol")]
        if to_mumble:
            others = [("N1", "plcmos"), ("N1", "visqol"), ("N4", "plcmos")]
            checks = [(5, to_mumble, mumble, *other) for other in others] + checks
        for number, a, b, trace, metric in checks:
            mean, low, high = self.score(a, b, trace, metric)
            rule(number, f"{trace}, {metric}: {a} {mean:+.3f} [{low:+.3f}, {high:+.3f}] against {b}", low >= -0.10)

        on = None
        for trace in reversed(STEPS):
            mean, low, high = self.score(cell, us, trace)
            enough = mean >= 0.10 and low > 0
            print(f"    8. {trace}: {mean:+.3f} [{low:+.3f}, {high:+.3f}] against {us}, {'' if enough else 'not '}enough")
            if not enough:
                break
            on = STEPS[trace]
        print(f"    8. {f'on at {on}%, off at {on / 2:g}%' if on else 'NO  never on'}")
        passed &= on is not None
        print(f"    {cell} {'passes' if passed else 'does not pass'}")
        return passed

    def judge_sender(self, cell):
        """The sender that decides by itself hears of loss up to 5 s late. In G43 the guard can stop it as well."""
        print(f"\n{cell} against M72, with A72 and E43 to see what the late news costs")
        passed = True
        for trace in LOSSY:
            (mean, low, high), own, always = (self.score(cell, other, trace) for other in ("M72", "A72", "E43"))
            ok = mean >= 0.15 and low > 0
            passed &= bool(ok)
            print(f"    {'yes' if ok else 'NO '} {trace}: {mean:+.3f} [{low:+.3f}, {high:+.3f}], "
                  f"{own[0]:+.3f} against A72, {always[0]:+.3f} against E43")
        for trace in ("N1", "N2"):
            now, never = ([self.delay(who, trace, name) for name in ("p50", "p95")] for who in (cell, "A72"))
            passed &= now == never
            print(f"    {'yes' if now == never else 'NO '} {trace}: p50 and p95 {now}, without copies {never}")
        print(f"    {cell} {'passes' if passed else 'does not pass'}")


def main():
    directory = Path(sys.argv[1])
    trial = Trial(directory, difference_t if sys.argv[2:] == ["t"] else difference)
    if not trial.check(json.loads((directory / "reach.json").read_text(encoding="utf-8"))):
        sys.exit("The simulator is wrong, so nothing is judged.")

    copy = trial.judge("E72", "A72", "M72")
    fec = trial.judge("B72", "A72", "M72", "MB72")
    if copy and fec:
        better = all(trial.score("B72", "E72", trace)[0] >= 0.10 for trace in LOSSY)
        print(f"\nBoth pass, so {'B' if better else 'E'} wins")
    elif copy or fec:
        print(f"\n{'E' if copy else 'B'} wins")
    else:
        print("\nNobody wins")

    # What would be built has to pass by itself: against what we send now, and against the same coder without copies.
    now = trial.judge("E43", "A72", "M72", "M43")
    alike = trial.judge("E43", "A43", "M43")
    print(f"\nE43 {'passes both' if now and alike else 'does not pass both'}")
    if "E34" in trial.found and "M34" not in trial.found:
        print("\nE34 is not judged: rule 5 needs M34, what a listener with Mumble gets of it")
    elif "E34" in trial.found:
        trial.judge("E34", "A72", "M72", "M34")
        print("    Rules 9 and 11 are apart, see README.md")
    for cell in ("G43", "U43"):
        if cell in trial.found:
            trial.judge_sender(cell)


if __name__ == "__main__":
    main()
