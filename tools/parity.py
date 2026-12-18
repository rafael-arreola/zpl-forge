#!/usr/bin/env python3
"""Rigorous ZPL parity measurement against the Labelary reference renderer.

Why this exists alongside `compare_labelary.py`: that script scores
`matching_pixels / total_pixels` over the whole label. Labels are >95% white,
so a blank page scores ~97% and the number cannot guide optimisation. It also
renders every case at a hardcoded 4x6in regardless of the case's real size,
which pads the reference with matching whitespace and inflates scores further.

Metrics reported here are ink-based and size-correct:

  IoU     intersection-over-union of black pixels (the headline parity number)
  F1      Dice coefficient on black pixels
  dx,dy   rigid offset that maximises IoU (systematic placement error)
  IoU@    IoU after applying that offset (shape error with placement removed)

References are cached under .parity/ref so reruns don't hit the API.

Usage:
    python3 tools/parity.py                 # all cases
    python3 tools/parity.py 01 05 13        # cases whose name starts with these
    python3 tools/parity.py --no-render     # reuse existing .parity/ours PNGs
    python3 tools/parity.py --report        # also write 3-panel composites
"""

import argparse
import datetime
import os
import subprocess
import sys
import time
import urllib.request
import urllib.error

import numpy as np
from PIL import Image, ImageDraw, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
MANIFEST = os.path.join(ROOT, "tools", "parity_cases.tsv")
CACHE = os.path.join(ROOT, ".parity")
REF_DIR = os.path.join(CACHE, "ref")
OURS_DIR = os.path.join(CACHE, "ours")
OUT_DIR = os.path.join(ROOT, "output_comparisons")

API = "http://api.labelary.com/v1/printers/8dpmm/labels/{w}x{h}/0/"

# Cases the reference renderer itself cannot draw, so no parity number is
# meaningful. Scoring these anyway is what let the old suite report 98.5% for
# GS1 DataBar: it was comparing our output against a blank page and counting the
# matching white background.
UNMEASURABLE = {
    "12_gs1databar": "Labelary renders no bars for ^BR",
    "16_micropdf417": "Labelary renders no bars for ^BF",
    "34a_codablock": "Labelary falls back to printing ^FD text instead of ^BB bars",
    "34b_code49": "Labelary falls back to printing ^FD text instead of ^B4 bars",
    "34c_tlc39": "Labelary falls back to printing ^FD text instead of ^BT bars",
}

ORIGINAL_19 = {
    "01_code128",
    "02_code39",
    "03_code93",
    "04_itf",
    "05_ean13",
    "06_ean8",
    "07_upca",
    "08_upce",
    "10_msi",
    "11_postnet",
    "13_qrcode",
    "14_datamatrix",
    "15_pdf417",
    "17_aztec",
    "19_shipping",
    "20_bar_widths",
    "21_text_sizes",
    "22_text_bitmap",
    "23_graphics",
}


def write_markdown_report(rows, skipped):
    """Write a viewable Markdown parity report under output_comparisons/."""
    os.makedirs(OUT_DIR, exist_ok=True)
    report_path = os.path.join(OUT_DIR, "parity_report.md")
    now = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    n = len(rows)
    avg_iou = sum(x[1] for x in rows) / n
    avg_f1 = sum(x[2] for x in rows) / n
    avg_fit = sum(x[3] for x in rows) / n
    orig = [x for x in rows if x[0] in ORIGINAL_19]

    lines = [
        "# Labelary Parity Report (`zpl-forge`)",
        "",
        f"- **Generated:** {now}",
        "- **Reference API:** `http://api.labelary.com/v1/printers/8dpmm/labels/` (203 DPI / 8 dpmm)",
        f"- **Measurable cases:** {n}",
        f"- **Excluded cases (Labelary limitation):** {len(skipped)}",
        "",
        "## Summary",
        "",
        "| Suite | Cases | Avg Ink IoU | Avg F1 | Avg IoU@fit |",
        "| --- | ---: | ---: | ---: | ---: |",
        f"| Full measurable suite | {n} | **{avg_iou:.2f}%** | **{avg_f1:.2f}%** | **{avg_fit:.2f}%** |",
    ]
    if orig:
        oiou = sum(x[1] for x in orig) / len(orig)
        of1 = sum(x[2] for x in orig) / len(orig)
        ofit = sum(x[3] for x in orig) / len(orig)
        lines.append(
            f"| Original baseline suite | {len(orig)} | **{oiou:.2f}%** | **{of1:.2f}%** | **{ofit:.2f}%** |"
        )

    lines.extend(
        [
            "",
            "## All Measurable Cases",
            "",
            "| Case | IoU | F1 | IoU@fit | Shift | Geometry | Visual Diff |",
            "| --- | ---: | ---: | ---: | ---: | --- | --- |",
        ]
    )
    for name, iou, f1, fit_iou, dx, dy, geom in rows:
        lines.append(
            f"| `{name}` | {iou:.2f}% | {f1:.2f}% | {fit_iou:.2f}% | `{dx:+d},{dy:+d}` | {geom} | [{name}_comparison.png]({name}_comparison.png) |"
        )

    worst = sorted(rows, key=lambda x: x[1])[:6]
    lines.extend(["", "## Worst Cases by Ink IoU", ""])
    for name, iou, _f1, fit_iou, dx, dy, _geom in worst:
        lines.append(f"- `{name}`: **{iou:.2f}%** (fit `{fit_iou:.2f}%` @ `{dx:+d},{dy:+d}`)")

    if skipped:
        lines.extend(["", "## Excluded Cases (Reference Renderer Limitations)", ""])
        for name in skipped:
            lines.append(f"- `{name}`: {UNMEASURABLE[name]}")

    with open(report_path, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")
    print(f"\nWrote Markdown report: {report_path}")


def load_cases():
    cases = []
    with open(MANIFEST) as fh:
        for line in fh:
            line = line.rstrip("\n")
            if not line.strip() or line.startswith("#"):
                continue
            name, w, h, zpl = line.split("\t", 3)
            cases.append((name, float(w), float(h), zpl))
    return cases


def fetch_ref(name, zpl, w, h):
    """Fetch the Labelary reference PNG, caching it on disk.

    Labelary rate-limits the free tier, so cache misses are throttled and 429s
    are retried with exponential backoff.
    """
    os.makedirs(REF_DIR, exist_ok=True)
    path = os.path.join(REF_DIR, f"{name}.png")
    if os.path.exists(path):
        return Image.open(path).convert("L")

    delay = 1.5
    for attempt in range(6):
        req = urllib.request.Request(
            API.format(w=w, h=h),
            data=zpl.encode("utf-8"),
            headers={"Accept": "image/png"},
            method="POST",
        )
        try:
            with urllib.request.urlopen(req, timeout=30) as resp:
                data = resp.read()
            with open(path, "wb") as fh:
                fh.write(data)
            time.sleep(1.2)  # stay under the published rate limit
            return Image.open(path).convert("L")
        except urllib.error.HTTPError as exc:
            if exc.code == 429:
                print(f"  .. rate limited on {name}, backing off {delay:.1f}s")
                time.sleep(delay)
                delay *= 2
                continue
            body = exc.read()[:200].decode("utf-8", "replace")
            print(f"  !! Labelary rejected {name}: HTTP {exc.code} {body}")
            return None
        except urllib.error.URLError as exc:
            print(f"  !! Labelary fetch failed for {name}: {exc}")
            return None
    print(f"  !! gave up fetching {name} after repeated 429s")
    return None


def ink(img):
    """Boolean ink mask (True = black)."""
    return np.array(img.convert("L")) < 128


def pad_to(mask, shape):
    out = np.zeros(shape, dtype=bool)
    h = min(mask.shape[0], shape[0])
    w = min(mask.shape[1], shape[1])
    out[:h, :w] = mask[:h, :w]
    return out


def iou_f1(a, b):
    inter = np.count_nonzero(a & b)
    union = np.count_nonzero(a | b)
    if union == 0:
        return 100.0, 100.0
    iou = inter / union * 100.0
    f1 = 2 * inter / (np.count_nonzero(a) + np.count_nonzero(b)) * 100.0
    return iou, f1


def best_shift(ref, ours, radius=12):
    """Brute-force the (dx, dy) shift of `ours` that maximises IoU."""
    best = (-1.0, 0, 0)
    h, w = ref.shape
    for dy in range(-radius, radius + 1):
        for dx in range(-radius, radius + 1):
            shifted = np.zeros_like(ours)
            ys, ye = max(0, dy), min(h, h + dy)
            xs, xe = max(0, dx), min(w, w + dx)
            if ys >= ye or xs >= xe:
                continue
            shifted[ys:ye, xs:xe] = ours[ys - dy:ye - dy, xs - dx:xe - dx]
            score, _ = iou_f1(ref, shifted)
            if score > best[0]:
                best = (score, dx, dy)
    return best


def bbox(mask):
    ys, xs = np.nonzero(mask)
    if len(xs) == 0:
        return None
    return int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max())


def describe_bbox(b):
    if b is None:
        return "empty"
    return f"x{b[0]}-{b[2]} y{b[1]}-{b[3]} ({b[2] - b[0] + 1}x{b[3] - b[1] + 1})"


def composite(ref_img, ours_img, name, iou):
    """3-panel visual: reference | ours | diff overlay."""
    w = max(ref_img.width, ours_img.width)
    h = max(ref_img.height, ours_img.height)
    r = pad_to(ink(ref_img), (h, w))
    o = pad_to(ink(ours_img), (h, w))

    diff = np.full((h, w, 3), 255, dtype=np.uint8)
    diff[r & o] = [0, 0, 0]
    diff[r & ~o] = [230, 40, 40]      # red: reference ink we are missing
    diff[~r & o] = [40, 170, 235]     # cyan: ink we add that shouldn't be there
    diff_img = Image.fromarray(diff)

    header, border = 46, 8
    total_w = w * 3 + border * 4
    total_h = h + header + border * 2
    out = Image.new("RGB", (total_w, total_h), (242, 244, 247))
    draw = ImageDraw.Draw(out)
    try:
        font = ImageFont.truetype("/System/Library/Fonts/Supplemental/Arial Bold.ttf", 18)
    except OSError:
        font = ImageFont.load_default()
    colour = (30, 130, 60) if iou >= 95 else (185, 45, 45)
    draw.text((border, 14), "LABELARY (reference)", fill=(40, 40, 40), font=font)
    draw.text((w + border * 2, 14), "ZPL-FORGE (ours)", fill=(40, 40, 40), font=font)
    draw.text((w * 2 + border * 3, 14), f"DIFF - ink IoU {iou:.2f}%", fill=colour, font=font)

    for i, im in enumerate((ref_img.convert("RGB"), ours_img.convert("RGB"), diff_img)):
        out.paste(im, (w * i + border * (i + 1), header))
    os.makedirs(OUT_DIR, exist_ok=True)
    out.save(os.path.join(OUT_DIR, f"{name}_comparison.png"))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("filters", nargs="*", help="only cases whose name starts with one of these")
    ap.add_argument("--no-render", action="store_true", help="reuse existing renders")
    ap.add_argument("--report", action="store_true", help="write 3-panel composites")
    ap.add_argument("--radius", type=int, default=12, help="max shift searched")
    args = ap.parse_args()

    cases = load_cases()
    if args.filters:
        cases = [c for c in cases if any(c[0].startswith(f) for f in args.filters)]
    if not cases:
        print("no matching cases")
        return 1

    if not args.no_render:
        print("Rendering with zpl-forge ...")
        res = subprocess.run(
            ["cargo", "run", "--release", "--quiet", "--example", "parity_render",
             "--", OURS_DIR, MANIFEST],
            cwd=ROOT, capture_output=True, text=True,
        )
        if res.returncode != 0:
            print(res.stdout[-4000:])
            print(res.stderr[-4000:])
            return 1

    rows, skipped = [], []
    print(f"\n{'case':16} {'IoU':>7} {'F1':>7} {'IoU@fit':>8} {'shift':>9}  geometry")
    print("-" * 96)
    for name, w, h, zpl in cases:
        ref_img = fetch_ref(name, zpl, w, h)
        ours_path = os.path.join(OURS_DIR, f"{name}.png")
        if ref_img is None or not os.path.exists(ours_path):
            print(f"{name:16} {'--':>7}  (missing input)")
            continue
        ours_img = Image.open(ours_path).convert("L")

        if name in UNMEASURABLE:
            print(f"{name:16} {'n/a':>7}  -- excluded: {UNMEASURABLE[name]}")
            skipped.append(name)
            continue

        if ref_img.size != ours_img.size:
            print(f"{name:16} !! size mismatch ref={ref_img.size} ours={ours_img.size}")
        shape = (max(ref_img.height, ours_img.height), max(ref_img.width, ours_img.width))
        r = pad_to(ink(ref_img), shape)
        o = pad_to(ink(ours_img), shape)

        iou, f1 = iou_f1(r, o)
        fit_iou, dx, dy = best_shift(r, o, args.radius)
        rb, ob = bbox(r), bbox(o)
        geom = f"ref {describe_bbox(rb)} | ours {describe_bbox(ob)}"
        print(f"{name:16} {iou:6.2f}% {f1:6.2f}% {fit_iou:7.2f}% {f'{dx:+d},{dy:+d}':>9}  {geom}")
        rows.append((name, iou, f1, fit_iou, dx, dy, geom))
        if args.report:
            composite(ref_img, ours_img, name, iou)

    if rows:
        print("-" * 96)
        n = len(rows)
        print(f"{'AVERAGE':16} {sum(x[1] for x in rows)/n:6.2f}% "
              f"{sum(x[2] for x in rows)/n:6.2f}% {sum(x[3] for x in rows)/n:7.2f}%"
              f"   (over {n} measurable cases)")
        worst = sorted(rows, key=lambda x: x[1])[:6]
        print("\nWorst cases by ink IoU:")
        for name, iou, f1, fit, dx, dy, _geom in worst:
            print(f"  {name:16} {iou:6.2f}%   (fit {fit:6.2f}% @ {dx:+d},{dy:+d})")
        if skipped:
            print(f"\nExcluded ({len(skipped)}, reference renderer cannot draw these):")
            for name in skipped:
                print(f"  {name:16} {UNMEASURABLE[name]}")
        if args.report:
            write_markdown_report(rows, skipped)
    return 0


if __name__ == "__main__":
    sys.exit(main())
