#!/usr/bin/env python3
"""Labelary vs. zpl-forge Visual Comparison Tool.

Fetches official ZPL rendering from Labelary API (http://api.labelary.com)
and compares it side-by-side with zpl-forge output, generating single 3-panel
visual difference composite images for all 18 barcode symbologies and labels.

To avoid tripling disk space usage, individual raw reference/render files are
not saved; only the single composite 3-panel comparison image is preserved.

Usage:
    python3 tools/compare_labelary.py                      # Runs on default shipping label
    python3 tools/compare_labelary.py --all-barcodes        # Compares all 18 barcode symbologies
    python3 tools/compare_labelary.py path/to/label.zpl    # Compares custom ZPL file
"""

import argparse
import os
import subprocess
import sys
import urllib.request
import urllib.error
from PIL import Image, ImageDraw, ImageFont
import numpy as np

LABELARY_API_URL = "http://api.labelary.com/v1/printers/8dpmm/labels/{width}x{height}/0/"

BARCODE_TEST_CASES = {
    "01_code128": ("Code 128", "^XA^FO50,50^BY2,2,100^BCN,100,Y,N,N^FDZPL-FORGE-128^FS^XZ", 4.0, 3.0),
    "02_code39": ("Code 39", "^XA^FO50,50^BY2,2,100^B3N,N,100,Y,N^FDZPL-FORGE-39^FS^XZ", 4.0, 3.0),
    "03_code93": ("Code 93", "^XA^FO50,50^BY2,2,100^BAN,100,Y,N,N^FDZPL-FORGE-93^FS^XZ", 4.0, 3.0),
    "04_itf": ("Interleaved 2 of 5", "^XA^FO50,50^BY2,2,100^B2N,100,Y,N,N^FD12345678^FS^XZ", 4.0, 3.0),
    "05_ean13": ("EAN-13", "^XA^FO50,50^BY2,2,100^BEN,100,Y,N^FD1234567890128^FS^XZ", 4.0, 3.0),
    "06_ean8": ("EAN-8", "^XA^FO50,50^BY2,2,100^B8N,100,Y,N^FD12345670^FS^XZ", 4.0, 3.0),
    "07_upca": ("UPC-A", "^XA^FO50,50^BY2,2,100^BUN,100,Y,N^FD012345678905^FS^XZ", 4.0, 3.0),
    "08_upce": ("UPC-E", "^XA^FO50,50^BY2,2,100^B9N,100,Y,N,Y^FD01234565^FS^XZ", 4.0, 3.0),
    "09_codabar": ("Codabar", "^XA^FO50,50^BY2,2,100^BBN,100,Y,N,Y^FDA123456B^FS^XZ", 4.0, 3.0),
    "10_msi": ("MSI Barcode", "^XA^FO50,50^BY2,2,100^BMN,N,100,Y,N^FD123456^FS^XZ", 4.0, 3.0),
    "11_postnet": ("POSTNET", "^XA^FO50,50^BY2,2,100^BZN,100,Y,N^FD12345^FS^XZ", 4.0, 3.0),
    "12_gs1databar": ("GS1 DataBar", "^XA^FO50,50^BY2,2,100^BRN,1,2,5,100,1^FD0101234567890128^FS^XZ", 4.0, 3.0),
    "13_qrcode": ("QR Code", "^XA^FO50,50^BQN,2,6^FDQA,https://zplforge.dev^FS^XZ", 4.0, 3.0),
    "14_datamatrix": ("Data Matrix", "^XA^FO50,50^BXN,8,200^FDZPL-FORGE-DATAMATRIX^FS^XZ", 4.0, 3.0),
    "15_pdf417": ("PDF417", "^XA^FO50,50^B7N,10,0^FDZPL-FORGE-PDF417-2D-BARCODE^FS^XZ", 4.0, 3.0),
    "16_micropdf417": ("MicroPDF417", "^XA^FO50,50^BFN,12,0^FDMICRO-PDF417^FS^XZ", 4.0, 3.0),
    "17_aztec": ("Aztec Code", "^XA^FO50,50^B0N,6,N,0,N,1^FDAZTEC-CODE-2D^FS^XZ", 4.0, 3.0),
}

DEFAULT_SHIPPING_ZPL = """^XA
^FO50,50^CF0,60^FDI^FS
^FO50,115^CF0,30^FD100 Main St^FS
^FO50,150^CF0,30^FDAustin, TX 78701^FS
^FO50,200^GB700,3,3^FS

^FO50,220^CF0,30^FDShip To:^FS
^FO50,260^CFA,30^FDJohn Doe^FS
^FO50,295^CFA,30^FD123 Business Rd^FS
^FO50,330^CFA,30^FDSuite 400^FS
^FO50,365^CFA,30^FDSan Francisco, CA 94107^FS
^FO50,420^GB700,3,3^FS

^FO50,450^BY3,2,140
^FO100,450^BCN,140,Y,N,N^FD4209410792001^FS
^XZ"""

def fetch_labelary_png(zpl: str, width_inches: float = 4.0, height_inches: float = 6.0) -> Image.Image:
    """Fetch PNG rendering of ZPL from Labelary API."""
    url = LABELARY_API_URL.format(width=width_inches, height=height_inches)
    req = urllib.request.Request(
        url,
        data=zpl.encode('utf-8'),
        headers={'Accept': 'image/png'},
        method='POST'
    )
    try:
        with urllib.request.urlopen(req, timeout=15) as response:
            return Image.open(response).convert('RGB')
    except urllib.error.URLError as e:
        print(f"Error fetching from Labelary API: {e}")
        sys.exit(1)

def render_zpl_forge_png(zpl: str, output_path: str = "temp_ours.png") -> Image.Image:
    """Render ZPL with zpl-forge Rust engine."""
    temp_zpl_path = "temp_input.zpl"
    with open(temp_zpl_path, "w") as f:
        f.write(zpl)

    rust_code = f"""
    use zpl_forge::render_png;
    use std::fs;

    fn main() {{
        let zpl = fs::read_to_string("{temp_zpl_path}").unwrap();
        let png_bytes = render_png(&zpl).unwrap();
        fs::write("{output_path}", &png_bytes).unwrap();
    }}
    """
    temp_rs_path = "examples/temp_runner.rs"
    with open(temp_rs_path, "w") as f:
        f.write(rust_code)

    res = subprocess.run(["cargo", "run", "--example", "temp_runner"], capture_output=True, text=True)
    if res.returncode != 0:
        print(f"Failed to render zpl-forge PNG: {res.stderr}")
        sys.exit(1)

    if os.path.exists(temp_rs_path):
        os.remove(temp_rs_path)
    if os.path.exists(temp_zpl_path):
        os.remove(temp_zpl_path)

    img = Image.open(output_path).convert('RGB')
    if os.path.exists(output_path):
        os.remove(output_path)
    return img

def create_diff_overlay(img_ref: Image.Image, img_ours: Image.Image) -> Image.Image:
    """Create a visual difference map highlighting matching and mismatched pixels."""
    w = max(img_ref.width, img_ours.width)
    h = max(img_ref.height, img_ours.height)

    ref_resized = Image.new('RGB', (w, h), (255, 255, 255))
    ref_resized.paste(img_ref, (0, 0))

    ours_resized = Image.new('RGB', (w, h), (255, 255, 255))
    ours_resized.paste(img_ours, (0, 0))

    ref_arr = np.array(ref_resized, dtype=np.int16)
    ours_arr = np.array(ours_resized, dtype=np.int16)

    diff_img_arr = np.zeros((h, w, 3), dtype=np.uint8)

    ref_dark = np.mean(ref_arr, axis=2) < 128
    ours_dark = np.mean(ours_arr, axis=2) < 128

    both_dark = ref_dark & ours_dark
    neither_dark = (~ref_dark) & (~ours_dark)
    only_ref = ref_dark & (~ours_dark)
    only_ours = (~ref_dark) & ours_dark

    diff_img_arr[both_dark] = [0, 0, 0]          # Black (Match)
    diff_img_arr[neither_dark] = [255, 255, 255]  # White (Match)
    diff_img_arr[only_ref] = [230, 40, 40]       # Red (Missing Ink)
    diff_img_arr[only_ours] = [40, 180, 230]     # Cyan (Extra Ink)

    return Image.fromarray(diff_img_arr)

def calculate_similarity_score(img_ref: Image.Image, img_ours: Image.Image) -> float:
    """Calculate pixel match percentage score."""
    w = max(img_ref.width, img_ours.width)
    h = max(img_ref.height, img_ours.height)

    ref_resized = Image.new('L', (w, h), 255)
    ref_resized.paste(img_ref.convert('L'), (0, 0))

    ours_resized = Image.new('L', (w, h), 255)
    ours_resized.paste(img_ours.convert('L'), (0, 0))

    ref_arr = np.array(ref_resized) < 128
    ours_arr = np.array(ours_resized) < 128

    total_pixels = w * h
    match_pixels = np.sum(ref_arr == ours_arr)
    return (match_pixels / total_pixels) * 100.0

def build_composite_image(img_ref: Image.Image, img_ours: Image.Image, name: str) -> tuple[Image.Image, float]:
    """Build a side-by-side 3-panel composite image."""
    w, h = img_ref.width, img_ref.height
    diff_img = create_diff_overlay(img_ref, img_ours)
    similarity = calculate_similarity_score(img_ref, img_ours)

    header_h = 60
    border = 10
    total_w = (w * 3) + (border * 4)
    total_h = h + header_h + (border * 2)

    composite = Image.new('RGB', (total_w, total_h), (240, 242, 245))
    draw = ImageDraw.Draw(composite)

    try:
        font = ImageFont.truetype("DejaVuSans-Bold.ttf", 22)
    except IOError:
        font = ImageFont.load_default()

    draw.text((border, 15), f"LABELARY API (Reference)", fill=(40, 40, 40), font=font)
    draw.text((w + border * 2, 15), f"ZPL-FORGE (Ours)", fill=(40, 40, 40), font=font)
    draw.text((w * 2 + border * 3, 15), f"DIFF OVERLAY ({similarity:.2f}% Match)", fill=(180, 40, 40) if similarity < 95 else (40, 140, 40), font=font)

    composite.paste(img_ref, (border, header_h))
    composite.paste(img_ours, (w + border * 2, header_h))
    composite.paste(diff_img, (w * 2 + border * 3, header_h))

    return composite, similarity

def compare_zpl(zpl: str, name: str, width_inches: float = 4.0, height_inches: float = 6.0) -> float:
    """Fetch, render, compare and save ONLY the composite diff output (saves disk space)."""
    print(f"[*] Fetching Labelary reference image for '{name}'...")
    img_ref = fetch_labelary_png(zpl, width_inches, height_inches)

    print(f"[*] Rendering zpl-forge PNG image for '{name}'...")
    img_ours = render_zpl_forge_png(zpl)

    print(f"[*] Generating side-by-side 3-panel comparison...")
    composite, score = build_composite_image(img_ref, img_ours, name)

    os.makedirs("output_comparisons", exist_ok=True)
    out_path = f"output_comparisons/{name}_comparison.png"
    composite.save(out_path)

    # Note: Raw individual files are NOT saved to avoid tripling disk data storage.
    print(f" -> Result [{name:20}]: {score:6.2f}% match | Saved: {out_path}")
    return score

def compare_all_barcodes():
    """Run visual comparison across all 18 barcode symbologies."""
    print("\n========================================================")
    print(" RUNNING VISUAL COMPARISON FOR ALL 18 BARCODE SYMBOLOGIES")
    print("========================================================\n")

    scores = []
    for key, (label_title, zpl_code, w, h) in BARCODE_TEST_CASES.items():
        score = compare_zpl(zpl_code, key, w, h)
        scores.append((label_title, score))

    avg_score = sum(s for _, s in scores) / len(scores)

    print("\n========================================================")
    print(" BARCODE SYMBOLOGY PARITY SUMMARY TABLE")
    print("========================================================")
    print(f"{'Symbology':25} | {'Parity Score':>12}")
    print("-" * 42)
    for title, score in scores:
        print(f"{title:25} | {score:11.2f}%")
    print("-" * 42)
    print(f"{'AVERAGE PARITY SCORE':25} | {avg_score:11.2f}%")
    print("========================================================\n")

def main():
    parser = argparse.ArgumentParser(description="Labelary vs zpl-forge Visual Comparison Tool")
    parser.add_argument("file", nargs="?", help="Path to ZPL file to compare")
    parser.add_argument("--all-barcodes", action="store_true", help="Compare all 18 barcode symbologies")
    parser.add_argument("--name", default="shipping_label", help="Name prefix for output files")
    parser.add_argument("--width", type=float, default=4.0, help="Label width in inches")
    parser.add_argument("--height", type=float, default=6.0, help="Label height in inches")
    args = parser.parse_args()

    if args.all_barcodes:
        compare_all_barcodes()
    elif args.file:
        with open(args.file, "r") as f:
            zpl = f.read()
        name = os.path.splitext(os.path.basename(args.file))[0]
        compare_zpl(zpl, name, args.width, args.height)
    else:
        compare_zpl(DEFAULT_SHIPPING_ZPL, args.name, args.width, args.height)

if __name__ == "__main__":
    main()
