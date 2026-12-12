#!/usr/bin/env python3
"""Talks to a Phomemo M02S from a Linux PC: ATT over an L2CAP socket.

    tools/probe.py ADDRESS                 connect, list the GATT
    tools/probe.py ADDRESS --print         also print a test pattern
    tools/probe.py ADDRESS --print --text "hello"   and a line of text (Pillow)

It was written to find out what the firmware has to send. It needs neither
BlueZ's D-Bus API nor a scan, so it works while another program scans; the
printer must be switched on and not connected to a phone.
"""

import argparse
import ctypes
import os
import socket
import struct
import sys
import time

WIDTH = 576  # dots of an M02S line (the M02 has 384)
ATT_CID = 4


class Att:
    def __init__(self, address, random):
        # Python's socket module may be built without Bluetooth: libc directly.
        libc = ctypes.CDLL(None, use_errno=True)
        fd = libc.socket(31, socket.SOCK_SEQPACKET, 0)  # AF_BLUETOOTH, BTPROTO_L2CAP
        if fd < 0:
            raise OSError(ctypes.get_errno(), "socket")

        def sockaddr(addr, kind):
            # sockaddr_l2: family, psm, bdaddr (low byte first), cid, type
            raw = bytes.fromhex(addr.replace(":", ""))[::-1]
            return struct.pack("<HH6sHBx", 31, 0, raw, ATT_CID, kind)

        local = sockaddr("00:00:00:00:00:00", 1)
        if libc.bind(fd, local, len(local)) < 0:
            raise OSError(ctypes.get_errno(), "bind")
        # 1: a public LE address, 2: a random one
        peer = sockaddr(address, 2 if random else 1)
        if libc.connect(fd, peer, len(peer)) < 0:
            e = ctypes.get_errno()
            raise OSError(e, f"connect: {os.strerror(e)}")
        self.s = socket.socket(fileno=fd)
        self.mtu = 23

    def pump(self, seconds, want=None):
        """Reads for `seconds`, or until a PDU with an opcode in `want`."""
        end = time.monotonic() + seconds
        while True:
            left = end - time.monotonic()
            if left <= 0:
                return None
            self.s.settimeout(left)
            try:
                pdu = self.s.recv(1024)
            except TimeoutError:
                return None
            op = pdu[0]
            if want and op in want:
                return pdu
            if op == 0x1B:
                h = struct.unpack_from("<H", pdu, 1)[0]
                print(f"notify {h:#06x}: {pdu[3:].hex()}")
            elif op == 0x02:  # the printer asks for the MTU
                self.s.send(struct.pack("<BH", 0x03, 517))
            else:
                print(f"unexpected {pdu.hex()}")

    def request(self, pdu):
        self.s.send(pdu)
        r = self.pump(10, want=(pdu[0] + 1, 0x01))
        if r is None:
            sys.exit(f"no answer to {pdu.hex()}")
        return r

    def exchange_mtu(self):
        r = self.request(struct.pack("<BH", 0x02, 517))
        if r[0] == 0x03:
            self.mtu = min(517, struct.unpack_from("<H", r, 1)[0])

    def services(self):
        out, start = [], 1
        while start <= 0xFFFF:
            r = self.request(struct.pack("<BHHH", 0x10, start, 0xFFFF, 0x2800))
            if r[0] == 0x01:
                break
            n = r[1]
            for i in range(2, len(r), n):
                a, b = struct.unpack_from("<HH", r, i)
                out.append((a, b, r[i + 4 : i + n][::-1].hex()))
                start = b + 1
        return out

    def characteristics(self, a, b):
        out, start = [], a
        while start <= b:
            r = self.request(struct.pack("<BHHH", 0x08, start, b, 0x2803))
            if r[0] == 0x01:
                break
            n = r[1]
            for i in range(2, len(r), n):
                decl, props, value = struct.unpack_from("<HBH", r, i)
                out.append((decl, props, value, r[i + 5 : i + n][::-1].hex()))
                start = decl + 1
        return out

    def descriptors(self, a, b):
        out, start = [], a
        while start <= b:
            r = self.request(struct.pack("<BHH", 0x04, start, b))
            if r[0] == 0x01:
                break
            n = 4 if r[1] == 1 else 18
            for i in range(2, len(r), n):
                h = struct.unpack_from("<H", r, i)[0]
                out.append((h, r[i + 2 : i + n][::-1].hex()))
                start = h + 1
        return out

    def read(self, handle):
        r = self.request(struct.pack("<BH", 0x0A, handle))
        return None if r[0] == 0x01 else r[1:]

    def write(self, handle, value):
        return self.request(struct.pack("<BH", 0x12, handle) + value)[0] == 0x13

    def command(self, handle, value):
        self.s.send(struct.pack("<BH", 0x52, handle) + value)


PROPS = ["broadcast", "read", "write-without-response", "write", "notify", "indicate"]


def raster(rows):
    """`rows`: a list of WIDTH/8-byte lines, a set bit is a black dot."""
    out = bytearray(b"\x1b\x40")  # initialize
    out += b"\x1b\x61\x01"  # justify: centre
    out += b"\x1f\x11\x02\x04"  # density
    for i in range(0, len(rows), 255):
        block = rows[i : i + 255]
        out += b"\x1d\x76\x30\x00"
        out += (WIDTH // 8).to_bytes(2, "little")
        out += len(block).to_bytes(2, "little")
        for row in block:
            out += row
    out += b"\x1b\x64\x02" * 2  # feed
    return bytes(out)


def pattern():
    """A ruler that shows the width, the bit order and the line order."""
    n = WIDTH // 8
    rows = []
    for y in range(8):  # a full-width bar
        rows.append(b"\xff" * n)
    for y in range(24):  # a tick every 8 dots, a long one every 64
        row = bytearray(n)
        for x in range(0, WIDTH, 8):
            if y < 8 or x % 64 == 0:
                row[x // 8] |= 0x80
        rows.append(bytes(row))
    for y in range(48):  # a wedge: wide on the left at the top
        row = bytearray(n)
        for x in range(WIDTH - y * 12):
            row[x // 8] |= 0x80 >> (x % 8)
        rows.append(bytes(row))
    for y in range(16):  # a checkerboard of 8 dots
        rows.append((b"\xff\x00" if (y // 8) % 2 == 0 else b"\x00\xff") * (n // 2))
    return rows


def text_rows(text):
    from PIL import Image, ImageDraw, ImageFont

    font = None
    for path in (
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    ):
        try:
            font = ImageFont.truetype(path, 40)
            break
        except OSError:
            pass
    font = font or ImageFont.load_default()
    img = Image.new("1", (WIDTH, 64), 1)
    ImageDraw.Draw(img).text((8, 8), text, font=font, fill=0)
    rows = []
    for y in range(img.height):
        row = bytearray(WIDTH // 8)
        for x in range(WIDTH):
            if img.getpixel((x, y)) == 0:
                row[x // 8] |= 0x80 >> (x % 8)
        rows.append(bytes(row))
    return rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("address")
    ap.add_argument("--random", action="store_true", help="a random address")
    ap.add_argument("--print", action="store_true", dest="do_print")
    ap.add_argument("--text", default="")
    ap.add_argument("--file", help="send this file as it is instead of the pattern")
    ap.add_argument("--chunk", type=int, default=0, help="bytes per write (0: MTU - 3)")
    ap.add_argument("--gap", type=float, default=0.02, help="seconds between writes")
    args = ap.parse_args()

    att = Att(args.address, args.random)
    att.exchange_mtu()
    print(f"connected, MTU {att.mtu}")
    tx = None
    for a, b, uuid in att.services():
        print(f"service {uuid} handles {a:#06x}-{b:#06x}")
        chars = att.characteristics(a, b)
        for i, (decl, props, value, cu) in enumerate(chars):
            names = ",".join(n for bit, n in enumerate(PROPS) if props >> bit & 1)
            print(f"  characteristic {cu} value {value:#06x} [{names}]")
            if props & 0x02:
                v = att.read(value)
                if v is not None:
                    print(f"    value {v.hex()} {v!r}")
            end = chars[i + 1][0] - 1 if i + 1 < len(chars) else b
            for h, du in att.descriptors(value + 1, end) if value < end else []:
                print(f"    descriptor {du} at {h:#06x}")
                if du == "2902" and props & 0x30:
                    ok = att.write(h, b"\x01\x00" if props & 0x10 else b"\x02\x00")
                    print(f"    notifications {'on' if ok else 'refused'}")
            if cu in ("ff02", "0000ff02"):
                tx = value

    if args.do_print or args.file:
        if tx is None:
            sys.exit("no characteristic ff02 to write to")
        if args.file:
            data = open(args.file, "rb").read()
        else:
            rows = pattern()
            if args.text:
                rows += text_rows(args.text)
            data = raster(rows)
        chunk = args.chunk or att.mtu - 3
        print(f"sending {len(data)} bytes in writes of {chunk}")
        start = time.monotonic()
        for i in range(0, len(data), chunk):
            att.command(tx, data[i : i + chunk])
            att.pump(args.gap)
        print(f"sent in {time.monotonic() - start:.1f} s")
    att.pump(8)  # what the printer says by itself, or while it prints


if __name__ == "__main__":
    main()
