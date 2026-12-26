"""harness: fetch, selftest, record, report, analyse, trial, calibrate.

Exit codes: 0 pass, 1 a gate failed, 2 the harness itself is broken or its input is invalid.
After a 2 there is no verdict about the audio at all.
"""

import argparse
import json
import sys
import time
import traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PASS, FAILED, BROKEN = 0, 1, 2


def _stamp(name):
    return ROOT / "out" / f"{name}-{time.strftime('%Y%m%d-%H%M%S')}"


def fetch(args):
    from . import corpus

    print("VCTK subset:", corpus.fetch_vctk(args.false_alarms))
    print("PLC Challenge references:", corpus.fetch_plc_challenge(args.plc_archive))
    print("verified files:", corpus.verify(args.false_alarms))
    return PASS


def selftest(args):
    from . import corpus, report, rig
    from . import selftest as test

    corpus.verify()
    out = Path(args.out) if args.out else _stamp("selftest")
    found = []
    if args.recordings:
        found = [(f, r) for f, r in rig.find_runs(args.recordings) if r["split"] == "evaluation"]
        if not found:
            raise rig.RigError(f"no valid evaluation recordings in {args.recordings}")
    elif not args.offline:
        plan = rig.plan("tuned", "evaluation", args.record, first_seed=900)
        folders = rig.record_plan(out / "recordings", plan)
        found = [(f, json.loads((f / "run.json").read_text())) for f in folders]
    r = test.run(found, args.seeds, args.repeats, args.hours, args.workers)
    report.write(out, r, report.selftest_md(r))
    for g in r["gates"]:
        if not g["pass"]:
            print(f"FAILED {g['id']}: {g['value']}, limit {g['limit']}")
    print(f"{r['status']}: {out / 'report.md'}")
    return PASS if r["status"] == "pass" else FAILED


def record(args):
    from . import corpus, rig

    corpus.verify()
    env = dict(e.split("=", 1) for e in args.env)
    plans = [rig.plan(v, args.split, args.seeds, args.repeats, args.first_seed) for v in args.variant]
    out = args.out or _stamp("recordings")
    done = rig.record_plan(out, rig.interleave(*plans), args.seconds, args.attempts, netem=args.netem, env=env)
    print(f"{len(done)} valid recordings in {done[0].parents[1]}")
    return PASS


def baseline(args):
    from . import baseline, report, rig

    found = [(f, r) for f, r in rig.find_runs(args.recordings) if r["split"] == args.split]
    if not found:
        raise rig.RigError(f"no valid recordings in {args.recordings}")
    r = baseline.report(found, args.workers)
    r["session"] = rig.invalid_share(args.recordings)
    out = report.write(args.out or _stamp("baseline"), r, report.baseline_md(r))
    print(out / "report.md")
    return PASS


def analyse(args):
    import soundfile as sf

    from .analysis import analyse as run
    from .analysis import split

    x, sr = sf.read(args.wav)
    if sr != 48000:
        raise ValueError("48 kHz expected")
    if args.reference:
        ref, sr = sf.read(args.reference)
        if sr != 48000:
            raise ValueError("48 kHz expected")
    else:
        ref, x = split(x)
    print(json.dumps(run(ref, x)[1], indent=1, default=float))
    return PASS


def trial(args):
    """Repeat one case of the self-test and keep its audio."""
    import soundfile as sf

    from . import faults, rig, trials
    from .analysis import analyse as run
    from .config import limits
    from .selftest import MATERIAL_SEED

    lim = limits()
    if args.where == "offline":
        case, kind = trials.offline_case("evaluation", MATERIAL_SEED + args.number, args.case), args.case
    else:
        runs = {f.parent.name: (f, r) for f, r in rig.find_runs(args.recordings)}
        folder, r = runs[args.case]
        case, kind = trials.rig_case(folder, r, args.number % trials.parts(r)), f"rig-{r['variant']}"
    base = run(case.ref, case.deg, lim["detectors"])[1]["events"]
    key = (args.case, args.number)
    got = trials.fault_trial(case, args.fault, key, lim["detectors"], lim["ranges"][kind], base)
    case.rng = trials.rng_for(args.fault, *key)
    y, marks = faults.FAULTS[args.fault](case, avoid=[e["at_s"] for e in base])
    out = Path(args.out or _stamp("trial"))
    out.mkdir(parents=True, exist_ok=True)
    for name, x in (("input", case.ref), ("clean", case.deg), ("fault", y)):
        sf.write(out / f"{name}.wav", x, 48000, subtype="PCM_16")
    measured = run(case.ref, y, lim["detectors"])[1]
    full = got | {"marks": marks, "events_before": base, "measures": measured}
    (out / "trial.json").write_text(json.dumps(full, indent=1, default=float))
    print(json.dumps(got, indent=1, default=float))
    print(out)
    return PASS if got.get("found") != (args.fault in trials.CONTROLS) else FAILED


def calibrate(args):
    from . import calibrate as cal
    from . import config, corpus

    corpus.verify(false_alarms=True)
    old = json.loads(config.PATH.read_text())
    new = old | cal.calibrate(args.recordings, args.hours, args.workers)
    print(json.dumps({k: new[k] for k in ("detectors", "calibration")}, indent=1))
    # Limits come first and are then judged on other speakers: never the other way round.
    new["false_alarms"] = cal.false_alarms(new["detectors"], args.false_alarm_hours, args.workers)
    print(json.dumps(new["false_alarms"]["kinds"], indent=1))
    if args.write:
        config.PATH.write_text(json.dumps(new, indent=1) + "\n", newline="\n")
        print(f"written: {config.PATH}. Freezing limits is an owner decision.")
    return PASS


def parser():
    p = argparse.ArgumentParser(
        prog="harness", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = p.add_subparsers(required=True)

    def add(name, f, text):
        s = sub.add_parser(name, help=text)
        s.set_defaults(run=f)
        s.add_argument("--workers", type=int, help="parallel processes; default all but two")
        return s

    s = add("fetch", fetch, "download the speech material, 800 MB once")
    s.add_argument("--false-alarms", action="store_true", help="900 MB more, only needed for `calibrate`")
    s.add_argument("--plc-archive", help="use a downloaded blind_set_reference.tar.gz")

    s = add("selftest", selftest, "prove that the harness finds every fault")
    how = s.add_mutually_exclusive_group()
    how.add_argument("--offline", action="store_true", help="without the rig, about a minute")
    how.add_argument("--recordings", help="use evaluation recordings that exist already")
    s.add_argument("--record", type=int, default=4, help="fresh recordings to make, about 80 s each")
    s.add_argument("--seeds", type=int, default=4, help="offline cases per codec setting")
    s.add_argument("--repeats", type=int, default=3, help="trials per fault in each recording, each in another part")
    s.add_argument("--hours", type=float, default=0.5, help="good audio for the false-alarm check")
    s.add_argument("--out")

    s = add("record", record, "record official Mumble in the rig, in real time")
    s.add_argument("--variant", nargs="+", default=["tuned"])
    s.add_argument("--split", choices=("calibration", "evaluation"), default="evaluation")
    s.add_argument("--seeds", type=int, default=10, help="different inputs per variant")
    s.add_argument("--repeats", type=int, default=2, help="runs per input")
    s.add_argument("--first-seed", type=int, default=0)
    s.add_argument("--seconds", type=int, default=60)
    s.add_argument("--attempts", type=int, default=3, help="per run, when the machine is too busy. More than 3 is "
                   "only for recordings that no verdict depends on")  # fmt: skip
    s.add_argument("--netem", help="tc netem arguments, applied per hop")
    s.add_argument("--env", nargs="*", default=[], metavar="NAME=VALUE", help="passed to rig/run.sh: the proxy hook")
    s.add_argument("--out")

    s = add("report", baseline, "spread over repeated runs, Mumble against Mumble")
    s.add_argument("recordings")
    s.add_argument("--split", choices=("calibration", "evaluation"), default="evaluation")
    s.add_argument("--out")

    s = add("analyse", analyse, "all signal measures of one file as JSON")
    s.add_argument("wav", help="stereo rig recording, or mono output with --reference")
    s.add_argument("--reference")

    s = add("trial", trial, "repeat one case of the self-test and keep its audio")
    s.add_argument("where", choices=("offline", "rig"))
    s.add_argument("fault")
    s.add_argument("case", help="codec setting, or the name of a recording")
    s.add_argument("number", type=int)
    s.add_argument("--recordings", default="out/baseline")
    s.add_argument("--out")

    s = add("calibrate", calibrate, "make new detector limits from calibration speakers")
    s.add_argument("recordings", help="folder with calibration recordings")
    s.add_argument("--hours", type=float, default=3.0)
    s.add_argument("--false-alarm-hours", type=float, default=10.0)
    s.add_argument("--write", action="store_true")
    return p


def main(argv=None):
    args = parser().parse_args(argv)
    try:
        return args.run(args)
    except KeyboardInterrupt:
        return BROKEN
    except Exception as e:
        traceback.print_exc()
        print(f"BROKEN HARNESS, no verdict: {e}", file=sys.stderr)
        return BROKEN


if __name__ == "__main__":
    sys.exit(main())
