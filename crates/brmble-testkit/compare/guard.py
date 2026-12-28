"""Judges the guard of the copies by rules that were fixed before it was built.

    python guard.py results

1. A line of 0.8 times the need: copies are off again within 10 s after each time they went on.
2. The same line: at most 2.0 points more speech is missing than without copies, and the median delay is at most 10 ms
   longer.
3. A line of 1.0, 1.2 and 1.5 times the need, together with the losses of N4: the same two limits.
4. N4, N5 and N6 without a narrow line: copies are on for at least 80% of the time that they are without the guard.
5. Without the guard, 1 and 2 fail. This script asks less than that: 2 only has to fail for one of the two.

The outcome is in README.md: it does not pass.

All for one and for four talkers. The line of a listener is shown as well. No talker can see it, so there is no rule.
Neither is there one for people who all talk without a pause: that case was added when the first runs were seen."""

import json
import sys
from pathlib import Path

from tables import missing

LONGEST = 10.0
MORE_MISSING = 2.0
MORE_DELAY = 10.0
LEAST_ON = 0.8


class Cell:
    """The calls of one sender on one trace and line."""

    def __init__(self):
        self.on = []
        self.seconds = 0.0
        self.lost = []
        self.report = None

    def add(self, row):
        if row["run"] is None:
            self.report = row["report"]
            return
        for talker in row["copies"]:
            self.on.append([end - start for start, end in talker])
        self.lost += row["lost"]

    @property
    def missing(self):
        return missing(self.report)

    @property
    def delay(self):
        return self.report["delay_without_codec"]["p50"]

    @property
    def time_on(self):
        return sum(map(sum, self.on))

    @property
    def longest(self):
        return max((time for talker in self.on for time in talker), default=0.0)


def load(path):
    cells = {}
    for line in path.read_text().splitlines():
        row = json.loads(line)
        key = (row["trace"], row["share"], row["line"], row["talkers"], row["sender"])
        cells.setdefault(key, Cell()).add(row)
    return cells


def main():
    cells = load(Path(sys.argv[1]) / "guard.jsonl")
    passed = True

    def judge(rule, text, good):
        nonlocal passed
        passed &= good
        print(f"  {rule}. {'yes' if good else 'NO '} {text}")

    def harm(where, sender):
        """Whether both limits hold against no copies, and how that reads."""
        cell, never = cells[*where, sender], cells[*where, "never"]
        more, longer = cell.missing - never.missing, cell.delay - never.delay
        text = f"{never.missing:.2f} to {cell.missing:.2f}% missing, {never.delay:.0f} to {cell.delay:.0f} ms"
        return more <= MORE_MISSING and longer <= MORE_DELAY, text

    def longest(where, sender):
        cell = cells[*where, sender]
        times = sum(map(len, cell.on))
        text = f"on {times} times, for at most {cell.longest:.1f} s"
        return times > 0 and cell.longest <= LONGEST + 0.01, text

    without = []
    for talkers in (1, 4):
        print(f"{talkers} talker{'s' if talkers > 1 else ''}")
        narrow = ("N1", 80, "server", talkers)
        good, text = longest(narrow, "news")
        judge(1, text, good)
        good, text = harm(narrow, "news")
        judge(2, f"0.8 times: {text}", good)
        for share in (100, 120, 150):
            good, text = harm(("N4", share, "server", talkers), "news")
            judge(3, f"{share / 100} times with N4: {text}", good)
        for trace in ("N4", "N5", "N6"):
            where = (trace, 0, "none", talkers)
            time, all_time = (cells[*where, sender].time_on for sender in ("news", "no-guard"))
            share = time / max(all_time, 1e-9)
            judge(4, f"{trace}: on for {time:.0f} of {all_time:.0f} s, {share:.0%}", share >= LEAST_ON)
        good, text = longest(narrow, "no-guard")
        harmless, harm_text = harm(narrow, "no-guard")
        without.append((good, harmless))
        print(f"     Without the guard: {text}; {harm_text}")
    good = not any(rule for rule, _ in without) and not all(harmless for _, harmless in without)
    judge(5, "without the guard 1 fails for both, and 2 for at least one of them", good)

    print("\nThe line of the listener, which no talker can see")
    for share in (80, 100, 120, 150):
        for talkers in (1, 4):
            where = ("N4", share, "listener", talkers)
            lost = cells[*where, "news"].lost
            seen = f"the talkers see {min(lost):.1f} to {max(lost):.1f}% loss"
            print(f"  {share / 100} times, {talkers}: {harm(where, 'news')[1]}; {seen}")
    print("\nEverybody talks without a pause")
    for trace, share in (("N1", 80), ("N4", 100), ("N4", 120), ("N4", 150)):
        for talkers in (1, 4):
            where = (trace, share, "nonstop", talkers)
            more = cells[*where, "news"].missing - cells[*where, "never"].missing
            without = harm(where, "no-guard")[1]
            print(f"  {share / 100} times with {trace}, {talkers}: {harm(where, 'news')[1]}, {more:+.2f} points; "
                  f"without the guard {without}")
    print("\nThe guard passes" if passed else "\nThe guard does NOT pass")


main()
