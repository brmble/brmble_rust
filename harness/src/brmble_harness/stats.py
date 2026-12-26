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


def paired_interval(differences, groups, rounds=5000, seed=0):
    """Mean difference with its 95% bootstrap interval. Whole groups are drawn, because clips that share a
    speaker or a run are not independent."""
    d, g = np.asarray(differences, float), np.asarray(groups)
    names = np.unique(g)
    if len(names) < 2:
        raise ValueError("an interval needs at least two independent groups")
    sums = np.array([d[g == n].sum() for n in names])
    sizes = np.array([(g == n).sum() for n in names])
    pick = np.random.default_rng(seed).integers(len(names), size=(rounds, len(names)))
    means = sums[pick].sum(1) / sizes[pick].sum(1)
    low, high = np.percentile(means, [2.5, 97.5])
    return {
        "mean": float(d.mean()),
        "low": float(low),
        "high": float(high),
        "sd": float(d.std(ddof=1)),
        "n": len(d),
        "groups": len(names),
    }


def pairs_needed(sd, margin=0.10, power=1 - 0.05 / 18, both_directions=True):
    """Pairs for a sound harness to pass one non-inferiority gate, as in spikes/audio-research/samplesize.py."""
    from statistics import NormalDist

    z = NormalDist().inv_cdf
    p = 1 - (1 - power) / 2 if both_directions else power
    return math.ceil(((z(0.975) + z(p)) * sd / margin) ** 2)
