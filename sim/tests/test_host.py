#!/usr/bin/env python3
"""End-to-end checks of the simulator over a serial port, with a second, independent protocol implementation.

  test_host.py path/to/xpb-sim SCENARIO     starts the PC version and tests it
  test_host.py --port /dev/ttyACM0 [SCENARIO...]
                                            tests a Pico, by default in every scenario
"""

import os
import select
import struct
import subprocess
import sys
import termios
import time
import tty

START, ACK, STOP, CONFIG, DATA = 0xC0, 0xC1, 0xC2, 0xFE, 0x01
SELECT = 0xE0  # the simulator's own addition
SCENARIOS = ["clean", "failed-reads", "noisy-link", "lost-handshake", "reboot", "extremes"]
CHECKS = [*SCENARIOS, "reconnect"]


def crc8(data):
    """Remainder of a polynomial long division, unlike the shift register in the C++ code."""
    value = int.from_bytes(data, "big") << 8
    for bit in range(value.bit_length() - 1, 7, -1):
        if value >> bit & 1:
            value ^= 0x131 << (bit - 8)
    return value


def frame(kind, payload=b""):
    body = bytes([kind, len(payload)]) + payload
    return b"\xaa\x55" + body + bytes([crc8(body)])


class Client:
    def __init__(self, port):
        self.port = port
        self.open()

    def open(self):
        self.fd = os.open(self.port, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        self.buffer = b""
        tty.setraw(self.fd)

    def go_idle(self):
        """A board may still be in a session from before."""
        self.send(STOP)
        time.sleep(0.2)
        termios.tcflush(self.fd, termios.TCIFLUSH)

    def close(self):
        os.close(self.fd)

    def send(self, kind, payload=b""):
        os.write(self.fd, frame(kind, payload))

    def select(self, scenario):
        """Selects a scenario and waits until the device confirms it."""
        self.go_idle()
        self.send(SELECT, bytes([SCENARIOS.index(scenario)]))
        raw = self.read(0.5)[1]
        assert f"scenario: {scenario}\n".encode() in raw, f"{scenario} was not confirmed; is the firmware current?"
        termios.tcflush(self.fd, termios.TCIFLUSH)

    def read(self, seconds, enough=lambda frames: False):
        """Returns (frames, all raw bytes) seen within the time, or until enough(frames)."""
        frames, raw = [], b""
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and not enough(frames):
            if not select.select([self.fd], [], [], 0.02)[0]:
                continue
            chunk = os.read(self.fd, 4096)
            raw += chunk
            self.buffer += chunk
            while (at := self.buffer.find(b"\xaa\x55")) >= 0 and len(self.buffer) >= at + 5:
                length = self.buffer[at + 3]
                if length > 32:
                    self.buffer = self.buffer[at + 2 :]
                    continue
                end = at + 5 + length
                if len(self.buffer) < end:
                    break
                body, crc = self.buffer[at + 2 : end - 1], self.buffer[end - 1]
                if crc8(body) == crc:
                    frames.append((body[0], body[2:]))
                    self.buffer = self.buffer[end:]
                else:
                    self.buffer = self.buffer[at + 2 :]
        return frames, raw

    def handshake(self, timeout=2.0):
        self.send(START)
        frames, _ = self.read(timeout, lambda seen: any(kind == CONFIG for kind, _ in seen))
        configs = [payload for kind, payload in frames if kind == CONFIG]
        assert configs, "no CONFIG frame"
        shunt_a, shunt_b, version = struct.unpack("<ffB", configs[0])
        assert abs(shunt_a - 0.05) < 1e-6 and abs(shunt_b - 0.05) < 1e-6 and version == 1
        self.send(ACK)

    def samples(self, seconds):
        return [struct.unpack("<ffffI", payload) for kind, payload in self.read(seconds)[0] if kind == DATA]


def clean(client):
    _, raw = client.read(1.5)
    assert raw.startswith(b"A: ") and raw.isascii(), f"expected idle text, got {raw[:60]!r}"
    client.handshake()
    samples = client.samples(3)
    assert 285 <= len(samples) <= 305, f"{len(samples)} samples in 3 s"
    assert all(4.9 < s[0] < 5.1 and 3.2 < s[2] < 3.4 for s in samples)
    assert all(b[4] > a[4] for a, b in zip(samples, samples[1:]))
    client.send(STOP)
    client.read(0.2)
    frames, raw = client.read(1.5)
    assert not frames and raw.startswith(b"A: "), "did not go back to idle"


def failed_reads(client):
    client.handshake()
    samples = client.samples(5)
    assert any(s[0] > 65 or s[2] > 65 for s in samples), "no failed reads"
    assert sum(s[0] < 5.1 for s in samples) > len(samples) * 0.9


def noisy_link(client):
    client.handshake()
    samples = client.samples(6)
    assert all(4.9 < s[0] < 5.1 for s in samples), "a corrupted frame got through"
    gaps = [b[4] - a[4] for a, b in zip(samples, samples[1:])]
    assert max(gaps) >= 700, f"longest gap {max(gaps)} ms"
    assert sum(gap > 10 for gap in gaps) > 5


def lost_handshake(client):
    began = time.monotonic()
    client.handshake()
    assert 0.9 < time.monotonic() - began < 1.4
    assert client.samples(0.5)


def reboot(client):
    client.handshake()
    before = client.samples(9.5)
    _, raw = client.read(1.5)
    assert b"boot" in raw
    client.handshake()
    after = client.samples(0.5)
    assert after and after[0][4] < before[-1][4], "the clock did not restart"


def extremes(client):
    client.handshake()
    currents = [s[1] / 0.05 for s in client.samples(12.5)]
    assert min(currents) < -0.09 and max(currents) > 3.1


def reconnect(client):
    """A client that disappears without STOP finds the device still streaming, and START begins a new session."""
    client.handshake()
    assert client.samples(0.3)
    client.close()
    time.sleep(0.5)
    client.open()
    assert client.samples(0.3), "should still be streaming"
    client.handshake()
    assert client.samples(0.3)


def main():
    if sys.argv[1] == "--port":
        client = Client(sys.argv[2])
        failed = False
        for check in sys.argv[3:] or CHECKS:
            try:
                client.select("clean" if check == "reconnect" else check)
                globals()[check.replace("-", "_")](client)
                print(f"{check}: passed", flush=True)
            except AssertionError as error:
                failed = True
                print(f"{check}: FAILED {error}", flush=True)
        client.select("clean")
        client.close()
        sys.exit(failed)
    binary, scenario = sys.argv[1:]
    args = [binary, "--scenario", "clean" if scenario == "reconnect" else scenario]
    process = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True)
    try:
        port = process.stdout.readline().removeprefix("port: ").strip()
        client = Client(port)
        globals()[scenario.replace("-", "_")](client)
        client.close()
    finally:
        process.terminate()
        output = process.communicate(timeout=5)[0]
        print(output)
    assert process.returncode == 0


if __name__ == "__main__":
    main()
