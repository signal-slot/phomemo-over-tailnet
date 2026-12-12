#!/usr/bin/env python3
"""Prints a picture through the firmware's raw stream (TCP 9100).

    tools/print.py HOST picture.png
    tools/print.py HOST --text "any text, in any font" [--font FILE --px 40]

The picture is scaled to the paper's 576 dots, made black and white
(dithered) and sent as the printer's own commands. Needs Pillow.
"""

import argparse
import socket

from PIL import Image, ImageDraw, ImageFont

WIDTH = 576


def stream(img):
    img = img.convert("L")
    if img.width != WIDTH:
        img = img.resize((WIDTH, max(1, img.height * WIDTH // img.width)))
    # In Pillow's 1-bit pictures a set bit is white; the printer's is black.
    bits = img.convert("1").point(lambda v: 255 - v).tobytes()
    row = WIDTH // 8
    out = bytearray(b"\x1b\x40\x1b\x61\x00\x1f\x11\x02\x04")
    for top in range(0, img.height, 255):
        rows = min(255, img.height - top)
        out += b"\x1d\x76\x30\x00" + row.to_bytes(2, "little") + rows.to_bytes(2, "little")
        out += bits[top * row : (top + rows) * row]
    out += b"\x1b\x64\x02" * 2
    return bytes(out)


def text_image(text, font_file, px):
    font = ImageFont.truetype(font_file, px) if font_file else ImageFont.load_default(px)
    probe = ImageDraw.Draw(Image.new("L", (1, 1)))
    box = probe.multiline_textbbox((0, 0), text, font=font)
    img = Image.new("L", (WIDTH, box[3] + px // 2), 255)
    ImageDraw.Draw(img).multiline_text((0, 0), text, font=font, fill=0)
    return img


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("host")
    ap.add_argument("picture", nargs="?")
    ap.add_argument("--text")
    ap.add_argument("--font")
    ap.add_argument("--px", type=int, default=40)
    ap.add_argument("--port", type=int, default=9100)
    args = ap.parse_args()
    if bool(args.picture) == bool(args.text):
        ap.error("give a picture or --text")
    img = Image.open(args.picture) if args.picture else text_image(args.text, args.font, args.px)
    data = stream(img)
    with socket.create_connection((args.host, args.port), timeout=30) as s:
        s.sendall(data)
    print(f"sent {len(data)} bytes")


if __name__ == "__main__":
    main()
