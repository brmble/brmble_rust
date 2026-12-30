"""harness: fetch, selftest, proof, record, report, compare, mute, analyse, trial, calibrate, false-alarms.

Exit codes: 0 pass, 1 a gate failed, 2 the harness itself is broken, its input is invalid, or no gate failed but
there were not enough speakers to prove anything.
After a 2 there is no verdict about the audio at all.
"""

import argparse
import itertools
import json
import sys
import time
import traceback
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PASS, FAILED, BROKEN = 0, 1, 2
NOTHING_PROVEN = BROKEN  # no verdict either


def _stamp(name):
    return ROOT / "out" / f"{name}-{time.strftime('%Y%m%d-%H%M%S')}"


def fetch(args):
    from . import corpus

    print("speech of the lists:", corpus.fetch_vctk(args.false_alarms, args.slr83))
    print("PLC Challenge references:", corpus.fetch_plc_challenge(args.plc_archive))
    also = tuple(corpus.vctk(corpus.SLR83)["splits"]) if args.slr83 else ()
    print("verified files:", corpus.verify(args.false_alarms, also))
    return PASS


def _recordings(args, split, **kw):
    """Checked recordings. Whether they may be used follows from each run.json, not from the command line."""
    from . import proof, rig

    for _, r in rig.find_runs(args.recordings):
        proof.allow(r["split"], {c["speaker"] for c in r.get("material", {}).get("clips", [])})
    return rig.session(args.recordings, split, args.workers, **kw)


def selftest(args):
    from . import corpus, proof, report, rig, trials
    from . import selftest as test

    proof.allow(args.split, corpus.speakers(args.split))
    corpus.verify()
    out = Path(args.out) if args.out else _stamp("selftest")
    found, rehearsal = [], args.split == "evaluation" and not args.offline
    if rehearsal and args.speakers is not None:
        raise proof.ProofError("the rehearsal is judged as a whole, so without --speakers")
    if args.recordings:
        found, _ = _recordings(args, args.split)
    elif not args.offline:
        plans = [rig.speaker_plan(v, args.split) for v in trials.VARIANTS]
        plan = proof.recordings(args.split) if rehearsal else rig.interleave(*plans)
        rig.record_plan(out / "recordings", plan, parallel=args.parallel)
        found, _ = rig.session(out / "recordings", args.split, args.workers)
    if rehearsal:
        proof.check_recordings(found, args.split)
    r = report.rounded(test.run(found, args.split, args.speakers, args.workers))
    r |= {"limits_sha256": proof.limits_sha256(), "commit": proof.commit()}
    return _judged(r, out)


def the_proof(args):
    """No options: a file in config/ says what happens. The verdict is in there before it is shown."""
    from . import proof, report

    r, out = proof.run("proof" if args.once == "proof" else proof.next_rehearsal())
    return _judged(report.rounded(r), out)


def _judged(r, out):
    from . import report

    report.write(out, r, report.selftest_md(r))
    for g in r["gates"]:
        if g["state"] == "failed":
            print(f"{'FAILED' if g['decides'] else 'only published:'} {g['id']}: {g['value']}, limit {g['limit']}")
    if few := sum(g["state"] == "unproven" and g["decides"] for g in r["gates"]):
        print(f"{few} gates: enough was found, but there were too few speakers to prove it")
    result = r.get("rehearsal", {"result": r["status"], "why": []})
    print(*result["why"], f"{result['result']}: {out / 'report.md'}", sep="\n")
    return {"pass": PASS, "fail": FAILED}.get(result["result"], NOTHING_PROVEN)


def record(args):
    from . import corpus, proof, rig

    proof.allow(args.split)
    corpus.verify(False, (args.split,))
    env = dict(e.partition("=")[::2] for e in args.env)
    if args.per_speaker:
        plans = [rig.speaker_plan(v, args.split, args.per_speaker) for v in args.variant]
    else:
        plans = [rig.plan(v, args.split, args.seeds, args.repeats, args.first_seed) for v in args.variant]
    out = args.out or _stamp("recordings")
    done = rig.record_plan(out, rig.interleave(*plans), args.seconds, args.parallel, netem=args.netem, env=env)
    print(f"{len(done)} valid recordings in {done[0].parents[1]}")
    return PASS


def baseline(args):
    from . import baseline, proof, report

    proof.allow(args.split)
    found, shares = _recordings(args, args.split, any_network=True)
    r = report.rounded(baseline.report(found, args.workers))
    r["sessions"] = shares
    out = report.write(args.out or _stamp("baseline"), r, report.baseline_md(r))
    print(out / "report.md")
    return PASS if r["status"] == "pass" else FAILED


def compare(args):
    from . import compare as four
    from . import corpus, proof, report, rig

    proof.allow(args.split)
    root = args.recordings or args.out or _stamp("compare")
    if not args.recordings:
        if not args.commit and not args.explain:
            raise ValueError("--commit says which Brmble to compare")
        corpus.verify()
        env = dict(e.partition("=")[::2] for e in args.env)
        if args.explain:
            runs = four.plan(four.explained(args.mumble), args.split, args.texts, args.order)
            rig.record_plan(root, runs, None, args.parallel, netem=args.netem, env=env)
            print(f"recorded in {root}. The report of a comparison takes it when it lies beside its other sessions")
            return PASS
        runs = four.plan(four.combinations(args.mumble, args.brmble), args.split, args.texts, args.order)
        rig.record_plan(root, runs, None, args.parallel, rig.build_brmble(args.commit), netem=args.netem, env=env)
    args.recordings = root
    found, shares = _recordings(args, args.split, any_network=True)
    r = report.rounded(four.report(found, args.workers))
    r["sessions"] = shares
    out = report.write(args.out or root, r, report.compare_md(r))
    print(f"{r['status']}: {out / 'report.md'}")
    return {"pass": PASS, "fail": FAILED}.get(r["status"], NOTHING_PROVEN)


def mute(args):
    from . import corpus, mute_check, mute_report, mute_rig, report

    root = args.recordings or args.out or _stamp("mute")
    if not args.recordings:
        if not args.commit:
            raise ValueError("--commit says which Brmble to record")
        corpus.verify()
        runs = mute_report.plan([k for k in args.kind if k != "young"], args.route, args.number)
        runs += mute_report.young_plan(args.route) if "young" in args.kind else []
        mute_report.record_plan(root, runs, mute_rig.build(args.commit), args.trial)
    r = mute_report.report(root, args.jobs)
    out = report.write(args.out or root, r, mute_report.markdown(r))
    print(f"{r['status']}: {out / 'report.md'}")
    return mute_check.exit_code("judge", r["status"])


def mute_account(args):
    from . import mute_account, mute_check, report

    r = mute_account.of_all(args.recordings, args.jobs)
    # Not next to the report of the judge, which has the same name.
    out = report.write(args.out or Path(args.recordings) / "account", r, mute_account.markdown(r))
    print(f"{r['status']}: {out / 'report.md'}")
    return mute_check.exit_code("account", r["status"])


def mute_check(args):
    from . import mute_check

    return max(mute_check.run(args.recordings, args.jobs, args.encoder).values())


def mute_session(args):
    from . import corpus, mute_session, mute_verdict, report

    corpus.verify()
    if args.plan:
        good, *faults = args.plan
        print(f"the plan is fixed: {mute_session.write_plan(good, faults)}")
    elif args.record:
        print(f"the plan is {mute_session.plan_hash()}")
        print(f"recorded. {mute_session.FILES} is {mute_session.record(args.record)}, and has to be committed now")
    elif args.open:
        mute_session.open_sealed(args.open)
    elif args.verdict:
        r = mute_verdict.run(args.verdict, args.jobs)
        out = report.write(Path(args.verdict) / "verdict", r, mute_verdict.markdown(r))
        print(f"{r['status']}: {out / 'report.md'}")
        return {"green": PASS, "red": FAILED}.get(r["status"], NOTHING_PROVEN)
    else:
        mute_session.check_plan()
        print(f"everything here is as in the plan: {mute_session.plan_hash()}")
    return PASS


def mute_starts(args):
    from . import corpus, mute_starts, report

    out = Path(args.out or _stamp("mute-starts"))
    if args.merge:
        r = mute_starts.merged([json.loads(Path(path).read_text()) for path in args.merge])
    else:
        corpus.verify()
        scenes = mute_starts.make(out / "scenes", args.count, args.seed)
        r = mute_starts.run(out / "scenes", args.sent, scenes, args.jobs) | {"about": scenes}
    out = report.write(out, r, mute_starts.markdown(r))
    print(f"{r['status']}: {out / 'report.md'}")
    return PASS if r["status"] == "all found" else FAILED


def analyse(args):
    import soundfile as sf

    from .analysis import analyse as run
    from .analysis import split
    from .report import rounded

    x, sr = sf.read(args.wav)
    if sr != 48000:
        raise ValueError("48 kHz expected")
    if args.reference:
        ref, sr = sf.read(args.reference)
        if sr != 48000:
            raise ValueError("48 kHz expected")
    else:
        ref, x = split(x)
    print(json.dumps(rounded(run(ref, x)[1]), indent=1))
    return PASS


def trial(args):
    """Repeat one case of the self-test and keep its audio. The key is the one in the report."""
    import soundfile as sf

    from . import proof, report, rig, trials
    from .config import limits

    lim = limits()
    name, *rest = args.key.split("/")
    if name in trials.OFFLINE:
        proof.allow(args.split)
        speaker, piece = rest[0], int(rest[1])
        case, kind, key = trials.offline_case(args.split, speaker, piece, name), name, (name, speaker, piece)
        beside = trials.level_once_more(case)
    else:
        if not args.recordings:
            raise ValueError(f"{name} is not a codec, so --recordings must say where it is")
        runs = {f.parent.name: (f, r) for f, r in _recordings(args, None)[0]}
        if name not in runs:
            raise rig.RigError(f"no valid recording {name} in {args.recordings}")
        folder, r = runs[name]
        key = (name, int(rest[0]))
        case, kind = trials.rig_case(folder, r, key[1]), f"rig-{r['variant']}"
        other = trials.same_speech(runs.values())[folder, key[1]]
        beside = trials.recorded_level(*other) if other else None
    clean = trials.clean(case, lim["detectors"])
    if not trials.has_output(clean):
        print(f"{args.key}: {trials.NO_OUTPUT}")
        return FAILED
    got = trials.fault_trial(case, args.fault, key, lim["detectors"], lim["ranges"][kind], clean, beside)
    if "skipped" in got:
        print(f"{args.key}: no place for {args.fault}: {got['skipped']}")
        return NOTHING_PROVEN
    y, marks, measured = trials.inject(case, args.fault, key, clean["events"], lim["detectors"])
    out = Path(args.out or _stamp("trial"))
    out.mkdir(parents=True, exist_ok=True)
    for name, x in (("input", case.ref), ("clean", case.deg), ("fault", y)):
        sf.write(out / f"{name}.wav", x, 48000, subtype="PCM_16")
    full = got | {"marks": marks, "events_before": clean["events"], "measures": measured}
    (out / "trial.json").write_text(json.dumps(report.rounded(full), indent=1))
    print(json.dumps(report.rounded(got), indent=1))
    print(out)
    return PASS if got.get("found") != (args.fault in trials.CONTROLS) else FAILED


def calibrate(args):
    from . import calibrate as cal
    from . import config, corpus, rig, trials

    corpus.verify()
    found = []
    for folder in args.recordings:
        for _, r in (more := _recordings(argparse.Namespace(recordings=folder, workers=args.workers), None)[0]):
            if r["split"] not in cal.WHOLE_PIECES:
                raise rig.RigError(f"{folder} has speech of {r['split']}, and no limit may come from that")
        found += more
    if {(r["split"], r["variant"]) for _, r in found} != set(itertools.product(cal.WHOLE_PIECES, trials.VARIANTS)):
        raise rig.RigError(f"calibration needs recordings of {trials.VARIANTS} with the speech of {cal.WHOLE_PIECES}")
    new = json.loads(config.PATH.read_text()) | cal.calibrate(found, args.workers)
    print(json.dumps({k: new[k] for k in ("detectors", "calibration")}, indent=1))
    return _write_limits(args, new)


def false_alarms(args):
    """Limits come first and are then judged on other speakers: never the other way round."""
    from . import proof

    got = proof.count(args.reason, args.workers)
    print(json.dumps({c: v["kinds"] for c, v in got["codecs"].items()}, indent=1))
    print("written: limits.json and false-alarms.json. The hash of the limits is another one now")
    return PASS


def _write_limits(args, new):
    from . import config
    from .report import rounded

    if args.write:
        config.PATH.write_text(json.dumps(rounded(new), indent=1) + "\n", newline="\n")
        print(f"written: {config.PATH}. Freezing limits is an owner decision.")
    return PASS


def sieve(args):
    from . import closed, corpus, report
    from . import sieve as other

    closed.allow(args.split)
    other.asked(args.split, args.pieces)
    corpus.verify(False, (args.split,) if args.split in closed.CHECKS else ())
    r = report.rounded(other.run(args.split, args.pieces, args.workers))
    out = Path(args.out) if args.out else _stamp("sieve")
    out.mkdir(parents=True, exist_ok=True)
    (out / "sieve.json").write_text(json.dumps(r, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(other.text(r), f"written: {out}", sep="\n")
    return FAILED if r["refused"] else PASS


def collection(args):
    from . import collection as other
    from . import corpus, proof, report

    if args.calibration:
        corpus.verify()
        lim, rows = other.calibration(args.workers)
        print(json.dumps(report.rounded({"limits": lim, "pieces": rows}), indent=1))
        return PASS
    proof.allow(other.SPLIT)
    proof.require_committed(other.SPLIT)
    corpus.verify(False, (other.SPLIT,))
    r = other.check(args.recordings, args.workers)
    out = Path(args.out) if args.out else _stamp("collection")
    out.mkdir(parents=True, exist_ok=True)
    (out / "collection.json").write_text(json.dumps(r, indent=1) + "\n", encoding="utf-8", newline="\n")
    print(
        json.dumps({k: r[k] for k in ("beyond", "stored_otherwise", "medians", "outside", "level")}, indent=1),
        f"{r['result']}: {out}",
        sep="\n",
    )
    return PASS if r["result"] == "pass" else FAILED


def second_limit(args):
    from . import calibrate, swaps
    from .config import limits

    limit, added, pieces = calibrate.second_limit(args.workers)
    print(f"{pieces} pieces. Events that it adds, by limit in dB:")
    print(", ".join(f"{x:.1f}: {n}" for x, n in zip(calibrate.SECOND_LIMITS, added, strict=True) if n))
    now = limits()["detectors"][swaps.LIMIT]
    print(f"the rule gives {limit} dB, and limits.json has {now} dB")
    return PASS if limit == now else FAILED


def parser():
    from . import closed

    p = argparse.ArgumentParser(
        prog="harness", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    sub = p.add_subparsers(required=True)

    def add(name, f, text):
        s = sub.add_parser(name, help=text)
        s.set_defaults(run=f)
        s.add_argument("--workers", type=int, help="parallel processes; default all but two")
        return s

    s = add("fetch", fetch, "download the speech material, 950 MB once")
    s.add_argument("--false-alarms", action="store_true", help="900 MB more, only needed for `false-alarms`")
    s.add_argument("--slr83", action="store_true", help="445 MB more, slowly, only needed for `rehearsal`")
    s.add_argument("--plc-archive", help="use a downloaded blind_set_reference.tar.gz")

    s = add("selftest", selftest, "prove that the harness finds every fault")
    how = s.add_mutually_exclusive_group()
    how.add_argument("--offline", action="store_true", help="without the rig, so only the offline gates")
    how.add_argument("--recordings", help="use recordings that exist already, one per speaker and variant")
    s.add_argument(
        "--split", choices=("calibration", "evaluation", "proof"), default="proof",
        help="calibration while developing, evaluation for the rehearsal of the proof",
    )  # fmt: skip
    s.add_argument("--speakers", type=int, help="use fewer. That is quicker, but too little to pass")
    s.add_argument("--parallel", type=int, default=4, help="recordings at the same time")
    s.add_argument("--out")

    s = sub.add_parser("proof", help="the one self-test on unused speakers, as config/proof.json declares it")
    s.set_defaults(run=the_proof, once="proof")

    s = sub.add_parser("rehearsal", help="the proof once before, on other speakers. The rules say which list is next")
    s.set_defaults(run=the_proof, once="rehearsal")

    s = add("record", record, "record official Mumble in the rig, in real time")
    s.add_argument("--variant", nargs="+", default=["tuned"])
    s.add_argument("--split", choices=("calibration", "evaluation", *closed.CHECKS, "proof"), default="evaluation")
    s.add_argument("--per-speaker", type=int, metavar="N", help="N recordings of every speaker, not mixed speech")
    s.add_argument("--seeds", type=int, default=10, help="different inputs per variant")
    s.add_argument("--repeats", type=int, default=2, help="runs per input")
    s.add_argument("--first-seed", type=int, default=0)
    s.add_argument("--seconds", type=int, default=60)
    s.add_argument("--parallel", type=int, default=1, help="recordings at the same time. Not for comparing delay")
    s.add_argument("--netem", help="tc netem arguments, applied per hop")
    s.add_argument("--env", nargs="*", default=[], metavar="NAME=VALUE", help="passed to rig/run.sh: the proxy hook")
    s.add_argument("--out")

    s = add("report", baseline, "spread over repeated runs, Mumble against Mumble")
    s.add_argument("recordings")
    s.add_argument("--split", choices=("calibration", "evaluation", "proof"), default="evaluation")
    s.add_argument("--out")

    s = add("compare", compare, "Brmble in the place of official Mumble, in all four combinations. No verdict yet")
    s.add_argument("--recordings", help="report about a folder that exists, with one or more sessions")
    s.add_argument("--commit", help="of Brmble. It is built once")
    s.add_argument("--mumble", default="tuned", help="settings of official Mumble, from rig/settings")
    s.add_argument("--brmble", default="brmble-40k-10ms", help="bit rate and packet length of Brmble")
    s.add_argument(
        "--explain", action="store_true",
        help="record Mumble that may not make speech louder beside Mumble as it is, instead of the four combinations",
    )  # fmt: skip
    # The evaluation speakers stay unused until the owner decides about the rehearsal (document 03, section 8.4).
    s.add_argument("--split", choices=("calibration",), default="calibration")
    s.add_argument("--texts", type=int, default=1, help="recordings of every speaker, each in all combinations")
    s.add_argument("--parallel", type=int, default=1, help="recordings at the same time. Not for comparing delay")
    s.add_argument("--order", type=int, default=1, help="another number gives another random order")
    s.add_argument("--netem", help="tc netem arguments, applied per hop")
    s.add_argument("--env", nargs="*", default=[], metavar="NAME=VALUE", help="passed to rig/run.sh: the proxy hook")
    s.add_argument("--out")

    s = sub.add_parser("mute", help="does anybody hear what is said while the app says that you are muted?")
    s.set_defaults(run=mute)
    s.add_argument("--recordings", help="judge a folder that exists")
    s.add_argument("--commit", help="of Brmble. It is built once")
    kinds = ("mute", "key", "changes", "young")
    s.add_argument("--kind", nargs="+", choices=kinds, default=kinds)
    s.add_argument("--route", nargs="+", choices=("udp", "tunnel"), default=("udp", "tunnel"))
    s.add_argument("--number", type=int, help="at most so many recordings of each kind. Too few for a verdict")
    s.add_argument("--jobs", type=int, default=1, help="recordings that are judged at the same time")
    s.add_argument("--trial", metavar="WHY", help="these recordings count for nothing, and may be made at any time")
    s.add_argument("--out")

    s = add("mute-account", mute_account, "where is the sound of every packet of these recordings from?")
    s.add_argument("recordings", help="a folder with recordings of `mute`")
    s.add_argument("--jobs", type=int, default=1, help="recordings at the same time")
    s.add_argument("--out")

    s = add("mute-check", mute_check, "`mute --recordings` and `mute-account` in the image in which the talker ran")
    s.add_argument("recordings", help="a folder with recordings of `mute`")
    s.add_argument("--jobs", type=int, default=1, help="recordings at the same time")
    s.add_argument("--encoder", help="libencoder.so of the program, if it is not next to it")

    s = add("mute-session", mute_session, "a session of `mute` by a plan that was fixed before. Checks the plan, or:")
    s.add_argument("--jobs", type=int, default=1, help="recordings that are judged at the same time")
    s = s.add_mutually_exclusive_group()
    s.add_argument("--plan", nargs=9, metavar="COMMIT", help="fix the plan: the program, and faults 1 to 8")
    s.add_argument("--record", metavar="FOLDER", help="make the recordings and seal them. Shows nothing of them")
    s.add_argument("--open", metavar="FOLDER", help="let the frozen judge and account look at them")
    s.add_argument("--verdict", metavar="FOLDER", help="let both look at all of them, once, and say what the plan asks")

    s = add("mute-starts", mute_starts, "does the search of `mute-account` find the start of every utterance?")
    s.add_argument("--sent", help="the program examples/sent of brmble-testkit")
    s.add_argument("--count", type=int, default=20, help="how many scenes")
    s.add_argument("--seed", type=int, default=1, help="another number makes other scenes")
    s.add_argument("--jobs", type=int, default=1, help="scenes at the same time")
    s.add_argument("--merge", nargs="+", metavar="JSON", help="the reports of several of these as one")
    s.add_argument("--out")

    s = add("analyse", analyse, "all signal measures of one file as JSON")
    s.add_argument("wav", help="stereo rig recording, or mono output with --reference")
    s.add_argument("--reference")

    s = add("trial", trial, "repeat one case of the self-test and keep its audio")
    s.add_argument("fault")
    s.add_argument("key", help="codec/speaker/piece, or recording/part")
    s.add_argument(
        "--split", choices=("calibration", "evaluation", *closed.REHEARSALS, "proof"), default="calibration",
        help="of the speaker, for a codec",
    )  # fmt: skip
    s.add_argument("--recordings", help="where the recording is, for one of the rig")
    s.add_argument("--out")

    s = add("calibrate", calibrate, "make new detector limits from calibration speakers")
    s.add_argument("recordings", nargs="+", help="folders with recordings of the calibration and evaluation speakers")
    s.add_argument("--write", action="store_true")

    s = add("sieve", sieve, "which files of a source have a flaw, and stay out of every draw. Dry, on used speech")
    s.add_argument("split", choices=("calibration", *closed.CHECKS))
    s.add_argument("--pieces", type=int, required=True, help="so many must be left of every speaker, in this trial")
    s.add_argument("--out")

    s = add(
        "collection", collection, "whether SLR83 has something that disturbs a measure, on its speakers of `check-2`"
    )
    how = s.add_mutually_exclusive_group(required=True)
    how.add_argument("--recordings", help="six recordings of each of these speakers with every variant of Mumble")
    how.add_argument("--calibration", action="store_true", help="what they are held against, from used speech of VCTK")
    s.add_argument("--out")

    add("second-limit", second_limit, "make the limit of the second detector again, by its rule. It changes nothing")

    s = add("false-alarms", false_alarms, "count false alarms of the present limits in ten hours of unused speech")
    s.add_argument("--reason", help="why it is counted again. It stays in config/false-alarms.json")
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
