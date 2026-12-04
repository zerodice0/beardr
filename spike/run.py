#!/usr/bin/env python3
"""Run the loopback-only spike and retain evidence under spike/output/playwright/."""
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import shlex
import shutil
import signal
import socket
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parent


def run(argv, **kwargs):
    result = sp.run(argv, text=True, capture_output=True, timeout=kwargs.pop('timeout', 15), **kwargs)
    if result.returncode:
        raise sp.CalledProcessError(result.returncode, argv, result.stdout, result.stderr)
    return result.stdout.strip()


def wait_for(predicate, description, timeout=10):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = predicate()
        if result:
            return result
        time.sleep(0.05)
    raise TimeoutError(description)


def listening(port):
    with socket.socket() as conn:
        conn.settimeout(0.2)
        return conn.connect_ex(('127.0.0.1', port)) == 0


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=3)


def processes_using(path):
    marker = os.fsencode(path)
    found = []
    for proc in Path('/proc').iterdir():
        if not proc.name.isdecimal() or int(proc.name) == os.getpid():
            continue
        try:
            if any(marker in (proc / entry).read_bytes() for entry in ('cmdline', 'environ')):
                found.append(int(proc.name))
        except (OSError, ProcessLookupError):
            continue
    return found


def probe(temp, evidence):
    token = 'beardr-' + secrets.token_hex(4)
    username = pwd.getpwuid(os.getuid()).pw_name
    herdr = shutil.which('herdr')
    pi = shutil.which('pi')
    sshd = shutil.which('sshd') or '/usr/sbin/sshd'
    binary = Path(os.environ.get('SPIKE_BINARY', ROOT / 'target/debug/beardr-ssh-spike')).resolve()
    playwright = shlex.split(os.environ.get('SPIKE_PWCLI', 'playwright-cli'))
    home, workspace = temp / 'home', temp / 'work'
    for d in (home, workspace, temp / 'run', temp / 'cfg', temp / 'assets', temp / 'pi'):
        d.mkdir(mode=0o700)
    (temp / 'cfg/herdr.toml').write_text('[terminal]\ndefault_shell = "/bin/bash"\nshell_mode = "non_login"\n')
    # Intentionally do not inherit any HERDR_* identifiers or model credentials.
    clean = dict(PATH=os.environ['PATH'], HOME=str(home), SHELL='/bin/bash', TERM='xterm-256color',
                 LANG='C.UTF-8', XDG_RUNTIME_DIR=str(temp / 'run'), XDG_CONFIG_HOME=str(temp / 'cfg'),
                 XDG_STATE_HOME=str(temp / 'state'), XDG_CACHE_HOME=str(temp / 'cache'),
                 XDG_DATA_HOME=str(temp / 'data'), HERDR_CONFIG_PATH=str(temp / 'cfg/herdr.toml'), PS1='beardr$ ')
    command = [herdr, '--session', token]
    herdr_socket = temp / 'cfg/herdr/sessions' / token / 'herdr.sock'
    assert len(os.fsencode(herdr_socket)) < 108
    shutil.copyfile(ROOT / 'capture.py', workspace / 'capture.py')
    pi_agent = temp / 'pi'
    (pi_agent / 'models.json').write_text(json.dumps({'providers': {'spike': {
        'baseUrl': 'http://127.0.0.1:1/v1', 'api': 'openai-completions', 'apiKey': 'placeholder',
        'models': [{'id': 'beardr-offline', 'reasoning': True}],
    }}}))
    pi_command = ['env', f'PI_CODING_AGENT_DIR={pi_agent}', 'PI_HARDWARE_CURSOR=1', pi, '--offline',
                  '--no-session', '--no-extensions', '--no-skills', '--no-themes', '--no-prompt-templates',
                  '--no-tools', '--provider', 'spike', '--model', 'beardr-offline', '--thinking', 'low']
    (workspace / 'pi-offline').write_text('#!/bin/sh\n' + shlex.join(pi_command) + '\n' +
                                          'printf "BEARDR_PI_EXIT_%s\\n" "$?"\n')
    (workspace / 'pi-offline').chmod(0o700)

    pkg = run(['npm', 'pack', 'ghostty-web@0.4.0', '--silent'], cwd=temp,
              env={**clean, 'npm_config_cache': str(temp / 'npm-cache')}, timeout=45)
    run(['tar', '-xf', str(temp / pkg), '--strip-components=2', '-C', str(temp / 'assets'),
         'package/dist/ghostty-web.js', 'package/dist/ghostty-vt.wasm',
         'package/dist/__vite-browser-external-2447137e.js'], cwd=temp)
    for name in ('host', 'client', 'wrong-host'):
        run(['ssh-keygen', '-q', '-N', '', '-t', 'ed25519', '-f', str(temp / name)])
    fp = {name: run(['ssh-keygen', '-lf', str(temp / (name + '.pub'))]).split()[1]
          for name in ('host', 'wrong-host')}
    with socket.socket() as verifier:
        verifier.bind(('127.0.0.1', 0))
        port = verifier.getsockname()[1]
    ssh_config = temp / 'sshd_config'
    ssh_config.write_text(f'''Port {port}
ListenAddress 127.0.0.1
HostKey {temp}/host
AuthorizedKeysFile {temp}/client.pub
PidFile {temp}/sshd.pid
StrictModes no
AllowUsers {username}
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PermitUserRC no
AllowStreamLocalForwarding yes
# OpenSSH shares its local forwarding permission table with TCP forwarding.
# Disabling local TCP forwarding also denies direct-streamlocal channels.
AllowTcpForwarding local
AllowAgentForwarding no
X11Forwarding no
''')
    browser_env = {**clean, 'PLAYWRIGHT_BROWSERS_PATH': os.environ.get(
        'PLAYWRIGHT_BROWSERS_PATH', str(Path.home() / '.cache/ms-playwright')), 'TMPDIR': str(temp)}
    browser_options = {'headless': True, 'args': ['--use-gl=angle', '--use-angle=gl-egl',
                                                 '--ignore-gpu-blocklist', '--enable-gpu-rasterization']}
    if chrome := os.environ.get('SPIKE_CHROME'):
        browser_options['executablePath'] = chrome
    cfg = temp / 'playwright.json'
    cfg.write_text(json.dumps({'browser': {'launchOptions': browser_options,
                                           'contextOptions': {'viewport': {'width': 1000, 'height': 580}}}}))
    pw = playwright + [f'-s={token}']
    browser_attempted = False
    bridge_port = None
    services = []

    def launch(argv, logname, env):
        log = evidence / logname
        with log.open('w') as f:
            child = sp.Popen(argv, env=env, cwd=workspace, stdin=sp.DEVNULL,
                             stdout=f, stderr=sp.STDOUT, start_new_session=True)
        services.append((logname, child))
        return child, log

    def wait_log(child, log, regex):
        def match():
            text = log.read_text()
            if child.poll() is not None:
                raise RuntimeError(f'{log.name} exited {child.returncode}: {text}')
            return re.search(regex, text, re.MULTILINE)
        return wait_for(match, f'{log.name} missing {regex}: {log.read_text()}')

    try:
        ssh_daemon, ssh_log = launch([sshd, '-D', '-e', '-f', str(ssh_config)], 'sshd.log', clean)
        wait_log(ssh_daemon, ssh_log, rf'^Server listening on 127\.0\.0\.1 port {port}\.')
        server, herdr_log = launch(command + ['server'], 'herdr.log', clean)
        wait_log(server, herdr_log, r'^api socket: ' + re.escape(str(herdr_socket)) + '$')
        workspace_result = json.loads(run(command + ['workspace', 'create', '--cwd', str(workspace),
                                                     '--env', 'PS1=beardr$ '], env=clean))
        pane = workspace_result['result']['root_pane']['pane_id']
        rust_env = {**clean, 'SPIKE_SSH_PORT': str(port), 'SPIKE_HOST_PIN': fp['host'],
                    'SPIKE_USER': username, 'SPIKE_CLIENT_KEY': str(temp / 'client'),
                    'SPIKE_HERDR_SOCKET': str(herdr_socket), 'SPIKE_HERDR_BIN': herdr,
                    'SPIKE_PANE': pane, 'SPIKE_ASSETS': str(temp / 'assets')}
        # Deliberately make the client key unavailable in the negative case. A pin
        # mismatch must still be the failure, showing validation precedes authentication.
        fail = sp.run([binary, 'connect'], capture_output=True, text=True, timeout=12,
                      env={**rust_env, 'SPIKE_HOST_PIN': fp['wrong-host'], 'SPIKE_CLIENT_KEY': str(temp / 'absent')})
        (evidence / 'wrong-pin.log').write_text(f'exit={fail.returncode}\n{fail.stdout}{fail.stderr}')
        if fail.returncode == 0 or 'host key pin mismatch' not in fail.stderr:
            raise RuntimeError(f'negative pin test failed: {fail}')
        child, rust_log = launch([binary], 'bridge.log', rust_env)
        origin = wait_log(child, rust_log, r'^READY (http://127\.0\.0\.1:(\d+))$')
        bridge_port = int(origin[2])
        pw_dir = temp / 'playwright'
        pw_dir.mkdir()
        browser_attempted = True
        try:
            opened = run(pw + ['open', origin[1], '--config', str(cfg)], env=browser_env, cwd=pw_dir, timeout=30)
        except sp.CalledProcessError as exc:
            opened = exc.stdout + exc.stderr
            (evidence / 'browser-open.log').write_text(opened)
            raise RuntimeError(opened) from exc
        (evidence / 'browser-open.log').write_text(opened + '\n')
        (evidence / 'browser-snapshot.log').write_text(run(pw + ['snapshot'], env=browser_env, cwd=pw_dir) + '\n')
        # The CLI is used with a single scoped run-code command because key bytes,
        # the canvas buffer and the dynamic PTY resize are not exposed as DOM refs.
        result = sp.run(pw + ['run-code', '--filename', str(ROOT / 'probe-browser.js')],
                        env=browser_env, cwd=pw_dir, capture_output=True, text=True, timeout=90)
        (evidence / 'browser.log').write_text(result.stdout + result.stderr)
        for console in (pw_dir / '.playwright-cli').glob('console-*.log'):
            shutil.copyfile(console, evidence / console.name)
        for screenshot in pw_dir.rglob('*.png'):
            shutil.copyfile(screenshot, evidence / screenshot.name)
        visible = run(command + ['pane', 'read', '--raw', '--lines', '80', pane], env=clean)
        (evidence / 'pane.log').write_text(visible + '\n')
        if result.returncode != 0 or 'BEARDR_PI_EXIT_0' not in visible or 'input cleared; exit 0' not in result.stdout:
            raise RuntimeError('browser assertions failed (see browser.log and pane.log)')
    finally:
        cleanup = []
        if browser_attempted:
            try:
                cleanup.append(run(pw + ['close'], env=browser_env, cwd=pw_dir))
            except (sp.SubprocessError, OSError) as exc:
                cleanup.append(f'Playwright close returned: {exc}')
        if herdr_socket.is_socket():
            try:
                stopped = run(command + ['server', 'stop'], env=clean)
                cleanup.append(f'herdr --session {token} server stop: success {stopped}'.rstrip())
            except (sp.SubprocessError, OSError) as exc:
                cleanup.append(f'herdr server stop returned: {exc}')
        for name, proc in reversed(services):
            stop(proc)
            cleanup.append(f'{name} pid={proc.pid} exit={proc.returncode}')
        deadline = time.monotonic() + 3
        remaining = processes_using(temp)
        while remaining and time.monotonic() < deadline:
            time.sleep(0.1)
            remaining = processes_using(temp)
        if remaining:
            cleanup.append(f'Terminating remaining processes from the temporary directory: {remaining}')
            for pid in remaining:
                try:
                    os.kill(pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            time.sleep(0.4)
            remaining = processes_using(temp)
        open_ports = [p for p in [port, bridge_port] if p is not None and listening(p)]
        cleanup.extend([f'remaining processes: {remaining}', f'ports still listening: {open_ports}',
                        f'herdr socket exists: {herdr_socket.is_socket()}'])
        (evidence / 'cleanup.log').write_text('\n'.join(cleanup) + '\n')
        if remaining or open_ports or herdr_socket.is_socket():
            raise RuntimeError('incomplete cleanup (see cleanup.log)')


def interrupt(signum, _frame):
    raise KeyboardInterrupt(f'signal {signum}')


def main():
    signal.signal(signal.SIGTERM, interrupt)
    evidence = Path(tempfile.mkdtemp(prefix='ssh-', dir=ROOT / 'output/playwright'))
    print(f'evidence: {evidence}', flush=True)
    temp_path = None
    try:
        with tempfile.TemporaryDirectory(prefix='beardr-', dir='/tmp') as path:
            temp_path = Path(path)
            probe(temp_path, evidence)
    finally:
        if temp_path is not None:
            with (evidence / 'cleanup.log').open('a') as log:
                log.write(f'temporary directory and SSH keys removed: {not temp_path.exists()}\n')


if __name__ == '__main__':
    (ROOT / 'output/playwright').mkdir(parents=True, exist_ok=True)
    main()
