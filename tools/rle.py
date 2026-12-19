#!/usr/bin/env python3
"""Run-length analysis of 1-D barcode rows, for deriving ground-truth module
patterns from a rendered label.

Prints the bar/space run widths on the densest ink row, the inferred module
width, and the total module count. Comparing reference vs. ours reveals quiet
zones, code-set choices and module-width rounding errors directly.

Usage: python3 tools/rle.py <image.png> [<image2.png> ...]
"""
import sys
import numpy as np
from PIL import Image


def analyse(path):
    arr = np.array(Image.open(path).convert("L")) < 128
    rows = arr.sum(axis=1)
    if rows.max() == 0:
        print(f"{path}: no ink")
        return
    y = int(np.argmax(rows))
    row = arr[y]
    xs = np.nonzero(row)[0]
    x0, x1 = int(xs.min()), int(xs.max())

    runs, cur, start = [], row[x0], x0
    for x in range(x0, x1 + 2):
        v = row[x] if x <= x1 else not cur
        if v != cur:
            runs.append((("bar" if cur else "spc"), x - start))
            cur, start = v, x
    widths = [w for _, w in runs]
    module = min(widths) if widths else 0
    total = sum(widths)
    print(f"\n{path}")
    print(f"  densest row y={y}  ink span x={x0}..{x1}  width={x1 - x0 + 1}")
    print(f"  runs={len(runs)}  min_run(module)={module}  total_span={total}"
          f"  modules={total / module:.1f}" if module else "")
    print("  pattern: " + " ".join(
        f"{'#' if k == 'bar' else '.'}{w // module if module else w}" for k, w in runs))
    print("  raw widths: " + " ".join(str(w) for w in widths))


for p in sys.argv[1:]:
    analyse(p)
