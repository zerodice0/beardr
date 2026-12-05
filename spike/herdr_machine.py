#!/usr/bin/env python3
"""Measure one saved Linux SSH machine; only a disposable named session receives input."""
import argparse
import base64
import contextlib
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import re
import secrets
import select
import shlex
import shutil
import signal
import socket
import statistics
import struct
import subprocess as sp
import sys
import tempfile
import time
import termios


def require(condition, detail):
    if not condition:
        raise RuntimeError(detail)


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(3)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait(3)


def wait(probe, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if value := probe():
            return value
        time.sleep(.02)
    raise TimeoutError('condition not met')


def ms(start):
    return round((time.perf_counter() - start) * 1000, 3)


def stats(samples):
    ordered = sorted(samples)
    return dict(n=len(samples), median=statistics.median(samples),
                p95=ordered[math.ceil(.95 * len(ordered)) - 1], max=ordered[-1])


def run(argv, *, data=None, env=None, check=True):
    return sp.run(argv, input=data, stdin=sp.DEVNULL if data is None else None,
                  capture_output=True, timeout=12, env=env, check=check)


# The supervisor owns its process group and private directory. Loss of its stdin
# cleans up even if the local Python process dies before running its ExitStack.
FIXTURE = r'''
import json, os, pathlib, select, shlex, shutil, signal, stat, subprocess, sys, time
root = pathlib.Path(sys.argv[1]); name, herdr = sys.argv[2:]
root.mkdir(mode=0o700)
server = None
try:
    env = {k:os.environ[k] for k in ('PATH',) if k in os.environ}
    env.update(HOME=str(root), SHELL='/bin/sh', LANG='C.UTF-8', TERM='xterm-256color',
               XDG_RUNTIME_DIR=str(root))
    for kind in ('config', 'data', 'cache', 'state'):
        env['XDG_'+kind.upper()+'_HOME'] = str(root / kind)
    config = root / 'config/herdr/config.toml'
    config.parent.mkdir(parents=True)
    env['HERDR_CONFIG_PATH'] = str(config)
    (root/'reader.py').write_text(READER)
    config.write_text('onboarding = false\n[terminal]\ndefault_shell = "/bin/sh"\nshell_mode = "non_login"\n')
    channel = config.parent / 'sessions' / name / 'herdr.sock'
    with (root/'server.log').open('wb') as log:
        server = subprocess.Popen([herdr, '--session', name, 'server'], env=env, cwd=root,
                                 stdin=subprocess.DEVNULL, stdout=log, stderr=log, start_new_session=True)
        for attempt in range(200):
            if channel.is_socket(): break
            if server.poll() is not None: raise RuntimeError('fixture server exited')
            time.sleep(.02)
        else: raise TimeoutError('fixture socket')
        def cli(*args):
            return subprocess.run([herdr, '--session', name, *args], env=env, cwd=root, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.PIPE, stderr=log, check=True, timeout=8).stdout
        created = json.loads(cli('workspace', 'create', '--cwd', str(root), '--label', 'Probe'))
        pane = created['result']['root_pane']['pane_id']
        cli('pane', 'run', pane, 'exec '+shlex.join([sys.executable, str(root/'reader.py'), str(root)])+
            ' 2>'+shlex.quote(str(root/'reader.stderr')))
        for attempt in range(200):
            if (root/'bytes').is_file(): break
            time.sleep(.02)
        else:
            if (root/'reader.stderr').is_file(): sys.stderr.write((root/'reader.stderr').read_text())
            raise TimeoutError('fixture recorder')
        print(json.dumps({'socket':str(channel), 'env':env}), flush=True)
        select.select([sys.stdin], [], [], 180)
except Exception:
    if (root/'server.log').is_file():
        sys.stderr.write((root/'server.log').read_text(errors='replace')[-8000:])
    raise
finally:
    try:
        if server is not None and server.poll() is None:
            subprocess.run([herdr, '--session', name, 'server', 'stop'], env=env, cwd=root,
                           stdin=subprocess.DEVNULL, capture_output=True, timeout=5)
            server.wait(timeout=5)
    finally:
        if server is not None and server.poll() is None:
            os.killpg(server.pid, signal.SIGKILL)
            server.wait(timeout=3)
        shutil.rmtree(root)
'''

READER = r'''
import os, signal, sys, termios, tty
from pathlib import Path
root = Path(sys.argv[1]); tty.setraw(0)
def size(*_):
    cols, rows = os.get_terminal_size(0)
    os.write(1, f'\r\nFIXTURE_SIZE_{cols}x{rows}\r\n'.encode())
signal.signal(signal.SIGWINCH, size)
with (root / 'bytes').open('ab', buffering=0) as out:
    os.write(1, b'\x1b[?2004h' + b''.join(f'\r\nHISTORY_{i:03d}'.encode() for i in range(120)))
    os.write(1, b'\r\nFIXTURE_READY\r\n')
    size()
    while data := os.read(0, 65536): out.write(data)
'''

# No mutation: verify the exact session/fixture token is gone, excluding self/ancestors.
VERIFY = r'''
import os, pathlib, sys
root, token = sys.argv[1:]; pid = os.getpid(); ours = set()
while pid > 1:
    ours.add(pid)
    try: pid = int(pathlib.Path(f'/proc/{pid}/stat').read_text().rsplit(')',1)[1].split()[1])
    except OSError: break
matches = []
for path in pathlib.Path('/proc').glob('[0-9]*/cmdline'):
    pid = int(path.parent.name)
    if pid in ours: continue
    try:
        if token.encode() in path.read_bytes(): matches.append(pid)
    except (OSError, ProcessLookupError): pass
print(len(matches), int(pathlib.Path(root).exists()))
'''


class Attach:
    def __init__(self, stack, ssh, command):
        self.fd, slave = pty.openpty()
        stack.callback(os.close, self.fd)
        self.resize(80, 24)
        env = {**os.environ, 'TERM': 'xterm-256color'}
        try:
            self.proc = sp.Popen([*ssh, '-tt', '-e', 'none', '--', *command], stdin=slave,
                                stdout=slave, stderr=sp.PIPE, env=env, start_new_session=True)
        finally:
            os.close(slave)
        stack.callback(self.proc.stderr.close)
        stack.callback(stop, self.proc)
        self.output = bytearray()
        os.set_blocking(self.fd, False)

    def resize(self, cols, rows):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack('HHHH', rows, cols, 0, 0))
        if hasattr(self, 'proc'):
            self.proc.send_signal(signal.SIGWINCH)

    def drain(self):
        while select.select([self.fd], [], [], 0)[0]:
            try:
                if not (data := os.read(self.fd, 65536)):
                    break
            except OSError:
                break
            self.output.extend(data)

    def see(self, *markers):
        self.drain()
        return all(marker in self.output for marker in markers)

    def finish(self):
        wait(lambda: self.proc.poll() is not None)
        self.drain()
        return (bytes(self.output) + self.proc.stderr.read()).decode(errors='replace')


def measure(selector, count, out, raw):
    herdr, ssh = shutil.which('herdr'), shutil.which('ssh')
    require(herdr and ssh, 'herdr and OpenSSH required')
    profiles = json.loads(run([herdr, 'machine', 'list', '--json']).stdout)
    matches = [r for r in profiles if selector in (r['id'], r['label'])]
    require(len(matches) == 1 and matches[0]['enabled'], 'select one enabled saved profile')
    row = matches[0]
    profile_id, target, session = (row[k] for k in ('id', 'target', 'session'))
    require(re.fullmatch('[0-9a-f]{32}', profile_id) and target and not target.startswith('-')
            and not any(ord(c) < 32 for c in target), 'invalid saved profile')
    jobs = len(profiles)
    del profiles, matches
    out['profile'] = {'id_format': '32 lowercase hex', 'enabled': True, 'catalog_rows': jobs}
    strict = [ssh, '-oBatchMode=yes', '-oStrictHostKeyChecking=yes', '-oUpdateHostKeys=no',
              '-oConnectTimeout=5', '-oServerAliveInterval=5', '-oServerAliveCountMax=2',
              '-oForwardAgent=no', '-oForwardX11=no']
    standalone = [*strict, '-oControlPath=none', '-oControlMaster=no', '-oClearAllForwardings=yes']

    def remote(prefix, command, data=None, check=True):
        return run([*prefix, '-T', '--', target, command], data=data, check=check)

    with tempfile.TemporaryDirectory(prefix='bdm-') as tmp, contextlib.ExitStack() as stack:
        tmp = Path(tmp)
        ctl, fwd = tmp/'ctl', tmp/'rpc'
        # Mux clients cannot silently open a second SSH transport on master loss.
        via = [*strict, '-S', str(ctl), '-oControlMaster=no', '-oProxyCommand=false']
        spawn_log = tmp/'ssh-count'
        spawn_log.touch()
        config = tmp/'config.toml'
        config.write_text('[remote]\nmanage_ssh_config = false\n')
        catalog = tmp/'state/herdr/client/endpoints.json'
        catalog.parent.mkdir(parents=True, mode=0o700)
        catalog.write_text(json.dumps({'version':1, 'ssh':[{k:row[k] for k in ('id','label','target','session','enabled')}]}))
        shim = tmp/'ssh'
        env = {**os.environ, 'XDG_STATE_HOME': str(tmp/'state'), 'HERDR_CONFIG_PATH': str(config),
               'XDG_CONFIG_HOME': str(tmp/'config'), 'XDG_CACHE_HOME': str(tmp/'cache'),
               'PATH': str(tmp)+os.pathsep+os.environ['PATH']}

        def ssh_shim(prefix):
            shim.write_text('#!/bin/sh\nprintf . >> ' + shlex.quote(str(spawn_log)) + '\nexec ' + shlex.join(prefix) + ' "$@"\n')
            shim.chmod(0o700)

        ssh_shim(standalone)
        started = time.perf_counter()
        stat = run([herdr,'machine','status',profile_id,'--json'], env=env, check=False)
        (raw/'status.json').write_bytes(stat.stdout)
        out['status'] = {'exit': stat.returncode, 'rows': [{k:r[k] for k in ('status',)} for r in json.loads(stat.stdout)],
                         'ms':ms(started), 'ssh_execs':spawn_log.stat().st_size}
        require(stat.returncode == 0 and out['status']['rows'] == [{'status':'reachable'}], 'saved machine is not reachable')

        def measure_cli(prefix, label):
            ssh_shim(prefix)
            result = {}
            for kind in ('workspace','tab','pane'):
                samples, launches = [], []
                for _ in range(count):
                    offset = spawn_log.stat().st_size
                    t = time.perf_counter()
                    response = run([herdr, '--machine', profile_id, kind, 'list'], env=env)
                    samples.append(ms(t))
                    launches.append(spawn_log.stat().st_size-offset)
                (raw/f'{label}-{kind}.json').write_bytes(response.stdout)
                reply = json.loads(response.stdout)
                result[kind] = {**stats(samples), 'ssh_execs': launches, 'top_keys': sorted(reply),
                                'result_keys': sorted(reply.get('result', {}))}
            out[label] = result

        measure_cli(standalone, 'cli_new_transport')
        local_lists = {}
        for kind in ('workspace','tab','pane'):
            p = run([herdr, kind, 'list'], check=False)
            local_lists[kind] = json.loads(p.stdout) if p.returncode == 0 else None

        detect = remote(standalone, 'uname -s; command -v herdr; command -v python3; herdr --version').stdout.decode().splitlines()
        require(len(detect) == 4 and detect[0] == 'Linux' and detect[1].startswith('/')
                and detect[2].startswith('/'), 'need Linux with herdr/python3 on remote SSH PATH')
        _, binary, py, version = detect
        out['versions'] = {'local':run([herdr,'--version']).stdout.decode().strip(), 'remote':version}
        master_log = stack.enter_context((raw/'master.stderr').open('wb'))

        def master():
            require(not ctl.exists(), 'unexpected previous SSH control socket')
            t = time.perf_counter()
            p = sp.Popen([*strict,'-M','-S',str(ctl),'-oControlPersist=no','-oClearAllForwardings=yes',
                          '-N','--',target], stdin=sp.DEVNULL, stdout=sp.DEVNULL, stderr=master_log)
            stack.callback(stop,p)
            wait(lambda: ctl.is_socket() and run([*via,'-O','check','--',target],check=False).returncode == 0)
            return p, ms(t)

        primary, out['master_start_ms'] = master()
        measure_cli([*via, '-oClearAllForwardings=yes'], 'cli_private_master')
        # This parser intentionally accepts the CLI result envelope as well as bare CLI result objects.
        def listed(obj, kind):
            if obj is None:
                return []
            return obj.get('result', obj)[{'workspace':'workspaces','tab':'tabs','pane':'panes'}[kind]]

        for kind in ('workspace','tab','pane'):
            remote_list = listed(json.loads((raw/f'cli_private_master-{kind}.json').read_bytes()),kind)
            here = listed(local_lists[kind],kind)
            keys = [f'{kind}_id', 'terminal_id'] if kind == 'pane' else [f'{kind}_id']
            out.setdefault('ids',{})[kind] = {'local_n':len(here),'remote_n':len(remote_list),
                **{k:{'remote_examples':[x[k] for x in remote_list[:3]],
                      'overlap_n':len({x[k] for x in here} & {x[k] for x in remote_list})} for k in keys}}

        def request(method, identifier='spike', **params):
            return json.dumps(dict(id=identifier, method=method, params=params)).encode()+b'\n'

        bridge = shlex.join([binary,'--session',session,'remote-api-bridge'])
        check_cmd = remote(via, bridge+' --check')
        capability = check_cmd.stdout.decode().strip()
        require(capability == 'herdr-api-bridge-v1', 'missing bridge v1')
        out['bridge_capability'] = capability
        one = request('pane.list','one'); two = request('tab.list','two')
        bridge_double = remote(via,bridge,one+two,check=False)
        (raw/'bridge-multiple.stdout').write_bytes(bridge_double.stdout)
        out['single_stdio_two_requests'] = {'exit':bridge_double.returncode,
                'reply_ids':[json.loads(x)['id'] for x in bridge_double.stdout.splitlines()]}
        for kind in ('workspace','tab','pane'):
            samples = []
            for _ in range(count):
                t = time.perf_counter()
                response = remote(via,bridge,request(f'{kind}.list'))
                samples.append(ms(t))
                require('result' in json.loads(response.stdout),'machine bridge list failed')
            out.setdefault('direct_stdio_private_master',{})[kind] = stats(samples)
        t = time.perf_counter()
        response = remote(via,bridge,request('session.snapshot'))
        obj = json.loads(response.stdout)
        out['snapshot'] = {'ms':ms(t),'bytes':len(response.stdout),
                           'result_keys':sorted(obj['result']['snapshot'])}

        name = 'bdm-'+secrets.token_hex(5)
        root = '/tmp/'+name
        def python_cmd(source, *args):
            encoded = base64.b64encode(source.encode()).decode()
            return shlex.join([py,'-c','import base64,sys;exec(base64.b64decode(sys.argv.pop(1)))',encoded,*args])

        fixture_log = stack.enter_context((raw/'fixture.stderr').open('wb'))
        child = sp.Popen([*standalone,'-T','--',target,python_cmd('READER = '+repr(READER)+'\n'+FIXTURE,root,name,binary)],
                         stdin=sp.PIPE, stdout=sp.PIPE, stderr=fixture_log)
        stack.callback(child.stdout.close)
        stack.callback(child.stdin.close)

        def verify_fixture():
            child.stdin.close()
            try:
                exit_code = child.wait(16)
            except sp.TimeoutExpired:
                stop(child)
                exit_code = child.returncode
            verifier = python_cmd(VERIFY,root,name)
            check = wait(lambda: remote(standalone, verifier).stdout.strip() == b'0 0', seconds=15)
            out['fixture_cleanup'] = {'verified':check,'supervisor_exit':exit_code}

        stack.callback(verify_fixture)
        require(bool(select.select([child.stdout],[],[],14)[0]), 'fixture startup timed out')
        line = child.stdout.readline()
        require(bool(line), 'fixture startup failed; see fixture.stderr')
        fixture = json.loads(line)
        require(fixture['socket'] == f'{root}/config/herdr/sessions/{name}/herdr.sock', 'unexpected fixture socket')
        assignments = [f'{k}={v}' for k,v in fixture['env'].items()]
        require(fixture['env']['HOME'] == root and all(fixture['env'][f'XDG_{x}_HOME'] == f'{root}/{x.lower()}'
                                                       for x in ('CONFIG','CACHE','DATA','STATE')), 'fixture not isolated')
        cli = ['env','-i',*assignments,binary,'--session',name]
        fixture_api = shlex.join([*cli,'remote-api-bridge'])
        status = json.loads(remote(via,shlex.join([*cli,'status','server','--json'])).stdout)
        require(status['running'] and status['socket'] == fixture['socket'], 'remote socket discovery disagrees')
        out['fixture_status'] = {k:status[k] for k in ('version','protocol','compatible')}

        def streamlocal():
            require(not fwd.exists(),'unexpected previous forward socket')
            t = time.perf_counter()
            forward = run([*via,'-O','forward','-L',f'{fwd}:{fixture["socket"]}','--',target], check=False)
            if forward.returncode:
                (raw/'forward.stderr').write_bytes(forward.stderr)
                return None
            require(fwd.is_socket(), 'forward socket was not created')
            return ms(t)

        out['streamlocal_setup_ms'] = streamlocal()
        strategy = out['streamlocal_setup_ms'] is not None
        out['fixture_rpc_transport'] = 'streamlocal' if strategy else 'stdio/private-master'

        def rpc(method, **params):
            data = request(method, **params)
            if strategy:
                with socket.socket(socket.AF_UNIX) as s:
                    s.settimeout(4)
                    s.connect(str(fwd))
                    s.sendall(data)
                    with s.makefile('rb') as reader:
                        response = reader.readline(4*1024*1024)
            else:
                response = remote(via,fixture_api,data).stdout
            reply = json.loads(response)
            require(reply.get('id') == 'spike' and 'result' in reply, f'RPC {method}: {reply.get("error")}')
            return reply['result']

        for kind in ('workspace','tab','pane'):
            calls = []
            for _ in range(count):
                t = time.perf_counter()
                rpc(f'{kind}.list')
                calls.append(ms(t))
            out.setdefault('fixture_rpc_latency',{})[kind] = stats(calls)
        panes = rpc('pane.list')['panes']
        require(len(panes)==1,'fixture must contain exactly one pane')
        pane_id, terminal_id = (panes[0][key] for key in ('pane_id','terminal_id'))
        term_cli = [*cli,'terminal','attach',terminal_id]
        cap = b'\x1b[?2026h'
        t = time.perf_counter()
        attach = Attach(stack,via,[target,shlex.join(term_cli)])
        wait(lambda: attach.see(cap,b'FIXTURE_READY',b'FIXTURE_SIZE_80x24'))
        out['attach_first_frame_ms'] = ms(t)
        t = time.perf_counter()
        attach.resize(103, 32)
        wait(lambda: attach.see(b'FIXTURE_SIZE_103x32'))
        out['resize_observed_ms'] = ms(t)

        t = time.perf_counter()
        busy = Attach(stack,via,[target,shlex.join(term_cli)])
        busy_msg = busy.finish()
        (raw/'busy.txt').write_text(busy_msg)
        out['busy'] = {'exit':busy.proc.returncode,'diagnostic': 'already has an attached client' in busy_msg,'ms':ms(t)}
        require(out['busy']['diagnostic'] and busy.proc.returncode != 0,'expected busy diagnostic')
        t = time.perf_counter()
        writer = Attach(stack,via,[target,shlex.join([*term_cli,'--takeover'])])
        wait(lambda: writer.see(cap,b'FIXTURE_READY'))
        prior_msg = attach.finish()
        (raw/'takeover.txt').write_text(prior_msg)
        out['takeover'] = {'ms':ms(t),'previous_exit':attach.proc.returncode,
                           'diagnostic':'taken over' in prior_msg}

        def capture():
            return remote(via,'cat '+shlex.quote(root+'/bytes')).stdout

        def scroll(n):
            return rpc('pane.scroll',pane_id=pane_id,offset_from_bottom=n)['pane']['scroll']['offset_from_bottom']

        def offset():
            return rpc('pane.get',pane_id=pane_id)['pane']['scroll']['offset_from_bottom']

        require(scroll(12) == 12 and scroll(0) == 0, 'scroll reset failed')
        start = len(capture())
        os.write(writer.fd,b'\x1b[5~')
        out['page_up_offset'] = wait(offset)
        require(capture()[start:] == b'' and scroll(0)==0, 'PgUp was not consumed as scroll')
        rpc('pane.send_text',pane_id=pane_id,text='한글')
        rpc('pane.send_input',pane_id=pane_id,text='a\rb')
        rpc('pane.send_keys',pane_id=pane_id,keys=['shift+enter'])
        expected = '한글'.encode()+b'\x1b[200~a\rb\x1b[201~\r'
        data = wait(lambda: got if len(got := capture()[start:]) >= len(expected) else None)
        out['inputs'] = {'scroll_reset':True,'received_hex':data.hex(),'expected_hex':expected.hex()}
        require(data == expected,'unexpected RPC input bytes')

        def reset_send(method, value):
            scroll(0)
            rpc(method,pane_id=pane_id,text=value)

        for label, send, pattern in (
            ('scroll_text',lambda: reset_send('pane.send_text','x'),b'x'),
            ('scroll_paste',lambda: reset_send('pane.send_input','x'),b'\x1b[200~x\x1b[201~'),
            ('key',lambda: rpc('pane.send_keys',pane_id=pane_id,keys=['shift+enter']),b'\r'),
        ):
            start = len(capture())
            times = []
            for _ in range(count):
                t = time.perf_counter()
                send()
                times.append(ms(t))
            expected = pattern*count
            require(wait(lambda: capture()[start:] == expected), 'timed input mismatch')
            out.setdefault('input_ack_latency',{})[label] = stats(times)

        for mode in ('rpc','pty'):
            start = len(capture())
            trials = count*5
            before = time.perf_counter()
            for i in range(trials):
                text = f'{mode}{i:04d};'
                if mode=='pty':
                    require(os.write(writer.fd,text.encode()) == len(text),'short PTY write')
                else:
                    rpc('pane.send_text',pane_id=pane_id,text=text)
                rpc('pane.send_keys',pane_id=pane_id,keys=['shift+enter'])
                writer.drain()
            expected = b''.join(f'{mode}{i:04d};\r'.encode() for i in range(trials))
            got = wait(lambda: b if len(b := capture()[start:]) >= len(expected) else None)
            (raw/f'order-{mode}.bin').write_bytes(got)
            out.setdefault('order',{})[mode] = {'trials':trials,'exact_sequence':got==expected,
                'matching_positions':sum(a==b for a,b in zip(got,expected)), 'bytes':len(got),'ms':ms(before)}
            if mode=='rpc': require(got==expected,'RPC input order differs')

        t = time.perf_counter()
        primary.kill()
        primary.wait(4)
        writer.finish()
        out['master_drop'] = {'attach_exit':writer.proc.returncode,'observed_ms':ms(t)}
        # The old forward may leave a stale local socket file after SIGKILL.
        for path in (fwd,ctl):
            path.unlink(missing_ok=True)
        t = time.perf_counter()
        _, reconnect_ms = master()
        if strategy:
            require(streamlocal() is not None, 'forward did not recover')
        same = rpc('pane.list')['panes'][0]['terminal_id'] == terminal_id
        reattach = Attach(stack,via,[target,shlex.join(term_cli)])
        wait(lambda: reattach.see(cap,b'FIXTURE_READY'))
        start = len(capture())
        rpc('pane.send_text',pane_id=pane_id,text='RECOVERED')
        wait(lambda: capture()[start:] == b'RECOVERED')
        out['reconnect'] = {'master_ms':reconnect_ms,'attach_and_input_ms':ms(t),'same_terminal':same,'takeover':False}
        require(same,'terminal identity changed after reconnect')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('machine', help='exact saved profile ID or unique label; explicitly authorizes a disposable remote session')
    parser.add_argument('--samples', type=int, default=10, choices=range(2,21), metavar='2..20')
    parser.add_argument('--raw', type=Path, required=True, help='new directory under spike/output (private timings/diagnostics)')
    args = parser.parse_args()
    ignored = (Path(__file__).resolve().parent/'output').resolve()
    raw = args.raw.resolve()
    require(raw.is_relative_to(ignored) and raw != ignored, '--raw must be a subdirectory of spike/output')
    raw.mkdir(parents=True,mode=0o700)
    os.umask(0o077)
    for sig in (signal.SIGINT,signal.SIGTERM):
        signal.signal(sig, lambda signum, _: sys.exit(128+signum))
    out = {}
    try:
        measure(args.machine,args.samples,out,raw)
    finally:
        print(json.dumps(out,ensure_ascii=False,indent=2))


if __name__ == '__main__':
    main()
