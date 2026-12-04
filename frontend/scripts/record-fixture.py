#!/usr/bin/env python3
"""Record an isolated herdr 0.9.5 attach stream and pane-read reference (Linux)."""

import argparse
import base64
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

COLS, ROWS = 40, 16
TEXT = (
    '\x1b[2J\x1b[H'
    '╭────┬────╮\r\n'
    '│ VT │ OK │\r\n'
    '╰────┴────╯\r\n'
    '\r\n'
    '\x1b[38;2;91;199;163mTruecolor\x1b[0m\r\n'
    '|한글|\r\n'
    '|😀|\r\n'
    'fixture-ready'
)


def wait_for(test, timeout=8):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if test():
            return
        time.sleep(.03)
    raise TimeoutError('herdr fixture did not become ready')


def record(root):
    herdr = shutil.which('herdr')
    if not herdr or subprocess.check_output([herdr, '--version'], text=True).strip() != 'herdr 0.9.5':
        raise RuntimeError('herdr 0.9.5 is required')
    session = f'beardr-phase1-{root.name.rsplit("-", 1)[-1]}'
    for directory in ('home', 'config', 'work', 'run', 'cache', 'state', 'data'):
        (root / directory).mkdir(mode=0o700)
    config = root / 'config/herdr.toml'
    config.write_text('[terminal]\ndefault_shell = "/bin/bash"\nshell_mode = "non_login"\n')
    env = dict(PATH=os.environ['PATH'], HOME=str(root / 'home'), SHELL='/bin/bash',
               TERM='xterm-256color', LANG='C.UTF-8', HERDR_CONFIG_PATH=str(config))
    for name, directory in [('CONFIG', 'config'), ('CACHE', 'cache'), ('STATE', 'state'),
                            ('DATA', 'data'), ('RUNTIME', 'run')]:
        env[f'XDG_{name}_HOME' if name != 'RUNTIME' else 'XDG_RUNTIME_DIR'] = str(root / directory)
    socket = root / 'config/herdr/sessions' / session / 'herdr.sock'
    command = [herdr, '--session', session]
    options = dict(cwd=root / 'work', env=env)

    def cli(*args):
        proc = subprocess.run(command + list(args), **options, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, check=True, timeout=6)
        if not proc.stdout.strip():
            return None
        data = json.loads(proc.stdout)
        if 'error' in data:
            raise RuntimeError(data['error'])
        return data.get('result', data)

    def read_pane(pane, format_name):
        args = ['pane', 'read', pane, '--format', format_name, '--source', 'visible']
        if format_name == 'ansi':
            args.append('--raw')
        return subprocess.check_output(command + args, **options, stdin=subprocess.DEVNULL, text=True, timeout=6)

    def stop(child):
        if child is not None and child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=2)

    def own_processes():
        owned = []
        home = os.fsencode(f'HOME={env["HOME"]}')
        for file in Path('/proc').glob('[0-9]*/environ'):
            try:
                if home in file.read_bytes().split(b'\0'):
                    owned.append(int(file.parent.name))
            except OSError:
                pass
        return owned

    with (root / 'herdr.log').open('wb') as log:
        server = subprocess.Popen(command + ['server'], **options, stdin=subprocess.DEVNULL,
                                  stdout=log, stderr=log, start_new_session=True)
        attach, master = None, None
        try:
            wait_for(socket.exists)
            workspace = cli('workspace', 'create', '--label', 'fixture', '--cwd', str(root / 'work'), '--focus')
            pane = workspace['root_pane']
            trigger = root / 'render'
            # Keep the fixture alive so no shell prompt can overwrite the snapshot.
            script = root / 'fixture.py'
            script.write_text('import os, time\n' +
                              f'while not os.path.exists({str(trigger)!r}): time.sleep(.02)\n' +
                              f'os.write(1, {TEXT.encode()!r})\nwhile True: time.sleep(1)\n')
            cli('pane', 'run', pane['pane_id'], 'exec ' + shlex.join([sys.executable, str(script)]))
            master, slave = pty.openpty()
            try:
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', ROWS, COLS, COLS * 8, ROWS * 16))
                attach = subprocess.Popen(command + ['terminal', 'attach', pane['terminal_id']],
                                          **options, stdin=slave, stdout=slave, stderr=log,
                                          start_new_session=True,
                                          preexec_fn=lambda: fcntl.ioctl(slave, termios.TIOCSCTTY, 0))
            finally:
                os.close(slave)
            capture = bytearray()

            def drain():
                if select.select([master], [], [], .1)[0]:
                    try:
                        capture.extend(os.read(master, 65536))
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                return bool(capture)

            wait_for(drain)
            trigger.touch()
            # herdr may paint styled spans or cursor movements between characters.
            expected = read_pane(pane['pane_id'], 'text')
            deadline = time.monotonic() + 8
            while b'fixture-ready' not in capture or 'fixture-ready' not in expected:
                if time.monotonic() > deadline:
                    raise TimeoutError('fixture marker was not present in attach and pane read')
                drain()
                expected = read_pane(pane['pane_id'], 'text')
            drain()
            ansi = read_pane(pane['pane_id'], 'ansi')
            return dict(herdr='0.9.5', cols=COLS, rows=ROWS, attachBase64=base64.b64encode(capture).decode(),
                        paneText=expected, paneAnsi=ansi)
        finally:
            try:
                stop(attach)
                if master is not None:
                    os.close(master)
                if socket.exists():
                    cli('server', 'stop')
            finally:
                stop(server)
                wait_for(lambda: not socket.exists() and not own_processes(), timeout=4)
                print(f'Cleaned {session}: no socket or owned processes', file=sys.stderr)


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    signal.signal(signal.SIGTERM, interrupted)
    with tempfile.TemporaryDirectory(prefix='br-fixture-') as directory:
        data = record(Path(directory))
    args.output.write_text(json.dumps(data, indent=2, ensure_ascii=False) + '\n')


if __name__ == '__main__':
    main()
