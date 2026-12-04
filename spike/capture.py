#!/usr/bin/env python3
"""Log bytes received by the pane TTY with and without Kitty disambiguation."""
import os
import select
import sys
import termios
import tty


def read_burst(fd, timeout):
    data = bytearray()
    while select.select([fd], [], [], timeout)[0]:
        chunk = os.read(fd, 4096)
        if not chunk:
            break
        data.extend(chunk)
        timeout = 0.04
    return bytes(data)


def report(line):
    os.write(sys.stdout.fileno(), (line + "\r\n").encode())


def main():
    mode = sys.argv[1]
    assert mode in {"legacy", "kitty"}
    fd = sys.stdin.fileno()
    original = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        if mode == "kitty":
            os.write(sys.stdout.fileno(), b"\x1b[>1u")
        os.write(sys.stdout.fileno(), b"\x1b[?u")
        reply = read_burst(fd, 0.5)
        report(f"CAPTURE_MODE {mode} {reply.hex(' ') or '-'}")
        report(f"CAPTURE_READY_{mode}")
        while True:
            received = read_burst(fd, 45)
            if not received or received in (b"\x03", b"\x1b[99;5u"):
                break
            report("CAPTURE_RX " + received.hex(" "))
    finally:
        if mode == "kitty":
            os.write(sys.stdout.fileno(), b"\x1b[<u")
        termios.tcsetattr(fd, termios.TCSADRAIN, original)
        report(f"CAPTURE_END_{mode}")


if __name__ == "__main__":
    main()
