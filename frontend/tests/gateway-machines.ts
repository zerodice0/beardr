import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash, X509Certificate } from 'node:crypto';
import { mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import { connect } from 'node:net';
import { join } from 'node:path';
import { setTimeout as pause } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { chromium, type Browser } from 'playwright';
import { withGateway } from './gateway-fixture.ts';
import { openSettings } from './sidebar-browser.ts';
import { startLoopbackSsh } from './loopback-sshd.ts';
import type { HostStatus, PaneInfo } from '../src/transport.ts';

const evidence = fileURLToPath(new URL('../../spike/output/machines-ssh/', import.meta.url));
const gateway = fileURLToPath(new URL('../../target/debug/beardr-gateway', import.meta.url));
const session = 'machines-remote';
const fixtures = [
  { digit: '1', target: 'beardr-loopback', session, code: null },
  { digit: '2', target: 'beardr-no-auth', session, code: 'machine_auth_required' },
  { digit: '3', target: 'beardr-unknown-key', session, code: 'machine_host_key_error' },
  { digit: '4', target: 'beardr-loopback', session: 'machines-not-running', code: 'machine_named_session_required' },
  { digit: '5', target: 'beardr-no-stream', session, code: 'machine_streamlocal_unavailable' },
];
const sharedId = fixtures[0].digit.repeat(32);
const hostId = `ssh:${sharedId}`;
const sharedLabel = 'Shared SSH fixture';

async function until<T>(read: () => Promise<T | undefined>, message: string, attempts = 80) {
  for (let i = 0; i < attempts; i++) {
    const value = await read();
    if (value !== undefined) return value;
    await pause(100);
  }
  throw new Error(message);
}

function control(root: string, command: string): Promise<{ result?: unknown; error?: { code: string } }> {
  return new Promise((resolve, reject) => {
    const socket = connect(join(root, 'gateway/ctl.sock'));
    let reply = '';
    socket.setEncoding('utf8');
    socket.setTimeout(24_000, () => socket.destroy(new Error(`Timed out: ${command}`)));
    socket.on('error', reject);
    socket.on('data', data => { reply += data; });
    socket.on('end', () => {
      try { resolve(JSON.parse(reply)); }
      catch (error) { reject(error); }
    });
    socket.write(`${command}\n`);
  });
}

async function testLastRemotePane(browser: Browser, base: string, local: PaneInfo, remote: PaneInfo) {
  const page = await browser.newPage({ ignoreHTTPSErrors: true, viewport: { width: 1200, height: 800 } });
  const attachments: { type: string; hostId: string; terminalId: string; focus?: boolean }[] = [];
  page.on('websocket', ws => {
    if (new URL(ws.url()).pathname !== '/api/ws') return;
    ws.on('framesent', ({ payload }) => {
      const { type, hostId, terminalId, focus } = JSON.parse(payload.toString());
      if (type === 'attach' || type === 'take-over') attachments.push({ type, hostId, terminalId, focus });
    });
  });
  const ready = page.locator('#connection-indicator[data-ready="true"]');
  const remoteChoice = page.locator('.host').filter({ has: page.getByText(sharedLabel, { exact: true }) }).locator('.pane-choice');
  const localChoice = page.locator('.host').filter({ has: page.getByText(local.host.label, { exact: true }) }).locator('.pane-choice');
  const assertAttach = async (index: number, pane: PaneInfo, focus?: false) => {
    await until(async () => attachments[index], `No attachment to ${pane.host.id} at index ${index}`, 150);
    assert.deepEqual(attachments[index], { type: 'attach', hostId: pane.host.id, terminalId: pane.terminalId, focus });
    await ready.waitFor({ timeout: 8000 });
  };
  try {
    await page.goto(`${base}/`);
    await assertAttach(0, local);
    await remoteChoice.click();
    await assertAttach(1, remote);
    await page.reload();
    await assertAttach(2, remote);

    // Hold back only the browser's readiness view. Attachments still use the real gateway and SSH daemon.
    let connecting = true;
    const hosts = await page.evaluate(async () => await (await fetch('/api/hosts')).json() as HostStatus[]);
    const waitingHosts = hosts.map(host => host.id === hostId ? { ...host, status: 'connecting' } : host);
    await page.route('**/api/panes', route => connecting ? route.fulfill({ json: [local] }) : route.continue());
    await page.route('**/api/hosts', route => connecting ? route.fulfill({ json: waitingHosts }) : route.continue());
    await page.reload();
    await assertAttach(3, local);
    connecting = false;
    await assertAttach(4, remote, false);
    await remoteChoice.and(page.locator('[aria-current="true"]')).waitFor();

    // Explicitly choosing even the current local pane supersedes the pending restore.
    connecting = true;
    await page.reload();
    await assertAttach(5, local);
    await localChoice.click();
    connecting = false;
    await remoteChoice.waitFor({ timeout: 12_000 });
    assert.equal(await localChoice.getAttribute('aria-current'), 'true');
    assert.equal(attachments.length, 6);
    console.log('last pane: shared SSH pane restored directly and once after readiness; explicit local choice cancelled it');
  } finally { await page.close(); }
}

let fixtureEnv: NodeJS.ProcessEnv;
await withGateway(evidence, async ({ root, origin, issueCode }) => {
  for (const { digit, code } of fixtures) {
    const reply = await control(root, `machines-check ${digit.repeat(32)}`);
    if (code) assert.equal(reply.error?.code, code, JSON.stringify(reply));
    else assert.deepEqual(reply, { result: true });
    console.log(`Readiness: ${code ?? 'key + known host + supported OpenSSH/herdr + named session + Unix socket ping OK'}`);
  }
  const cli = (args: string[]) => execFileSync(gateway, args, { env: fixtureEnv, timeout: 6000, encoding: 'utf8' });
  const shellQuote = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
  const share = execFileSync('script', ['-qec', `${shellQuote(gateway)} machines share ${sharedId}`, '/dev/null'], {
    input: 'yes\n', env: fixtureEnv, encoding: 'utf8', timeout: 20_000,
  });
  assert.match(share, /every paired device shell access/);
  assert.match(share, /Shared /);
  const policy = join(root, 'gateway/machines.json');
  assert.match(await readFile(policy, 'utf8'), new RegExp(sharedId));
  assert.equal((await stat(policy)).mode & 0o777, 0o600);

  const cert = new X509Certificate(await readFile(join(root, 'cert.pem')));
  const spki = createHash('sha256').update(cert.publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROMIUM_PATH || undefined,
    args: [`--ignore-certificate-errors-spki-list=${spki}`, '--no-proxy-server', '--host-resolver-rules=MAP *.beardr.test.ts.net 127.0.0.1', ...(process.platform === 'linux'
      ? ['--use-gl=angle', '--use-angle=gl-egl', '--ignore-gpu-blocklist', '--enable-gpu-rasterization'] : [])] });
  try {
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    page.setDefaultTimeout(8000);
    const base = `https://owner.${origin}`;
    // A real loopback document gives Chromium the correct address space for WebSocket access.
    assert.ok((await page.goto(`${base}/api/build`))?.ok());
    const panes = () => page.evaluate(async () => {
      const response = await fetch('/api/panes');
      if (!response.ok) throw new Error(`/api/panes: HTTP ${response.status}`);
      return await response.json() as PaneInfo[];
    });
    const pane = await until(async () => (await panes()).find(p => p.host.id === hostId), 'Shared SSH pane did not appear');
    const localPane = (await panes()).find(p => p.host.id === 'local');
    assert.ok(localPane);
    await testLastRemotePane(browser, base, localPane, pane);
    await page.evaluate(({ hostId, terminalId }) => new Promise<void>((resolve, reject) => {
      const ws = new WebSocket(`wss://${location.host}/api/ws`);
      const state = document.body.dataset;
      const deadline = setTimeout(() => reject(new Error('Timed out attaching or reading the remote shell')), 6000);
      let text = '';
      let written = false;
      ws.onopen = () => ws.send(JSON.stringify({ type: 'attach', hostId, terminalId, cols: 80, rows: 24 }));
      ws.onmessage = ({ data }) => {
        const msg = JSON.parse(data);
        if (msg.type === 'pty-data' || msg.type === 'snapshot') {
          text += atob(msg.data);
          ws.send(JSON.stringify({ type: 'pty-ack', offset: msg.offset }));
          if (text.includes('BEARDR_SSH_OK')) {
            clearTimeout(deadline);
            resolve();
          }
        } else if (msg.type === 'input-ready' && !written) {
          state.imageToken = msg.imageToken;
          written = true;
          ws.send(JSON.stringify({ type: 'input', id: 1, data: "printf '%s%s\\n' BEARDR_ SSH_OK\r" }));
        } else if (msg.type === 'error') {
          state.gatewayError = msg.code;
          if (!written) reject(new Error(`Attach failed: ${msg.code}`));
        }
      };
      ws.onclose = ({ code }) => {
        state.close = String(code);
        clearTimeout(deadline);
        reject(new Error(`Socket closed before the remote shell replied: ${code}`));
      };
    }), { hostId, terminalId: pane.terminalId });
    console.log('Share + attach: remote pane ran the shell marker command through SSH');
    const remoteVideo = await page.evaluate(async ({ hostId, terminalId }) => {
      const token = document.body.dataset.imageToken!;
      const mp4 = new Uint8Array(3 * 1024 * 1024);
      mp4.set([0, 0, 0, 24, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0, 0, 0, 0, 0x69, 0x73, 0x6f, 0x6d, 0x6d, 0x70, 0x34, 0x31]);
      const send = async (kind: string, body: Uint8Array) => {
        const response = await fetch(`/api/pane/image?hostId=${hostId}&terminalId=${terminalId}${kind}`, {
          method: 'POST', body: new Blob([body.buffer as ArrayBuffer]), headers: { 'Content-Type': 'application/octet-stream', 'X-Beardr-Image-Token': token } });
        return { status: response.status, body: await response.json() };
      };
      return { good: await send('&kind=video', mp4), bad: await send('&kind=video', new Uint8Array(64)) };
    }, { hostId, terminalId: pane.terminalId });
    assert.equal(remoteVideo.good.status, 200, JSON.stringify(remoteVideo.good));
    assert.match(remoteVideo.good.body.path, /\.beardr\/paste-\d{8}-\d{6}-[a-f0-9]{12}\.mp4$/);
    assert.equal((await stat(remoteVideo.good.body.path)).size, 3 * 1024 * 1024);
    assert.equal(remoteVideo.bad.status, 415);
    assert.equal(remoteVideo.bad.body.error.code, 'invalid_video_format');
    console.log('Remote video: streamed to the SSH machine as .mp4; invalid bytes rejected');
    const state = join(root, 'gateway');
    const masters = async () => {
      const names = (await readdir(state)).filter(name => name.startsWith('s'));
      const exists = await Promise.all(names.map(name => stat(join(state, name, 'c')).then(info => info.isSocket(), () => false)));
      return names.filter((_, index) => exists[index]);
    };
    assert.equal((await masters()).length, 1, 'Expected one live SSH sharing master');
    assert.match(cli(['machines', 'unshare', sharedId]), /Unshared/);
    await page.waitForFunction(() => document.body.dataset.close !== undefined, undefined, { timeout: 3000 });
    assert.equal(await page.evaluate(() => document.body.dataset.gatewayError), 'unknown_host');
    assert.ok(!(await panes()).some(p => p.host.id === hostId));
    assert.doesNotMatch(await readFile(policy, 'utf8'), new RegExp(sharedId));
    await until(async () => (await masters()).length === 0 || undefined, 'SSH master survived unshare', 30);
    console.log('Unshare: the active attach and SSH master closed, and the remote pane disappeared');

    const code = await issueCode('owner');
    const paired = await page.evaluate(async code => (await fetch('/api/devices/pair', {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ code, label: 'Machine admin test' }),
    })).status, code);
    assert.equal(paired, 204);
    const devices: { id: string }[] = JSON.parse(cli(['devices', 'list']));
    cli(['devices', 'promote', devices[0].id]);
    await page.goto(`${base}/`);
    await openSettings(page);
    const row = page.locator('#machine-settings-list li').filter({ has: page.getByText(sharedLabel, { exact: true }) });
    await row.getByRole('button', { name: '공유 켜기' }).click();
    const dialog = page.getByRole('alertdialog', { name: '원격 머신 공유' });
    assert.match(await dialog.innerText(), /SSH 대상: beardr-loopback,/);
    await dialog.getByRole('button', { name: '공유 켜기' }).click();
    await row.getByText('공유 중 · 상태 파일에 저장', { exact: true }).waitFor();
    assert.equal(JSON.parse(await readFile(policy, 'utf8'))[sharedId].target, fixtures[0].target);
    await until(async () => (await panes()).find(p => p.host.id === hostId), 'Web-shared SSH pane did not appear');

    const catalogFile = join(root, 'state/herdr/client/endpoints.json');
    const catalog = JSON.parse(await readFile(catalogFile, 'utf8'));
    const newTarget = 'beardr-loopback-updated';
    catalog.ssh[0].target = newTarget;
    await writeFile(catalogFile, JSON.stringify(catalog));
    await until(async () => (await panes()).every(p => p.host.id !== hostId) || undefined, 'Changed target continued to serve panes');
    // Reopen the settings to read the latest catalog snapshot.
    await page.locator('#close-settings').click();
    await openSettings(page);
    await row.getByRole('button', { name: '다시 공유' }).click();
    assert.match(await dialog.innerText(), /SSH 대상 또는 이름 있는 세션이 바뀌었습니다/);
    assert.match(await dialog.innerText(), /SSH 대상: beardr-loopback-updated,/);
    await dialog.getByRole('button', { name: '공유 켜기' }).click();
    await row.getByText('공유 중 · 상태 파일에 저장', { exact: true }).waitFor();
    assert.equal(JSON.parse(await readFile(policy, 'utf8'))[sharedId].target, newTarget);
    await until(async () => (await panes()).find(p => p.host.id === hostId), 'Reapproved SSH pane did not appear');
    await row.getByRole('button', { name: '공유 끄기' }).click();
    await row.getByText('공유 안 함', { exact: true }).waitFor();
    await until(async () => (await masters()).length === 0 || undefined, 'Reapproved SSH master survived web unshare', 30);
    console.log('Web share: promoted owner cookie + dialog, changed target blocked then reapproved, and web unshare cleaned up');
  } finally {
    await browser.close();
  }
}, async fixture => {
  const { root, env, start } = fixture;
  fixtureEnv = env;
  const folder = join(root, 'config/herdr/sessions', session);
  start('herdr-machines', 'herdr', ['--session', session, 'server']);
  await until(async () => (await stat(join(folder, 'herdr.sock')).catch(() => undefined))?.isSocket() || undefined,
    'Isolated remote herdr socket did not start');
  execFileSync('herdr', ['--session', session, 'workspace', 'create', '--cwd', root, '--label', 'SSH machines fixture'], { env, timeout: 3000 });
  await startLoopbackSsh(fixture);
  const catalog = join(root, 'state/herdr/client');
  await mkdir(catalog, { recursive: true });
  await writeFile(join(catalog, 'endpoints.json'), JSON.stringify({ version: 1, ssh: fixtures.map(({ digit, target, session }) => ({
    id: digit.repeat(32), label: digit === fixtures[0].digit ? sharedLabel : target, target, session, enabled: true,
  })) }));
}, '/tmp');