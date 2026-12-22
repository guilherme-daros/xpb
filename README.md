# xpb

Unofficial tools for the [XIAO PowerBread](https://github.com/nicho810/XIAO-PowerBread) power monitor.

- `tui/`: a terminal app that shows live voltage, current and power, and records them to CSV.
- `sim/`: a simulator that behaves like the board on a serial port, for developing clients without the hardware.

Both follow the [XPB binary protocol](https://github.com/nicho810/XIAO-PowerBread/blob/main/Firmware/XPB-Firmware-PlatformIO/docs/XPB_BINARY_PROTOCOL_V1.md).

## The terminal app

Needs Rust 1.88+ and board firmware v3.

```sh
cd tui
cargo run --release                      # choose a port from a list
cargo run --release -- /dev/ttyACM0      # or name it
```

| Key | Action |
|-----|--------|
| `c` / `d` | connect (choose a port) / disconnect |
| `p` or Space | pause the view; measuring and recording continue |
| Left / Right | pause and inspect single samples; Esc returns to live |
| `w` | time window: 5, 10, 30 or 60 s |
| `r` | start or stop recording to a new CSV file (`--record-to FOLDER` sets where) |
| `1` / `2` / `3` | show or hide the power / current / voltage graph |
| Tab | change which graph comes first, for when not all fit |
| `a` / `b` | reset the mean, min, max, charge and energy of channel A / B |
| `q` | quit |

- The large number and "now" are averages over 0.2 s. While inspecting they are the exact sample.
- Mean, min and max cover the time window chosen with `w`, the same period as the charts, but nothing from
  before a reset.
- A failed sensor read (65.528 V) is counted and left out. In the CSV it is an empty field. A failed *current* read looks
  like a real -0.8 mA (with a 50 mOhm shunt), so it cannot be detected.
- Charge and energy skip gaps longer than 0.2 s.
- If the board restarts or the port disappears, the app reconnects by itself.

Tests: `cargo test`, or `cargo test -- --include-ignored` to also run against the simulator built below.

## The simulator on a PC (Linux, WSL)

Needs CMake 3.28+, Ninja, Python 3 and a C++23 compiler.

```sh
cd sim
cmake -S . -B build -G Ninja && cmake --build build
./build/xpb-sim --link /tmp/xpb          # then point the client at /tmp/xpb
ctest --test-dir build -j8 --output-on-failure
```

Press Enter for the next scenario, or start with one: `--scenario noisy-link`.
Started with `&`, it leaves the keyboard and the screen alone; `kill -USR1` then switches scenarios.

## The simulator on a Raspberry Pi Pico

Needs `arm-none-eabi-gcc` 14+. Built on [Consulate](https://github.com/guilherme-daros/consulate), which is downloaded at
a fixed commit; add `-DFETCHCONTENT_SOURCE_DIR_CONSULATE=/path/to/consulate` to use a local checkout.

```sh
cd sim
cmake -S pico -B build-pico -G Ninja -DCMAKE_TOOLCHAIN_FILE=$PWD/pico/toolchain.cmake
cmake --build build-pico --target XpbSimDemoBareMetal
```

Hold BOOTSEL while plugging in the Pico, then copy `build-pico/XpbSimDemoBareMetal.uf2` to the drive that appears.

- LED: slow blink = idle, fast blink = waiting for the client's ACK, solid = streaming.
- Connect GP14 to GND briefly for the next scenario; the LED then blinks its number.
- To check a board in every scenario (about 45 s): `python3 tests/test_host.py --port /dev/ttyACM0`.
- The client must assert DTR, or the simulator sends nothing.

## Scenarios

| # | Name | What happens |
|---|------|--------------|
| 1 | `clean` | 5 V and 3.3 V rails, a slow load change on A, short spikes on B |
| 2 | `failed-reads` | About 2% of readings are a failed sensor read: 65.528 V, or about -0.8 mA |
| 3 | `noisy-link` | Corrupted and missing frames, stray bytes, and a 700 ms gap every 5 s |
| 4 | `lost-handshake` | The first two CONFIG frames are lost; the third arrives about 1 s after START |
| 5 | `reboot` | After 10 s of streaming the device goes back to idle and its clock restarts |
| 6 | `extremes` | Steps from -100 mA to 3.2 A |

In every scenario the device prints readable text while idle, and keeps streaming if the client disappears without STOP.

The spec calls its checksum CRC-8/MAXIM, but it is not the catalogued one: use polynomial `0x31`, init `0`, no
reflection, no final XOR. `sim/tests/TestCore.cpp` has example frames.

A client can also select a scenario itself: frame type `0xE0` with one payload byte, the number above minus 1. This is
the simulator's own addition to the protocol. While idle, the simulator answers `[XPB simulator] scenario: NAME`.

## Layout

- `sim/core`: protocol, session and fake sensor. Header-only, no heap, no I/O.
- `sim/host`: the PC version, on a pseudo-terminal.
- `sim/pico`: the firmware.
- `sim/tests`: unit tests, and end-to-end tests with a separate Python implementation of the protocol.

## License

[MIT](LICENSE)
