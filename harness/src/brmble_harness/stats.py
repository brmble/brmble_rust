"""The statistics of docs/research/03, section 7.1."""

import math

import numpy as np
from scipy.stats import beta, chi2, poisson


def share_interval(hits, trials, confidence=0.95):
    """Exact (Clopper-Pearson) interval for a detection rate."""
    if not trials:
        return 0.0, 1.0
    a = (1 - confidence) / 2
    low = beta.ppf(a, hits, trials - hits + 1) if hits else 0.0
    high = beta.ppf(1 - a, hits + 1, trials - hits) if hits < trials else 1.0
    return float(low), float(high)


def rate_upper(count, hours, confidence=0.95):
    """One-sided upper limit of an event rate per hour."""
    return float(chi2.ppf(confidence, 2 * (count + 1)) / 2 / hours)


def allowance(count, hours):
    """Smallest count that a one-hour run exceeds with a chance of at most 1% (section 7.2)."""
    rate = rate_upper(count, hours)
    n = 0
    while poisson.sf(n, rate) > 0.01:
        n += 1
    return n


def paired_interval(differences, factors, may_be_fixed=("trace",), rounds=5000, seed=0):
    """Mean difference with its 95% bootstrap interval, drawn by speaker, trace and run together (section 7.1).

    `factors` is {name: level of each difference}. Differences that share a level of any factor are not
    independent, and a speaker can come back in many runs. So every factor is drawn on its own, and a
    difference counts as often as the product of its levels was drawn. With one factor this is the usual
    bootstrap of whole groups. A factor with a single level cannot be drawn: the result then holds for that
    level only, which is accepted for `may_be_fixed`.
    """
    d = np.asarray(differences, float)
    levels = {k: np.unique(np.asarray(v), return_inverse=True)[1] for k, v in factors.items()}
    count = {k: int(v.max()) + 1 if len(v) else 0 for k, v in levels.items()}
    for k, n in count.items():
        if n < 2 and k not in may_be_fixed:
            raise ValueError(f"an interval needs at least two independent levels of {k}")
    rng, weight = np.random.default_rng(seed), np.ones((rounds, len(d)))
    for k, n in count.items():
        if n > 1:
            weight *= rng.multinomial(n, np.full(n, 1 / n), size=rounds)[:, levels[k]]
    total = weight.sum(1)
    means = (weight @ d)[total > 0] / total[total > 0]
    low, high = np.percentile(means, [2.5, 97.5])
    return {
        "mean": float(d.mean()),
        "low": float(low),
        "high": float(high),
        "sd": float(d.std(ddof=1)),
        "n": len(d),
        "levels": count,
    }


def pairs_needed(sd, margin=0.10, power=1 - 0.05 / 18, both_directions=True):
    """Pairs for a sound harness to pass one non-inferiority gate, as in spikes/audio-research/samplesize.py."""
    from statistics import NormalDist

    z = NormalDist().inv_cdf
    p = 1 - (1 - power) / 2 if both_directions else power
    return math.ceil(((z(0.975) + z(p)) * sd / margin) ** 2)
