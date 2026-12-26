"""Sample sizes for the paired quality gates and for the A-against-A self-test.

Assumptions: independent pairs, normally distributed mean difference, true difference zero,
known standard deviation, two-sided 95% interval. Shared speakers, traces or runs need more.
The split over gates is a Bonferroni bound, so it holds for any correlation between gates.
"""
from math import ceil, exp, factorial, log, sqrt
from statistics import NormalDist

N = NormalDist()
Z95 = N.inv_cdf(0.975)
MARGIN = 0.10
SDS = (0.17, 0.39, 0.59)


def one_direction(sd, power):
    """n so that an equal engine passes one non-inferiority gate with this probability."""
    return ceil(((Z95 + N.inv_cdf(power)) * sd / MARGIN) ** 2)


def both_directions(sd, power):
    """n so that identical clients pass the gate in both directions with this probability."""
    return ceil(((Z95 + N.inv_cdf(1 - (1 - power) / 2)) * sd / MARGIN) ** 2)


def pass_both(sd, n):
    return 2 * N.cdf(MARGIN * sqrt(n) / sd - Z95) - 1


if __name__ == "__main__":
    print("one direction, per gate")
    for label, p in (("90%", 0.90), ("99%", 0.99), ("95% over 32 gates", 1 - 0.05 / 32)):
        print("  %-20s %.5f" % (label, p), {sd: one_direction(sd, p) for sd in SDS})
    print("A against A, both directions, 95% over 18 gates")
    p = 1 - 0.05 / 18
    print("  per gate %.5f" % p, {sd: both_directions(sd, p) for sd in SDS})
    print("  18 gates with the release size instead, if independent:",
          {sd: round(pass_both(sd, one_direction(sd, 1 - 0.05 / 32)) ** 18, 4) for sd in SDS})
    print("burst-loss gate: mean >= 0.15 and interval above 0, n for sd at 95% over 32 gates")
    for sd in SDS:
        n = one_direction(sd, 1 - 0.05 / 32)
        se = sd / sqrt(n)
        print("  sd %.2f n %d:" % (sd, n), {t: round(1 - N.cdf((max(0.15, Z95 * se) - t) / se), 4) for t in (0.10, 0.15, 0.20, 0.25, 0.30)})
    print("latency gate: runs per client for +5 ms, 95% over 32 gates, by sd of the run medians")
    print(" ", {sd: ceil(2 * ((Z95 + N.inv_cdf(1 - 0.05 / 32)) * sd / 5) ** 2) for sd in (2, 3.5, 5)})
    print("dropout allowance: 0 false alarms in 10 h of known-good audio")
    rate = -log(0.05) / 10
    tail = [1 - sum(exp(-rate) * rate**k / factorial(k) for k in range(a + 1)) for a in range(4)]
    print("  upper 95%% rate %.2f per hour, chance of more than 0, 1, 2, 3 in one hour:" % rate, [round(t, 4) for t in tail])
