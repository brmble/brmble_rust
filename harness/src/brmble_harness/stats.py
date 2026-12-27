"""The statistics of docs/research/03, section 7.1."""

import math
from fractions import Fraction

import numpy as np
from scipy.stats import beta, chi2, poisson, t


def at_least(hits, trials, share):
    """hits / trials >= share, without rounding."""
    return trials > 0 and hits >= Fraction(str(round(share, 6))) * trials


def lower_limit(units, confidence=0.95):
    """One-sided lower limit of a detection rate, from (hits, trials) per independent unit: a speaker.

    Trials within a unit are not independent. Without a miss nothing shows how much they have in common, so
    then only the units count. With misses the spread between units gives the effective number of trials
    (Korn and Graubard), and the limit is that of Clopper and Pearson. A miss never raises the limit.
    """
    units = [(h, n) for h, n in units if n]
    m, hits, n = len(units), sum(h for h, _ in units), sum(n for _, n in units)
    if not hits:
        return 0.0
    without_a_miss = (1 - confidence) ** (1 / m)
    if hits == n:
        return without_a_miss
    if m < 2:
        return 0.0
    rate = hits / n
    spread = m / (m - 1) * sum((h - rate * k) ** 2 for h, k in units) / n**2
    independent = rate * (1 - rate) / (n - 1)
    size = n * independent / spread * (t.ppf(0.975, n - 1) / t.ppf(0.975, m - 1)) ** 2 if spread else n
    size = min(size, n)
    return min(without_a_miss, float(beta.ppf(1 - confidence, rate * size, (1 - rate) * size + 1)))


def proven(units, share=0.95):
    return lower_limit(units) >= share


def rate_upper(count, hours, confidence=0.95):
    """One-sided upper limit of an event rate per hour."""
    return float(chi2.ppf(confidence, 2 * (count + 1)) / 2 / hours)


def grouped_rate_upper(counts, hours):
    """(upper limit of the rate per hour, dispersion) from the events and hours of every speaker.

    Events that come in clusters say less than their number. Their variance between speakers, relative to that of
    independent events, shrinks both the count and the hours.
    """
    counts, hours = np.asarray(counts, float), np.asarray(hours, float)
    total = counts.sum()
    if not total or len(counts) < 2:
        return rate_upper(total, hours.sum()), 1.0
    want = total * hours / hours.sum()
    dispersion = max(1.0, float(((counts - want) ** 2 / want).sum() / (len(counts) - 1)))
    return rate_upper(total / dispersion, hours.sum() / dispersion), dispersion


def allowance(count, hours, rate=None):
    """Smallest count that a one-hour run exceeds with a chance of at most 1% (section 7.2)."""
    rate = rate_upper(count, hours) if rate is None else rate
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
