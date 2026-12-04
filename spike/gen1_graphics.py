#!/usr/bin/env python3
"""Record gen-1 graphics with a real herdr TUI and direct attach (Linux, stdlib only)."""
import base64
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import selectors
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import uuid
import zlib

from gen1_graphics_vt import replay
from gen1_graphics_wire import decode, hello, request

ROOT = Path(__file__).resolve().parent
EXPECTED_VERSION = 'herdr 0.9.5'
PHONE = (40, 20)
DESKTOP = (100, 32)
STOP_SIGNALS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)


def png():
    def chunk(kind, data):
        return (struct.pack('>I', len(data)) + kind + data
                + struct.pack('>I', zlib.crc32(kind + data)))
    pixels = (b'\0' + b'\xff\x20\x40\xff' * 16) * 16
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', 16, 16, 8, 6, 0, 0, 0))
            + chunk(b'IDAT', zlib.compress(pixels)) + chunk(b'IEND', b''))


def append(path, **event):
    with path.open('a') as handle:
        handle.write(json.dumps(dict(t=time.monotonic(), **event), ensure_ascii=False) + '\n')


def fixture(temp, label):
    """Run in a pane's own PTY; control through files so no focus or keys are needed."""
    seq = 0
    marker = temp / f'{label}.cmd'
    log = temp / f'{label}.jsonl'
    img = png()
    signal.signal(signal.SIGWINCH, lambda *_: None)
    previous = None
    while True:
        size = os.get_terminal_size(1)
        if size != previous:
            append(log, label=label, event='resize', size=list(size))
            previous = size
        if marker.exists():
            number, action = marker.read_text().split()
            if int(number) != seq:
                seq = int(number)
                out = sys.stdout.buffer
                if action == 'draw':
                    # At row 6, column 7 (one-based), mark the exact image origin in text.
                    # C=1 keeps the cursor there. 3x2 is independent of image pixel size.
                    apc = (b'\x1b_Ga=T,f=100,i=37,p=1,c=3,r=2,C=1,q=2;'
                           + base64.b64encode(img) + b'\x1b\\')
                    out.write(b'\x1b[2J\x1b[HGFX-' + label.encode() + b'\x1b[6;7H@'
                              + b'\x1b[6;7H' + apc)
                    if label == 'target':
                        # Fits the attach PTY but not a 40x20 whole-tab surface with two panes.
                        edge = apc.replace(b'i=37,p=1', b'i=38,p=2')
                        out.write(b'\x1b[15;31H&\x1b[15;31H' + edge + b'\x1b[6;7H')
                elif action == 'scroll':
                    out.write(f'\x1b[{size.lines};1H\r\n\r\n'.encode())
                elif action == 'delete':
                    out.write(b'\x1b_Ga=d,d=I,i=37,q=2;\x1b\\')
                elif action != 'mark':
                    raise ValueError(action)
                # Use a fixed row and save/restore the cursor so measurement does not scroll.
                out.write(f'\x1b7\x1b[2;1H\x1b[2K{label}:{seq}:{size.columns}x{size.lines}\x1b8'.encode())
                out.flush()
                append(log, label=label, event=action, seq=seq, size=list(size),
                       png_sha256=hashlib.sha256(img).hexdigest() if action == 'draw' else None)
        time.sleep(.025)


class Trial:
    def __init__(self, temp, output):
        self.temp, self.output = temp, output
        self.session = f'gfx-{uuid.uuid4().hex[:8]}'
        self.command = [shutil.which('herdr'), '--session', self.session]
        self.selector = selectors.DefaultSelector()
        self.children = {}
        self.fds = {}
        self.pending = {}
        self.events = {}
        self.seq = 0
        self.example_pty = self.temp / 'home'
        self.socket = temp / 'cfg/herdr/sessions' / self.session / 'herdr.sock'
        for path in ('home', 'work', 'run', 'cfg', 'state', 'cache', 'data'):
            (temp / path).mkdir(mode=0o700)
        config = temp / 'cfg/herdr.toml'
        config.write_text('[terminal]\ndefault_shell = "/bin/bash"\nshell_mode = "non_login"\n')
        self.env = dict(PATH=os.environ['PATH'], HOME=str(self.example_pty), SHELL='/bin/bash',
                        TERM='xterm-256color', LANG='C.UTF-8', XDG_RUNTIME_DIR=str(temp / 'run'),
                        XDG_CONFIG_HOME=str(temp / 'cfg'), XDG_STATE_HOME=str(temp / 'state'),
                        XDG_CACHE_HOME=str(temp / 'cache'), XDG_DATA_HOME=str(temp / 'data'),
                        HERDR_CONFIG_PATH=str(config), PS1='gfx$ ')
        self.server_pid = None

    def log(self, **event):
        append(self.output / 'timeline.jsonl', **event)

    def cli(self, *args):
        proc = subprocess.run(self.command + list(args), cwd=self.temp / 'work', env=self.env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=5)
        self.log(event='cli', args=args, status=proc.returncode, stdout=proc.stdout, stderr=proc.stderr)
        proc.check_returncode()
        if proc.stdout.strip():
            value = json.loads(proc.stdout)
            if 'error' in value:
                raise RuntimeError(value)
            return value.get('result', value)

    def spawn(self, name, args, size=None, bridge=False):
        with (self.output / f'{name}.stderr.log').open('wb') as err:
            if size:
                master, slave = pty.openpty()
                fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', size[1], size[0], size[0] * 8, size[1] * 16))

                def controlling_tty():
                    fcntl.ioctl(slave, termios.TIOCSCTTY, 0)

                try:
                    child = subprocess.Popen(self.command + args, cwd=self.temp / 'work', env=self.env,
                                             stdin=slave, stdout=slave, stderr=err, start_new_session=True,
                                             preexec_fn=controlling_tty)
                except BaseException:
                    os.close(master)
                    raise
                finally:
                    os.close(slave)
                self.fds[name] = master
            else:
                child = subprocess.Popen(self.command + args, cwd=self.temp / 'work', env=self.env,
                                         stdin=subprocess.PIPE if bridge else subprocess.DEVNULL,
                                         stdout=subprocess.PIPE, stderr=err, start_new_session=True)
                self.fds[name] = child.stdout.fileno()
        self.children[name] = child
        self.selector.register(self.fds[name], selectors.EVENT_READ, name)
        if bridge:
            self.pending[name], self.events[name] = bytearray(), []
        self.log(event='spawn', name=name, pid=child.pid, size=size)
        return child

    def pump(self, seconds=.15):
        deadline = time.monotonic() + seconds
        while (left := deadline - time.monotonic()) > 0:
            for key, _ in self.selector.select(left):
                name = key.data
                try:
                    data = os.read(key.fd, 65536)
                except OSError as err:
                    if err.errno != errno.EIO or name not in ('tui', 'attach'):
                        raise
                    data = b''
                if not data:
                    self.selector.unregister(key.fd)
                    self.log(event='eof', name=name)
                    continue
                suffix = 'frames.bin' if name in self.pending else 'pty.bin' if name != 'server' else 'log'
                with (self.output / f'{name}.{suffix}').open('ab') as log:
                    log.write(data)
                    end = log.tell()
                if name not in self.pending:
                    if name in ('tui', 'attach'):
                        self.log(event='pty_bytes', name=name, end=end, size=len(data))
                    continue
                buf = self.pending[name]
                buf.extend(data)
                while len(buf) >= 4:
                    n = struct.unpack_from('<I', buf)[0]
                    if n > 16 * 1024 * 1024:
                        raise ValueError(f'{name} frame too large: {n}')
                    if len(buf) < n + 4:
                        break
                    event = decode(bytes(buf[4:n + 4]))
                    del buf[:n + 4]
                    self.events[name].append(event)
                    append(self.output / f'{name}.jsonl', **event)

    def wait(self, predicate, label, timeout=5):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump(.08)
            result = predicate()
            if result:
                return result
        raise RuntimeError(f'timed out waiting for {label}')

    def issue(self, label, action):
        self.seq += 1
        marker = self.temp / f'{label}.cmd'
        replacement = marker.with_suffix('.next')
        replacement.write_text(f'{self.seq} {action}')
        replacement.replace(marker)
        trace = self.temp / f'{label}.jsonl'

        def completed():
            if trace.exists():
                for line in reversed(trace.read_text().splitlines()):
                    event = json.loads(line)
                    if event.get('seq') == self.seq:
                        return event
            return None

        result = self.wait(completed, f'{label} {action}')
        self.log(event='fixture', result=result)
        return result

    def bridge(self, case, size, active=False):
        child = self.spawn(case, ['remote-client-bridge'], bridge=True)
        child.stdin.write(hello(*size, active=active))
        child.stdin.flush()
        metadata = self.wait(lambda: self.latest(case, 'shell.snapshot.v1'), f'{case} snapshot')
        welcome = self.latest(case, 'endpoint.welcome.v1')
        if not welcome or welcome['data'].get('error') or welcome['data']['generation'] != 1:
            raise RuntimeError(f'{case} invalid welcome: {welcome}')
        self.log(event='hello', case=case, surface_size=size, surface_active=active, direct_graphics=False)
        return metadata['data']

    def latest(self, case, kind):
        return next((x for x in reversed(self.events[case]) if x['kind'] == kind), None)

    def rpc(self, case, method, **params):
        boot = self.latest(case, 'shell.snapshot.v1')['data']['boot_id']
        ident = f'{case}-{method}'
        stream = self.children[case].stdin
        stream.write(request(boot, ident, method, **params))
        stream.flush()
        self.log(event='bridge_request', case=case, method=method, params=params)
        def response():
            chunks = [x for x in self.events[case] if x.get('id') == ident and x['kind'] == 'response']
            return json.loads(''.join(x['data'] for x in chunks)) if chunks and chunks[-1]['final'] else None
        value = self.wait(response, method)
        if 'error' in value:
            raise RuntimeError(value)
        return value

    def sample(self, stage, case=None, mark=True):
        marks = {label: self.issue(label, 'mark') for label in self.panes} if mark else {}
        snapshot = self.cli('api', 'snapshot')['snapshot']
        layout = {label: self.cli('pane', 'layout', '--pane', item['pane_id'])['layout']
                  for label, item in self.panes.items() if label != 'left'}
        self.pump(.25)
        attach = replay((self.output / 'attach.pty.bin').read_bytes(), PHONE)
        tui = replay((self.output / 'tui.pty.bin').read_bytes(), DESKTOP)
        marker = None
        if marks:
            target = marks['target']
            marker = f"target:{target['seq']}:{target['size'][0]}x{target['size'][1]}"
        append(self.output / 'screens.jsonl', stage=stage, attach=attach, tui=tui)
        surfaces = [e for e in self.events[case] if e['kind'] == 'PaneSurface'] if case else []
        self.log(event='sample', stage=stage, case=case, sizes={k: v['size'] for k, v in marks.items()},
                 attach_live=self.children['attach'].poll() is None,
                 attach_marker=attach['lines'][1] == marker if marker else None,
                 tui_live=self.children['tui'].poll() is None,
                 surface_count=len(surfaces), last_revision=surfaces[-1]['surface_revision'] if surfaces else None,
                 layout=layout, api_focus={k: v for k, v in snapshot.items() if k.startswith('focused_')})
        return surfaces[-1] if surfaces else None

    def close(self, name):
        proc = self.children[name]
        fd = self.fds.pop(name)
        try:
            self.selector.unregister(fd)
        except KeyError:
            pass
        if name in self.pending and proc.stdin:
            proc.stdin.close()
        if name in ('tui', 'attach'):
            os.close(fd)
        try:
            proc.wait(timeout=1)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait(timeout=2)
        if proc.stdout:
            proc.stdout.close()
        self.log(event='exit', name=name, pid=proc.pid, status=proc.returncode)

    def cleanup(self):
        for name in list(reversed(self.fds)):
            if name != 'server':
                self.close(name)
        if 'server' in self.fds:
            try:
                if self.socket.exists():
                    self.cli('server', 'stop')
            finally:
                self.close('server')
        deadline = time.monotonic() + 3
        tag = b'HOME=' + os.fsencode(self.example_pty)
        while True:
            pids = []
            for directory in Path('/proc').glob('[0-9]*'):
                try:
                    env = (directory / 'environ').read_bytes().split(b'\0')
                    argv = (directory / 'cmdline').read_bytes().split(b'\0')
                except OSError:
                    continue
                if tag in env or self.session.encode() in argv:
                    pids.append(int(directory.name))
            if not pids or time.monotonic() > deadline:
                break
            time.sleep(.1)
        for label in ('left', 'target', 'other'):
            trace = self.temp / f'{label}.jsonl'
            if trace.exists():
                shutil.copyfile(trace, self.output / trace.name)
        append(self.output / 'cleanup.jsonl', named_session=self.session, pids_remaining=pids,
               socket_exists=self.socket.exists())
        self.selector.close()
        if pids or self.socket.exists():
            raise RuntimeError(f'incomplete cleanup: processes={pids}, socket={self.socket.exists()}')

    def run(self):
        version = subprocess.check_output([self.command[0], '--version'], env=self.env, text=True).strip()
        if version != EXPECTED_VERSION:
            raise RuntimeError(f'expected {EXPECTED_VERSION}, found {version}')
        self.log(event='version', version=version, session=self.session, expected_origin=[6, 5], png_sha256=hashlib.sha256(png()).hexdigest())
        self.spawn('server', ['server'])
        self.wait(self.socket.exists, 'isolated server API socket')
        one = self.cli('workspace', 'create', '--label', 'gfx-trial', '--cwd', str(self.temp / 'work'), '--focus')
        a = one['tab']['tab_id']
        left = one['root_pane']
        target = self.cli('pane', 'split', left['pane_id'], '--direction', 'right', '--focus')['pane']
        two = self.cli('tab', 'create', '--workspace', one['workspace']['workspace_id'], '--label', 'gfx-other', '--no-focus')
        b = two['tab']['tab_id']
        self.panes = dict(left=left, target=target, other=two['root_pane'])
        self.log(event='topology', focused_tab=a, background_tab=b, panes=self.panes)
        self.cli('tab', 'focus', a)
        self.spawn('tui', [], size=DESKTOP)
        self.pump(1.2)
        os.write(self.fds['tui'], b'\x1b[I')
        self.pump(.3)
        for label, item in self.panes.items():
            args = [sys.executable, str(Path(__file__).resolve()), '--fixture', str(self.temp), label]
            self.cli('pane', 'run', item['pane_id'], shlex.join(args))
            self.issue(label, 'draw')
        self.cli('pane', 'list', '--workspace', one['workspace']['workspace_id'])
        self.spawn('attach', ['terminal', 'attach', target['terminal_id']], size=PHONE)
        self.wait(lambda: (self.output / 'attach.pty.bin').exists(), 'attach output')
        self.wait(lambda: self.issue('target', 'mark')['size'] == list(PHONE), 'phone PTY resize')
        self.sample('attach-baseline')

        # Target pane is first focused, then inactive while we attach the same pane.
        for case, tab in [('inactive-focused', a), ('inactive-background', b)]:
            self.cli('tab', 'focus', tab)
            self.sample(case + '-before')
            self.bridge(case, DESKTOP)
            self.issue('target', 'draw')
            self.pump(1.0)
            self.sample(case + '-after', case)
            self.close(case)

        for case, size, tab, focus in [('active-desktop-no-focus', DESKTOP, a, False),
                                       ('active-phone-no-focus', PHONE, a, False),
                                       ('active-background-no-focus', DESKTOP, b, False),
                                       ('active-background-focus', DESKTOP, b, True)]:
            self.cli('tab', 'focus', tab)
            self.sample(case + '-before')
            self.bridge(case, size)
            self.rpc(case, 'client_shell.surface.set', active=True)
            self.wait(lambda: self.latest(case, 'PaneSurface'), f'{case} active surface')
            self.sample(case + '-activated', case)
            if focus:
                self.rpc(case, 'tab.focus', tab_id=a)
                self.sample(case + '-focused-target', case)
            if case == 'active-desktop-no-focus':
                self.issue('target', 'draw')
                self.sample('before-output-scroll', case)
                self.issue('target', 'scroll')
                self.sample('after-output-scroll', case)
                os.write(self.fds['attach'], b'\x1b[5~')
                self.sample('after-attach-page-up', case, mark=False)
                os.write(self.fds['attach'], b'\x1b[6~')
                self.sample('after-attach-page-down', case, mark=False)
                self.issue('target', 'delete')
                self.sample('after-delete', case)
                self.issue('target', 'draw')
                self.sample('after-redraw', case)
            self.close(case)
            self.sample(case + '-disconnected')


def interrupted(sig, _frame):
    raise KeyboardInterrupt(f'signal {sig}')


def main():
    if shutil.which('herdr') is None:
        raise SystemExit('herdr is not installed')
    for sig in STOP_SIGNALS:
        signal.signal(sig, interrupted)
    out_parent = ROOT / 'output/gen1-graphics'
    out_parent.mkdir(parents=True, exist_ok=True)
    output = Path(tempfile.mkdtemp(prefix='run-', dir=out_parent))
    print(f'Evidence: {output.relative_to(ROOT.parent)}', flush=True)
    with tempfile.TemporaryDirectory(prefix='bdr-gfx-') as name:
        trial = Trial(Path(name), output)
        try:
            trial.run()
        finally:
            for sig in STOP_SIGNALS:
                signal.signal(sig, signal.SIG_IGN)
            trial.cleanup()


if __name__ == '__main__':
    if sys.argv[1:2] == ['--fixture']:
        fixture(Path(sys.argv[2]), sys.argv[3])
    elif len(sys.argv) == 1:
        main()
    else:
        raise SystemExit(f'usage: {sys.argv[0]}')
