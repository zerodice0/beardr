#!/usr/bin/env python3
"""Compare herdr 0.9.5 attach input with pane.send_text in a disposable raw pane."""
import argparse
import contextlib
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import termios
import threading
import time

PANE = r'''
import os, select, sys, time, tty
from pathlib import Path
root = Path(sys.argv[1]); tty.setraw(0)
mode = None
with (root / 'bytes').open('ab', buffering=0) as out:
    while True:
        new = (root / 'mode').read_text()
        if mode != new:
            mode = new
            os.write(1, b'\x1b[?2004l\x1b[<u')
            if mode == 'Bracketed': os.write(1, b'\x1b[?2004h')
            if mode == 'Kitty': os.write(1, b'\x1b[>1u')
            os.write(1, (f'\r\nBEARDR_MODE_{mode}\r\n').encode())
            (root / 'mode-ready').write_text(mode)
        if mode.startswith('Pause'):
            time.sleep(.004)
        elif select.select([0], [], [], .004)[0]:
            out.write(os.read(0, 65536))
'''


def wait(predicate, timeout=6):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        if result := predicate():
            return result
        time.sleep(.002)
    raise TimeoutError('fixture did not reach expected state')


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(3)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def metrics(samples):
    ordered = sorted(samples)
    return {'median_ms': round(statistics.median(ordered), 3),
            'p95_ms': round(ordered[int((len(ordered) - 1) * .95)], 3),
            'max_ms': round(ordered[-1], 3)}


def run(root, herdr, trials):
    cfg = root / 'config/herdr'
    cfg.mkdir(parents=True)
    config = cfg / 'config.toml'
    channel = cfg / 'sessions/probe/herdr.sock'
    capture = root / 'bytes'
    mode_file = root / 'mode'
    mode_ready = root / 'mode-ready'
    mode_file.write_text('Plain')
    (root / 'reader.py').write_text(PANE)
    shell = root / 'shell'
    (root / "codex").symlink_to(shutil.which("python3"))
    shell.write_text(f'#!/bin/sh\nexec "{root}/codex" "{root}/reader.py" "{root}"\n')
    shell.chmod(0o700)
    config.write_text(f'onboarding = false\n[terminal]\ndefault_shell = "{shell}"\nshell_mode = "non_login"\n')
    env = {'PATH': os.environ['PATH'], 'HOME': str(root), 'SHELL': '/bin/sh', 'TERM': 'xterm-256color',
           'LANG': 'C.UTF-8', 'HERDR_CONFIG_PATH': str(config), 'XDG_RUNTIME_DIR': str(root),
           **{f'XDG_{name.upper()}_HOME': str(root / name) for name in ('config', 'data', 'state', 'cache')}}
    cli = [herdr, '--session', 'probe']

    def rpc(method, **params):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(channel))
            conn.sendall(json.dumps({'id': 'probe', 'method': method, 'params': params}).encode() + b'\n')
            with conn.makefile('rb') as reader:
                return json.loads(reader.readline())

    def set_mode(mode):
        with tempfile.NamedTemporaryFile(dir=root, mode='w', delete=False) as temp:
            temp.write(mode)
        os.replace(temp.name, mode_file)
        wait(lambda: mode_ready.exists() and mode_ready.read_text() == mode)
        time.sleep(.06)  # Let herdr's VT process the application's mode sequence.

    with contextlib.ExitStack() as stack:
        log = stack.enter_context((root / 'server.log').open('wb'))
        server = subprocess.Popen([*cli, 'server'], env=env, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
        stack.callback(stop, server)
        wait(channel.is_socket)
        subprocess.run([*cli, 'workspace', 'create', '--cwd', str(root), '--label', 'Probe'],
                       env=env, check=True, stdout=subprocess.DEVNULL, timeout=5)
        pane = rpc('pane.list')['result']['panes'][0]
        pane_id, term_id = pane['pane_id'], pane['terminal_id']
        set_mode('Plain')
        master, slave = pty.openpty()
        stack.callback(os.close, master)
        try:
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 80, 0, 0))
            attach = subprocess.Popen([*cli, 'terminal', 'attach', term_id], env=env,
                                      stdin=slave, stdout=slave, stderr=slave, start_new_session=True)
        finally:
            os.close(slave)
        attached = threading.Event()

        def drain_output():
            buf = b''
            try:
                while True:
                    select.select([master], [], [])
                    try:
                        block = os.read(master, 65536)
                    except BlockingIOError:
                        continue
                    if not block:
                        break
                    if not attached.is_set():
                        buf = (buf + block)[-131072:]
                        if b'\x1b[?2026h' in buf:
                            attached.set()
            except OSError:  # EOF on the PTY master is commonly EIO.
                pass

        drain = threading.Thread(target=drain_output, name='attach-output')
        drain.start()
        stack.callback(drain.join, 3)
        stack.callback(stop, attach)
        if not attached.wait(5):
            raise TimeoutError('no synchronized frame from direct attach')
        os.set_blocking(master, False)

        def text(data):
            return rpc('pane.send_text', pane_id=pane_id, text=data.decode('utf-8'))

        def key():
            reply = rpc('pane.send_keys', pane_id=pane_id, keys=['shift+enter'])
            assert 'result' in reply, reply

        def raw(data):
            remaining = memoryview(data)
            end = time.monotonic() + 3  # Same deadline as gateway PTY input.
            while remaining:
                if not select.select([], [master], [], max(end - time.monotonic(), 0))[1]:
                    return {'error': {'code': 'pty_write_timeout'}}
                try:
                    remaining = remaining[os.write(master, remaining):]
                except BlockingIOError:
                    if time.monotonic() >= end:
                        return {'error': {'code': 'pty_write_timeout'}}
            return {'result': {}}

        def received(start, size):
            return wait(lambda: (data if len(data := capture.read_bytes()[start:]) >= size else None))

        results = {'version': subprocess.check_output([herdr, '--version'], text=True).strip(),
                   'ordering': {}, 'bytes': {}, 'saturation': {}}
        start = capture.stat().st_size
        key()
        wait(lambda: capture.stat().st_size > start)
        time.sleep(.03)
        shift = capture.read_bytes()[start:]
        results['shift_enter_hex'] = shift.hex()
        for method, send in [('attach', raw), ('send_text', text)]:
            reversed_count = interleaved = 0
            latencies = []
            for i in range(trials):
                data = f'letters{i:04d}'.encode()
                start = capture.stat().st_size
                before = time.perf_counter()
                reply = send(data)
                assert 'result' in reply, reply
                key()  # Immediately after the raw write or the RPC response.
                actual = received(start, len(data) + len(shift))
                latencies.append((time.perf_counter() - before) * 1000)
                if actual == shift + data:
                    reversed_count += 1
                elif actual != data + shift:
                    interleaved += 1
            results['ordering'][method] = {'trials': trials, 'reversed': reversed_count,
                                           'interleaved_or_other': interleaved, **metrics(latencies)}

        scenarios = {
            'Plain': {'korean': '한글'.encode(), 'emoji': '🙂🧸'.encode(), 'controls': b'\x00\x03\x04\t\r\n\x7f',
                      'bracketed-while-disabled': b'\x1b[200~a\r\nb\x1b[201~'},
            'Bracketed': {'bracketed': b'\x1b[200~a\r\nb\x1b[201~'},
            'Kitty': {'korean': '한글'.encode(), 'emoji': '🙂🧸'.encode(), 'controls': b'\x00\x03\x04\t\r\n\x7f',
                      'encoded-key': b'\x1b[13;2u'},
        }
        for mode, cases in scenarios.items():
            set_mode(mode)
            for label, sample in cases.items():
                pair = {}
                for method, send in [('attach', raw), ('send_text', text)]:
                    start = capture.stat().st_size
                    reply = send(sample)
                    assert 'result' in reply, reply
                    # A mode-specific difference may shorten the received sample.
                    time.sleep(.18)
                    pair[method] = capture.read_bytes()[start:].hex()
                results['bytes'][f'{mode}/{label}'] = {'submitted': sample.hex(), **pair,
                                                       'equal': pair['attach'] == pair['send_text']}
        # Mark the raw Python process as a synthetic agent. A blocked synthetic
        # submission holds the actor's data-command queue; no agent is launched.
        report = rpc('pane.report_agent', pane_id=pane_id, agent='codex', source='beardr-probe', state='idle')
        assert 'result' in report, report
        count, size = 1200, 4096
        for method, send in [('attach', raw), ('send_text', text)]:
            set_mode('Pause' + method)
            start = capture.stat().st_size
            failures = {}
            latencies = []
            marker = b'X' if method == 'attach' else b'Y'
            with socket.socket(socket.AF_UNIX) as blocked:
                blocked.connect(str(channel))
                blocked.settimeout(15)
                request = {'id': 'blocker', 'method': 'agent.prompt',
                           'params': {'target': pane_id, 'text': '#' * (128 * 1024)}}
                blocked.sendall(json.dumps(request).encode() + b'\n')
                assert not select.select([blocked], [], [], .15)[0], 'synthetic submission did not block'
                for i in range(1, count + 1):
                    before = time.perf_counter()
                    reply = send(marker * size)
                    latencies.append((time.perf_counter() - before) * 1000)
                    if 'error' in reply:
                        error = reply['error']
                        failure = failures.setdefault(error['code'], {'first_submission': i, 'count': 0,
                                                                        'message': error.get('message')})
                        failure['count'] += 1
                        if error['code'] == 'pty_write_timeout':
                            break
                resumed = time.perf_counter()
                set_mode('Plain')
                with blocked.makefile('rb') as reader:
                    reply = json.loads(reader.readline())
                    assert 'result' in reply, reply
                # Drain until capture has been stable for 750 ms, up to 30 s.
                last = -1
                settled = time.monotonic() + .75
                deadline = time.monotonic() + 30
                while time.monotonic() < min(settled, deadline):
                    current = capture.stat().st_size
                    if current != last:
                        last, settled = current, time.monotonic() + .75
                    time.sleep(.01)
            submitted = len(latencies) * size
            delivered = capture.read_bytes()[start:].count(marker)
            results['saturation'][method] = {'attempts': len(latencies), 'bytes_per_attempt': size,
                'bytes_submitted': submitted, 'bytes_delivered': delivered, 'failures': failures,
                'capture_settled': time.monotonic() >= settled,
                'resume_and_settle_ms': round((time.perf_counter() - resumed) * 1000, 1), **metrics(latencies)}
        return results


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--herdr', default='herdr')
    parser.add_argument('--trials', type=int, default=400)
    args = parser.parse_args()
    binary = shutil.which(args.herdr)
    if not binary or args.trials < 1:
        parser.error('pass an executable herdr and a positive trial count')
    if subprocess.check_output([binary, '--version'], text=True).strip() != 'herdr 0.9.5':
        parser.error('this probe expects herdr 0.9.5')
    with tempfile.TemporaryDirectory(prefix='beardr-order-') as fixture:
        print(json.dumps(run(Path(fixture), os.path.abspath(binary), args.trials), indent=2))
