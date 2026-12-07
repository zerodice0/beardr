import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { createServer as http, request, type IncomingMessage } from 'node:http';
import { createServer as https } from 'node:https';
import { connect, type Socket } from 'node:net';
import { mkdir, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { openSync, closeSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

async function waitForSocket(path: string, process: ChildProcess) {
  for (let i = 0; i < 80; i++) {
    if (process.exitCode !== null || process.signalCode !== null) break;
    if (await stat(path).then(data => data.isSocket(), () => false)) return;
    await pause(100);
  }
  throw new Error(`Fixture socket unavailable: ${path}`);
}

export type PrepareGateway = (fixture: {
  root: string; env: NodeJS.ProcessEnv; start(label: string, command: string, args: string[]): ChildProcess;
}) => Promise<void>;

export async function withGateway<T>(evidence: string, run: (fixture: {
  origin: string; root: string; paneCwd: string; issueCode(peer?: 'device' | 'owner'): Promise<string>; issueQr(): Promise<string>;
  revokeQr(secret: string): Promise<string>; issueProbe(): Promise<string>; herdr(...args: string[]): string;
  rpc(method: string, params: object): Promise<unknown>;
  gatewayCli(...args: string[]): string;
  killGateway(): Promise<void>; stopGateway(): Promise<void>; startGateway(): Promise<void>;
}) => Promise<T>, prepare?: PrepareGateway, temporaryDirectory = tmpdir(), ownerAutoAuth = true) {
  if (process.getuid === undefined) throw new Error('The gateway fixture requires Unix sockets');
  const repo = fileURLToPath(new URL('../../', import.meta.url));
  await mkdir(evidence, { recursive: true });
  // Keep the failed execution's child logs when a fixture is retried.
  const logs = await mkdtemp(join(evidence, 'run-'));
  const root = await mkdtemp(join(temporaryDirectory, 'beardr-e2e-'));
  const config = join(root, 'config/herdr');
  const paneCwd = join(root, '한글 work');
  const name = 'browser';
  const herdrSocket = join(config, 'sessions', name, 'herdr.sock');
  const state = join(root, 'gateway');
  const localSocket = join(root, 'local.sock');
  const traffic = new Set<Socket>();
  const children: { child: ChildProcess; log: number }[] = [];
  const env: NodeJS.ProcessEnv = { PATH: `${root}:${process.env.PATH}`, LANG: 'C.UTF-8', TERM: 'xterm-256color', SHELL: '/bin/bash',
    HOME: root, XDG_CONFIG_HOME: join(root, 'config'), XDG_DATA_HOME: join(root, 'data'),
    XDG_STATE_HOME: join(root, 'state'), XDG_CACHE_HOME: join(root, 'cache'), XDG_RUNTIME_DIR: root,
    HERDR_CONFIG_PATH: join(config, 'config.toml'), BEARDR_STATE_DIR: state, BEARDR_HERDR_SOCKET: herdrSocket,
    BEARDR_HOST_LABEL: 'Isolated test PC', BEARDR_TAILSCALED_SOCKET: localSocket, BEARDR_TAILSCALED_UID: String(process.getuid()),
  };
  const local = http((req, res) => {
    const url = new URL(req.url ?? '/', 'http://localhost');
    res.setHeader('Content-Type', 'application/json');
    if (url.pathname === '/localapi/v0/status') {
      res.end(JSON.stringify({ BackendState: 'Running', Self: { ID: 'local-self', TailscaleIPs: ['100.64.0.3'], UserID: 1, DNSName: 'beardr.test.ts.net.' } }));
    } else if (url.pathname === '/localapi/v0/whois') {
      const id = url.searchParams.get('addr') === '100.64.0.1:0' ? 1 : 2;
      res.end(JSON.stringify({ Node: { StableID: `node-${id}`, User: id }, UserProfile: { ID: id } }));
    } else { res.writeHead(404); res.end(); }
  });
  let proxy: ReturnType<typeof https> | undefined;
  function start(label: string, command: string, args: string[]) {
    const log = openSync(join(logs, `${label}.log`), 'wx');
    const child = spawn(command, args, { cwd: repo, env, stdio: ['ignore', log, log] });
    child.on('error', error => console.error(`${label}:`, error.message));
    children.push({ child, log });
    return child;
  }
  function track(socket: Socket) {
    traffic.add(socket);
    socket.once('close', () => traffic.delete(socket));
  }

  try {
    await mkdir(config, { recursive: true });
    await mkdir(paneCwd);
    await writeFile(join(config, 'shell'), '#!/bin/sh\nexec /bin/bash --noprofile --rcfile "$HOME/config/herdr/bashrc" -i\n', { mode: 0o700 });
    // Read the editor buffer without submitting it or depending on terminal wrapping.
    await writeFile(join(config, 'bashrc'), `PS1='BEARDR_READY$ '
record_line() { printf '%s' "$READLINE_LINE" > "$PWD/input-line.tmp"; mv "$PWD/input-line.tmp" "$PWD/input-line"; }
bind -x '"\\C-g":record_line'
printf '\\033]7;file://localhost%s\\a' "$HOME"
`);
    await writeFile(join(root, 'beardr-order'), `#!/usr/bin/env python3
import os, sys, termios, tty
fd = sys.stdin.fileno()
state = termios.tcgetattr(fd)
try:
    tty.setraw(fd)
    os.write(1, b'\\x1b[>1uORDER_CAPTURE_READY\\r\\n')
    expected = b''.join(f'x{i:03d}'.encode() + b'\\x1b[13;2u' for i in range(80))
    actual = bytearray()
    while len(actual) < len(expected):
        actual.extend(os.read(fd, len(expected) - len(actual)))
    if actual == expected:
        os.write(1, b'ORDER_CAPTURE_OK\\r\\n')
    else:
        n = next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b)
        os.write(1, f'ORDER_CAPTURE_MISMATCH at {n}: {actual[n:n+16].hex()}\\r\\n'.encode())
finally:
    os.write(1, b'\\x1b[<u')
    termios.tcsetattr(fd, termios.TCSADRAIN, state)
`, { mode: 0o700 });
    await writeFile(join(root, 'beardr-history'), `#!/usr/bin/env python3
for i in range(1, 161):
    print(f'{"A" * 10 if i <= 110 else "Z" * 10} {i:03d}')
print('SCROLLBACK_FIXTURE_READY')
`, { mode: 0o700 });
    await writeFile(join(root, 'beardr-scroll-app'), `#!/usr/bin/env python3
import os, re, select, sys, termios, time, tty
fd = sys.stdin.fileno()
state = termios.tcgetattr(fd)
try:
    tty.setraw(fd)
    os.write(1, b'\\x1b[?1049h\\x1b[?1000h\\x1b[?1006hWHEEL_APP_READY\\r\\n')
    data = b''
    deadline = time.monotonic() + 6
    while time.monotonic() < deadline and not re.search(rb'\\x1b\\[<64;\\d+;\\d+M', data):
        if not select.select([fd], [], [], 0.25)[0]: continue
        data += os.read(fd, 4096)
    success = re.search(rb'\\x1b\\[<64;\\d+;\\d+M', data) is not None
finally:
    os.write(1, b'\\x1b[?1000l\\x1b[?1006l\\x1b[?1049l')
    termios.tcsetattr(fd, termios.TCSADRAIN, state)
with open('wheel-app-input.tmp', 'wb') as log:
    log.write(data)
os.replace('wheel-app-input.tmp', 'wheel-app-input')
print('SCROLL_APP_CAPTURED' if success else 'SCROLL_APP_MISSING')
`, { mode: 0o700 });
    await writeFile(join(root, 'beardr-dpad'), `#!/usr/bin/env python3
import os, select, sys, termios, time, tty
fd = sys.stdin.fileno()
state = termios.tcgetattr(fd)
try:
    tty.setraw(fd)
    os.write(1, b'\\x1b[?1lDPAD_CAPTURE_READY\\r\\n')
    data = b''
    deadline = time.monotonic() + 5
    while len(data) < 6 and time.monotonic() < deadline:
        if select.select([fd], [], [], 0.25)[0]: data += os.read(fd, 4096)
finally:
    termios.tcsetattr(fd, termios.TCSADRAIN, state)
with open('dpad-input.tmp', 'wb') as log:
    log.write(data)
os.replace('dpad-input.tmp', 'dpad-input')
`, { mode: 0o700 });
    await writeFile(join(root, 'beardr-flood'), `#!/usr/bin/env python3
import os, sys, time
cols, rows = os.get_terminal_size()
for i in range(300):
    sys.stdout.write('\\x1b[H' + '\\n'.join(chr(65 + (i + r) % 26) * (cols - 2) for r in range(rows - 1)))
    sys.stdout.flush()
    time.sleep(0.008)
print('\\r\\n19048375')
`, { mode: 0o700 });
    await writeFile(env.HERDR_CONFIG_PATH!, `onboarding = false\n[terminal]\ndefault_shell = ${JSON.stringify(join(config, 'shell'))}\nshell_mode = "non_login"\n`);
    local.listen(localSocket);
    await once(local, 'listening');
    const herdr = start('herdr', 'herdr', ['--session', name, 'server']);
    await waitForSocket(herdrSocket, herdr);
    execFileSync('herdr', ['--session', name, 'workspace', 'create', '--cwd', paneCwd, '--label', 'Gateway test'], { env, timeout: 3000 });
    await prepare?.({ root, env, start });
    // Most suites exercise the optional owner path; opt out to test a fresh installation.
    if (ownerAutoAuth) {
      await mkdir(state, { mode: 0o700 });
      await writeFile(join(state, 'owner-auth.json'), '{"enabled":true}', { mode: 0o600 });
    }
    const gatewayBin = join(repo, 'target/debug/beardr-gateway');
    const backend = join(state, 'http.sock');
    const control = join(state, 'ctl.sock');
    let gateway: ChildProcess;
    let runs = 0;
    async function startGateway() {
      const label = runs++ ? `gateway-${runs}` : 'gateway';
      gateway = start(label, gatewayBin, ['run']);
      try {
        await waitForSocket(backend, gateway);
      } catch (cause) {
        const controlExists = await stat(control).then(value => value.isSocket(), () => false);
        throw new Error(`Gateway ${label} failed to start (pid=${gateway.pid}, exit=${gateway.exitCode}, signal=${gateway.signalCode}, control=${controlExists}). Log: ${join(logs, `${label}.log`)}`, { cause });
      }
    }
    async function killGateway() {
      const exited = once(gateway, 'exit');
      if (!gateway.kill('SIGKILL')) throw new Error('Could not kill the fixture gateway');
      await exited;
      // A killed process cannot unlink sockets; don't let waitForSocket see stale paths.
      await Promise.all([rm(backend, { force: true }), rm(control, { force: true })]);
    }
    await startGateway();
    const key = join(root, 'key.pem'), cert = join(root, 'cert.pem');
    execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
      '-subj', '/CN=beardr.test.ts.net', '-keyout', key, '-out', cert], { stdio: 'ignore' });
    function forwarded(req: IncomingMessage) {
      const host = req.headers.host ?? '';
      return { ...req.headers, 'x-forwarded-host': host, 'x-forwarded-proto': 'https',
        'x-forwarded-for': host.startsWith('owner.') ? '100.64.0.1' : '100.64.0.2' };
    }
    proxy = https({ key: await readFile(key), cert: await readFile(cert) }, (req, res) => {
      const upstream = request({ socketPath: backend, method: req.method, path: req.url, headers: forwarded(req), agent: false }, response => {
        res.writeHead(response.statusCode ?? 502, response.headers);
        response.pipe(res);
      });
      upstream.on('error', () => { if (!res.headersSent) res.writeHead(502); res.end(); });
      // Let the gateway reject a request on headers without waiting for body bytes.
      upstream.flushHeaders();
      req.pipe(upstream);
    });
    proxy.on('connection', track);
    proxy.on('upgrade', (req, socket, head) => {
      const upstream = connect(backend);
      track(upstream);
      upstream.on('error', () => socket.destroy());
      socket.on('error', () => upstream.destroy());
      upstream.on('close', () => {
        // On EOF the pipe ends the TLS socket after flushing the final frames.
        // Destroying it here can discard the gateway's error and close frames.
        if (!upstream.readableEnded) socket.destroy();
      });
      socket.on('close', () => upstream.destroy());
      const lines = Object.entries(forwarded(req)).flatMap(([name, value]) => (Array.isArray(value) ? value : [value]).map(item => `${name}: ${item}`));
      upstream.write(`${req.method} ${req.url} HTTP/1.1\r\n${lines.join('\r\n')}\r\n\r\n`);
      upstream.write(head);
      socket.pipe(upstream).pipe(socket);
    });
    proxy.listen(0, '127.0.0.1');
    await once(proxy, 'listening');
    const address = proxy.address();
    if (!address || typeof address === 'string') throw new Error('HTTPS fixture did not start');
    function controlRequest(command: `code ${string}` | `qr ${string}` | 'probe' | `qr-revoke ${string}`) {
      return new Promise<string>((resolve, reject) => {
        const socket = connect(join(state, 'ctl.sock'));
        track(socket);
        let output = '';
        socket.on('error', reject);
        socket.setTimeout(2000, () => socket.destroy(new Error('Pairing credential request timed out')));
        socket.on('data', chunk => { output += chunk.toString(); });
        socket.on('end', () => resolve(output.trim()));
        socket.write(`${command}\n`);
      });
    }
    async function stopGateway() {
      const exited = once(gateway, 'exit');
      const stopped = execFileSync(gatewayBin, ['stop'], { env, cwd: repo, timeout: 6000, encoding: 'utf8' });
      if (!stopped.includes('beardr gateway stopped')) throw new Error('Gateway did not confirm stop');
      if (await Promise.race([exited.then(([code]) => code), pause(2500, 'timeout', { ref: false })]) !== 0
          || await stat(backend).then(() => true, () => false)
          || await stat(control).then(() => true, () => false)) {
        throw new Error('Gateway did not exit cleanly or left socket paths behind');
      }
    }
    function rpc(method: string, params: object): Promise<unknown> {
      return new Promise((resolve, reject) => {
        const socket = connect(herdrSocket);
        track(socket);
        let output = '';
        socket.on('error', reject);
        socket.setTimeout(2000, () => socket.destroy(new Error('Fixture RPC timed out')));
        socket.on('data', chunk => {
          output += chunk.toString();
          const line = output.indexOf('\n');
          if (line < 0) return;
          socket.destroy();
          try {
            const response = JSON.parse(output.slice(0, line));
            if (response.error) reject(new Error(JSON.stringify(response.error)));
            else resolve(response.result);
          } catch (error) { reject(error); }
        });
        socket.write(JSON.stringify({ id: 'graphics-fixture', method, params }) + '\n');
      });
    }
    const result = await run({ origin: `beardr.test.ts.net:${address.port}`, root, paneCwd,
      issueCode: (peer: 'device' | 'owner' = 'device') => controlRequest(`code https://${peer}.beardr.test.ts.net:${address.port}`),
      issueQr: () => controlRequest(`qr https://device.beardr.test.ts.net:${address.port}`),
      revokeQr: secret => controlRequest(`qr-revoke ${secret}`), issueProbe: () => controlRequest('probe'),
      rpc, killGateway, stopGateway, startGateway,
      gatewayCli: (...args) => execFileSync(gatewayBin, args, { env, cwd: repo, timeout: 6000, encoding: 'utf8' }),
      herdr: (...args) => execFileSync('herdr', ['--session', name, ...args], { env, timeout: 3000, encoding: 'utf8' }) });
    // Verify the control command stops the gateway and removes its sockets.
    await stopGateway();
    console.log('stop: CLI stopped the gateway and both sockets were cleaned up');
    return result;
  } finally {
    for (const socket of traffic) socket.destroy();
    proxy?.close();
    local.close();
    for (const { child, log } of children.reverse()) {
      try {
        if (child.pid && child.exitCode === null && child.signalCode === null) {
          child.kill('SIGTERM');
          const exited = once(child, 'exit');
          if (!await Promise.race([exited.then(() => true), pause(2500, false, { ref: false })])) {
            child.kill('SIGKILL');
            await exited;
          }
        }
      } finally { closeSync(log); }
    }
    await rm(root, { recursive: true, force: true });
  }
}
