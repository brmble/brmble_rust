"""Reads files of the client and says whether they can be right: check.py [--calm] [--stood] [--only-look] FOLDER...

The network of one computer loses nothing. So every packet that is missing was lost by us, and the line of the file has
to say so.
"""

import collections
import glob
import sys


# With one of these the losses of a line do not count.
OURS = {"server-drop", "server-limit", "client-stopped", "not-checked"}


def look(path):
    lines = open(path, encoding="utf-8").read().splitlines()
    why, lost, wrong = collections.Counter(), collections.Counter(), []
    for line in lines[4:]:
        words = line.split()
        if len(words) != 7:
            continue
        why[words[1]] += 1
        for way, marks in (("there", words[5]), ("back", words[6])):
            count = sum(marks[at : at + 2] in ("..", "??") for at in range(0, 200, 2))
            lost[way] += count
            # The delays do not count when somebody was late, but the losses do.
            if count and not OURS & set(words[1].split("+")):
                wrong.append(f"{words[0]} s: {count} lost, {way}, {words[1]}")
    name = path.removeprefix("/data/")
    print(f"{name}: {sum(why.values())} s, {dict(why)}, lost {dict(lost)}, {lines[-1]}")
    return why, wrong, lines[-1].startswith("end: it is complete")


def main():
    options = [word for word in sys.argv[1:] if word.startswith("--")]
    good = True
    for folder in (word for word in sys.argv[1:] if not word.startswith("--")):
        files = glob.glob(f"/data/{folder}/line-test-*.txt")
        if len(files) != 1:
            sys.exit(f"{folder} has {len(files)} files with numbers: {open(f'/data/{folder}/screen.txt').read()[-300:]}")
        why, wrong, is_whole = look(files[0])
        for line in wrong:
            print("  NOT EXPLAINED", line)
        good &= is_whole and not wrong
        counts = sum(count for word, count in why.items() if not OURS & set(word.split("+")))
        if "--calm" in options and counts < 0.95 * sum(why.values()):
            print(f"  nothing went wrong, and only {counts} s count")
            good = False
        for reason in ("server-drop", "server-late"):
            if "--stood" in options and not any(reason in word for word in why):
                print(f"  the server stood still, and the file does not say {reason}")
                good = False
    sys.exit(0 if good or "--only-look" in options else 1)


main()
