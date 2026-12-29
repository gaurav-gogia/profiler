"""Writes reference values for the statistics of highwater, calculated with SciPy.

Run it by hand after changing the statistics, not in CI:

    python scripts/stats_reference.py > crates/highwater/tests/data/stats_reference.json
"""

import itertools
import json

import numpy as np
import scipy
from scipy import stats

SEED = 20261229
RESAMPLES = 200_000


def groups(rng):
    """Pairs of groups: name, baseline, candidate."""
    yield "separate", [1.0, 2.0, 3.0, 4.0, 5.0], [6.0, 7.0, 8.0, 9.0, 10.0]
    yield "overlapping", [1.1, 2.7, 3.2, 4.8, 5.9, 6.1], [2.2, 3.9, 5.1, 6.6, 7.4]
    yield "ties", [3.0, 3.0, 4.0, 5.0, 5.0, 6.0, 7.0], [4.0, 5.0, 6.0, 6.0, 8.0, 8.0, 9.0]
    yield "skewed", np.round(100 + 4 * rng.lognormal(0, 0.8, 10), 3).tolist(), np.round(
        104 + 4 * rng.lognormal(0, 0.8, 10), 3
    ).tolist()
    yield "large", np.round(rng.normal(50, 3, 40), 3).tolist(), np.round(rng.normal(51, 3, 30), 3).tolist()


def median_interval(rng, statistic, *samples):
    draws = [np.median(rng.choice(s, (RESAMPLES, len(s))), axis=1) for s in samples]
    return np.quantile(statistic(*draws), [0.025, 0.975]).tolist()


def pair(rng, name, a, b):
    has_ties = len(set(a + b)) < len(a) + len(b)
    exact = not has_ties and len(a) * len(b) <= 400
    test = stats.mannwhitneyu(b, a, method="exact" if exact else "asymptotic")
    return {
        "name": name,
        "a": a,
        "b": b,
        "median_a": float(np.median(a)),
        "sd_a": float(np.std(a, ddof=1)),
        "interval_a": median_interval(rng, lambda m: m, a),
        "ratio_interval": median_interval(rng, lambda x, y: y / x, a, b),
        "p": float(test.pvalue),
        "cliffs_delta": float(2 * test.statistic / (len(a) * len(b)) - 1),
    }


def s_statistic(values):
    return sum(np.sign(y - x) for x, y in itertools.combinations(values, 2))


def trend(name, values, tolerance):
    if len(set(values)) == len(values):
        p = stats.kendalltau(range(len(values)), values, method="exact").pvalue
    else:
        # The exact answer for ties: compare with every possible order.
        s = abs(s_statistic(values))
        orders = [abs(s_statistic(order)) >= s for order in itertools.permutations(values)]
        p = np.mean(orders)
    return {"name": name, "values": values, "p": float(p), "tolerance": tolerance}


def rounds(rng, name, a, b, by_ratio=True):
    """Two sides that were measured in the same rounds."""
    a, b = np.array(a), np.array(b)
    differences = np.log(b / a) if by_ratio else b - a
    # Trying every combination of signs is exact, also with ties.
    test = stats.wilcoxon(differences, zero_method="wilcox", method=stats.PermutationMethod(n_resamples=np.inf))
    case = {"name": name, "a": a.tolist(), "b": b.tolist(), "p": float(test.pvalue)}
    if by_ratio:
        case["ratio"] = float(np.median(b / a))
        case["interval"] = median_interval(rng, lambda m: m, b / a)
    return case


def paired_cases(rng):
    drift = np.linspace(100, 160, 12)
    noise = lambda: rng.lognormal(0, 0.03, 12)
    yield rounds(rng, "drift", np.round(drift * noise(), 3), np.round(drift * 0.97 * noise(), 3))
    yield rounds(rng, "same", np.round(drift * noise(), 3), np.round(drift * noise(), 3))
    # A size of zero has no ratio, so the plain differences are tested. Some are equal, one is zero.
    yield rounds(rng, "ties", [0.0, 5, 5, 6, 7, 7, 8, 9], [2.0, 7, 4, 9, 7, 9, 12, 14], by_ratio=False)


def main():
    rng = np.random.default_rng(SEED)
    pairs = [pair(rng, *group) for group in groups(rng)]
    trends = [
        trend("rising", [1.0, 2.0, 4.0, 3.0, 5.0, 7.0, 6.0, 8.0, 9.0, 10.0], 1e-9),
        trend("falling", [9.5, 9.1, 9.3, 8.0, 8.2, 7.7, 7.9, 6.0], 1e-9),
        trend("weak",[3.0, 1.0, 4.0, 1.5, 5.0, 9.0, 2.0, 6.0, 5.5, 3.5, 8.0, 7.0], 1e-9),
        # The program uses an approximation here.
        trend("ties", [1.0, 1.0, 2.0, 2.0, 3.0, 2.0, 4.0, 4.0], 0.01),
    ]
    versions = {"scipy": scipy.__version__, "numpy": np.__version__}
    paired = list(paired_cases(rng))
    print(json.dumps({"made_with": versions, "pairs": pairs, "trends": trends, "rounds": paired}, indent=1))


if __name__ == "__main__":
    main()
