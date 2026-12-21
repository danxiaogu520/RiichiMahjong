"""Print a GitHub job summary using only comparable archived medians."""

from pathlib import Path
import re
from statistics import median
import sys


def read(path):
    suite = compiler = ""
    rows = {}
    for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith("rustc "):
            compiler = line
        if match := re.match(r"(\w+ suite v\d+)", line):
            suite = match[1]
        if match := re.match(r"(\w+)\s+median\s+([\d.]+) ns/op", line):
            digest = re.search(r"\bin ([0-9a-f]+)\b", line)
            key = (match[1], compiler, suite, digest[1] if digest else "")
            rows[key] = float(match[2])
    return rows


def report(current, history):
    if not current:
        raise ValueError("No current benchmark rows found")
    print("## Benchmark medians\n")
    print(f"Compared with {len(history)} archived main runs. Lower is faster. "
          "Shared runners vary, so changes are informational.\n")
    print("| Metric | Current ns/op | Main median ns/op | Runs | Change |")
    print("| --- | ---: | ---: | ---: | ---: |")
    for key, value in current.items():
        values = [run[key] for run in history if run.get(key, 0) > 0]
        baseline = median(values) if values else None
        old = f"{baseline:,.1f}" if baseline else "n/a"
        change = f"{value / baseline - 1:+.1%}" if baseline else "new"
        print(f"| {key[0]} | {value:,.1f} | {old} | {len(values)} | {change} |")


if __name__ == "__main__":
    files = sorted(Path(sys.argv[2]).rglob("algorithm-perf.txt"))
    report(read(Path(sys.argv[1])), [read(path) for path in files])
