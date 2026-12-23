# phomemo-over-tailnet

A small board that joins a Tailscale network (a tailnet) on its own and prints on a Phomemo M02S pocket printer over Bluetooth LE.
The Tailscale node, the setup shell and the ESP32 platform under them are [tailnet-rs](https://github.com/signal-slot/tailnet-rs); this repository adds the printer and its services.

```text
Remote PC ──Tailscale / TCP──▶ board ──Bluetooth LE──▶ Phomemo M02S
```

## Status

- The printer's protocol was checked against a real M02S on 2026-12-12, from a PC (`phomemo probe`, then written in Python): the GATT, the raster format, the width and the bit order.
- `crates/phomemo-core` (what is sent, the font, the line protocol, the MCP server) is tested on a PC.
- `firmware` (ESP32-S3) runs on a YD-ESP32-S3 with an N8R2 module (8 MB flash, 2 MB PSRAM) since 2026-12-13: Wi-Fi, a tailnet of 84 peers and Bluetooth. About 1.7 MB of RAM stays free.
- Through that board, over the tailnet, the printer took and reported as printed: text through the line service (sizes 1, 2 and 4, and one job of 295 KB, about 50 cm of paper), `print_text` and `print_image` through MCP, and a picture through port 9100. The first of these was looked at on paper; the others are known by the printer's word, with paper over its sensor.
- An M5Stack ATOMS3 (ESP32-S3FN8, no PSRAM) is too small: the node reaches the control server, then the TLS connection to a DERP server cannot be allocated and the firmware restarts, about 35 seconds after every start (`variants/atoms3.defaults` is kept for the record).
- `firmware-pico` (Raspberry Pi Pico 2 W; the platform is serial-over-tailnet's `firmware-pico`) builds and has not been run. The Pico W (RP2040) is too small for it.

## The services

| Port | What |
| --- | --- |
| 35930 (`port` in the shell) | One command per line, answered with `ok` or a line that starts with `error:`. |
| 80 | An MCP server at `http://phomemo/mcp` (JSON-RPC over HTTP POST, stateless). |
| 9100 | A raw stream: the bytes go to the printer as they are. |

```console
$ echo 'print Hello\nこんにちは' | nc -N phomemo 35930
printed (8095 bytes)
ok
$ printf 'size 4\nprint 6 大\n' | nc -N phomemo 35930
ok
printed (8087 bytes)
ok
$ echo status | nc -N phomemo 35930
ready
ok
$ phomemo print phomemo picture.png
$ phomemo label phomemo 📟 serial-am62p serial-pi5
```

`help` lists the commands (`print`, `size`, `feed`, `status`).
A text is printed with a built-in 24-dot font (ASCII, Latin-1, half-width katakana and JIS X 0208) enlarged by `size` (1 to 4, 2 unless set: 4 mm high, 24 half-width or 12 full-width characters to a line).

The MCP tools are `print_text` (`text`, `size`), `print_image` (`pbm`: a raw PBM picture in base64, at most 576 dots wide), `feed` and `printer_status`.

The board connects to the printer for each job and lets it go after.
The printer switches itself off when it is left alone; a job then fails with a message that says so.
So does a job when the printer has no paper over its sensor.
`firmware-pico` does not ask for the paper yet.

## Setup

Open the board's native USB port (`USB` on the YD, not `COM`; `screen /dev/ttyACM0 115200`, then Enter) and follow the shell: Wi-Fi, a hostname (`phomemo` unless set), the Tailscale login.
Then give it the printer's Bluetooth address (`bluetoothctl` shows it while the printer is on):

```text
printer 11:22:33:44:55:66
```

## The printer's protocol

- It advertises the name `M02S` and the service 0xaf30, and takes a connection without pairing. It is Bluetooth LE only.
- Service 0xff00: 0xff02 is written to (with or without response), 0xff03 notifies, 0xff01 reads as nothing. The MTU is 200.
- What is written is a stream of ESC/POS-like commands: `1b 40` (initialize), `1b 61 n` (justify), `1f 11 02 04` (density), `1d 76 30 00 wL wH hL hH` and `w * h` bytes (a band of at most 255 rows), `1b 64 n` (feed).
- A row is 576 dots (72 bytes, 48 mm at 300 dpi). The first bit is the left dot; a set bit is black.
- It notifies `01 01` while it takes data and `1a 0f 0c` when a job is done.
- `1f 11 11` asks for the paper: `1a 06 89` with paper over the sensor, `1a 06 88` without. It also says so by itself when that changes. `1f 11 12` (the lid) answered `1a 05 98` with the lid closed, `1f 11 08` (the battery) `1a 04 64` and `1f 11 07` (the firmware) `1a 07 02 00 03`.
- Without paper it takes a job, moves nothing, and may still notify `1a 0f 0c`: that notification does not prove a print. The paper can be in the printer and not over the sensor (its end slipped back after a tear); the firmware asks before every job and answers with an error then.

Not known yet: how much it buffers (the longest job tried was 21 KB), and what else it notifies (`02 b6 00` comes after connecting).

## Layout

| Path | Role |
| --- | --- |
| `crates/phomemo-core` | The printer's stream, the font, text layout, PBM, the line protocol and the MCP server; `no_std` with `alloc`. |
| `firmware` | The ESP32-S3 firmware (esp-idf-svc); Bluetooth is NimBLE as a central (`components/phomemo_bt`). |
| `firmware-pico` | The Pico 2 W firmware (embassy-rp, cyw43, trouble-host). |
| `crates/phomemo-cli` | `phomemo`, the PC's side: `print` (a picture, or a text in any font) and `label` (an emoji and a name) through port 9100, `probe` (talks to the printer itself from a Linux PC, ATT over an L2CAP socket: lists the GATT, prints a test pattern, sends a file) and `mkfont` (makes the font file from X11 bitmap fonts). `cargo install --path crates/phomemo-cli`. |

## Build

```bash
cargo test                       # phomemo-core

cd firmware                      # ESP32-S3; needs the esp toolchain (espup) and ldproxy
ESP_IDF_SDKCONFIG_DEFAULTS="sdkconfig.defaults;variants/n8r2.defaults" cargo build --release
tools/mkimage.sh n8r2 release    # -> dist/n8r2/

cd ../firmware-pico              # needs the thumbv8m.main-none-eabihf target
cargo build --release
picotool load -u -v -x -t elf target/thumbv8m.main-none-eabihf/release/phomemo-over-tailnet-firmware
```

The variants are the YD-ESP32-S3's modules (`n8r2`, `n16r8`) and the XIAO ESP32S3 (`xiao-s3`, with `--features board-xiao-s3`; it joined the tailnet and printed).
The ATOMS3 variant (`atoms3`, `--features board-atoms3`) is built with `RUSTFLAGS="--cfg espidf_time64"`, which drops `-s32c1i` from `.cargo/config.toml`: that flag is for a heap in PSRAM, and without PSRAM ESP-IDF does not supply the atomic helpers it needs.
Add `variants/debug-usb.defaults` to see the log and panics on the USB port.
ESP-IDF is fetched into `firmware/.embuild/` on the first build (several gigabytes); a symbolic link to the `.embuild` of another ESP-IDF v5.5.5 project saves that.
Flash with esptool, not espflash: the bootloader at 0x0, the partition table at 0x8000, the app at 0x10000 (the app alone on a board that is set up, to keep its settings).

## Licences

The code is MIT.
The font's glyphs (`crates/phomemo-core/font`) and the radio chip's firmware (`firmware-pico/cyw43-firmware`) have their own terms, in those directories.
