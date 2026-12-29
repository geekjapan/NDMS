# SPDX-License-Identifier: AGPL-3.0-only
"""Recalculate the two fixed NDMS source snapshots and the independent feature counts."""

from collections import Counter, defaultdict
from csv import DictReader
from math import sqrt
from pathlib import Path
from statistics import mean, variance

HERE = Path(__file__).resolve().parent
SAMPLE = "source-4080230-d7f4e6c.csv"
FEATURES = "features-86735b51.csv"
# Population and sample sizes in the original allocation order.
STRATA = {
    "UI": (111533, 161),
    "APP": (30828, 44),
    "API": (13813, 20),
    "SCRIPT": (10620, 15),
    "WEB": (4695, 12),
    "ENGINE": (36018, 52),
    "DSP": (56177, 81),
    "IO": (10691, 15),
}
TOTAL = sum(n for n, _ in STRATA.values())


def read(name):
    with (HERE / name).open(encoding="utf-8", newline="") as file:
        return list(DictReader(file))


def group_points(rows):
    grouped = defaultdict(list)
    seen = set()
    for index, row in enumerate(rows, 1):
        domain = row["domain"]
        key = (row["path"], int(row["line"]))
        if int(row["id"]) != index or key in seen or key[1] <= 0:
            raise ValueError(f"Duplicate or invalid sample address at {index}")
        if domain not in STRATA or int(row["population"]) != STRATA[domain][0]:
            raise ValueError(f"Unknown stratum or population at {index}")
        for side in ("before", "after"):
            grade = row[side + "_grade"]
            path, line = row[side + "_ndms_path"], row[side + "_ndms_line"]
            if grade not in {"F", "P", "N"} or not row[side + "_reason_ja"]:
                raise ValueError(f"Invalid judgment at {index} ({side})")
            if grade != "N" and (not path or int(line) <= 0):
                raise ValueError(f"Missing evidence at {index} ({side})")
        grouped[domain].append(row)
        seen.add(key)
    for domain, (_, count) in STRATA.items():
        if len(grouped[domain]) != count:
            raise ValueError(f"Unexpected sample size for {domain}")
    return grouped


def estimate(groups, metric):
    total = sampling_variance = 0.0
    for domain, (population, count) in STRATA.items():
        values = [metric(row) for row in groups[domain]]
        weight = population / TOTAL
        total += weight * mean(values)
        sampling_variance += (
            weight ** 2 * (1 - count / population) * variance(values) / count
        )
    return total, sqrt(sampling_variance)


def report(groups, partial):
    score = {"F": 1.0, "P": partial, "N": 0.0}

    def before(row):
        return score[row["before_grade"]]

    def after(row):
        return score[row["after_grade"]]

    old, _ = estimate(groups, before)
    new, error = estimate(groups, after)
    delta, paired_error = estimate(groups, lambda row: after(row) - before(row))
    print(f"P={partial:.2f}   {old:.3%}  →  {new:.3%}   {100 * delta:+.3f} pt")
    if partial == 0.5:
        print(f"  95%   {new - 1.96 * error:.3%} … {new + 1.96 * error:.3%}")
        print(f"  Δ95%  {100*(delta - 1.96*paired_error):+.3f}"
              f" … {100*(delta + 1.96*paired_error):+.3f} pt")
        direct, _ = estimate(groups, lambda r: after(r) if r["after_ndms_path"].endswith(".rs") else 0)
        print(f"  .rs   {direct:.3%}")


def main():
    rows = read(SAMPLE)
    groups = group_points(rows)
    print(f"Nota {TOTAL:,}   n={len(rows)}   {len({r['path'] for r in rows})} files")
    for side in ("before", "after"):
        print(side, dict(Counter(row[side + "_grade"] for row in rows)))
    print("4080230 → d7f4e6c")
    for partial in (0, 0.25, 0.5, 0.75, 1):
        report(groups, partial)

    features = read(FEATURES)
    if len(features) != 293 or len({f["id"] for f in features}) != 293:
        raise ValueError("Expected 293 unique feature IDs")
    if any(f["status"] not in {"F", "P", "N"} or f["priority"] not in {"0", "1", "2", "3"}
           for f in features):
        raise ValueError("Invalid feature judgment")
    print("86735b51", dict(Counter(f["status"] for f in features)))
    print("priority", dict(Counter(f["priority"] for f in features)))
    print("N", [f["id"] for f in features if f["status"] == "N"])


if __name__ == "__main__":
    main()
