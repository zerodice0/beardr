import assert from 'node:assert/strict';
import test, { type TestContext } from 'node:test';
import { createHerdrRunner, findExactPane, matchHerdrKey, requests, targetOf, usableKeys } from '../src/herdr-commands.ts';
import { bindHerdrControls } from '../src/herdr-controls.ts';
import type { HerdrKeys, PaneInfo } from '../src/transport.ts';
import { currentAccess } from '../src/web-access.ts';
import { GatewayError, WebSocketTransport } from '../src/web-transport.ts';

const keys: HerdrKeys = {
  source: 'config', prefix: { mods: ['ctrl'], key: 'p' },
  commands: [
    { command: 'new-tab', prefix: true, mods: ['shift'], key: 't' },
    { command: 'new-tab', prefix: true, mods: [], key: 'ㅆ' },
    { command: 'split-right', prefix: true, mods: [], key: 'v' },
    { command: 'split-down', prefix: true, mods: [], key: 'minus' },
    { command: 'pane-left', prefix: true, mods: [], key: 'left' },
    { command: 'tab-next', prefix: false, mods: ['shift', 'ctrl'], key: 'l' },
    { command: 'goto', prefix: true, mods: ['ctrl'], key: 'g' },
  ], unsupported: [{ prefix: true, key: 'd', mods: [] }],
};
function event(key: string, extra: Partial<KeyboardEvent> = {}) {
  return { key, code: '', isComposing: false, keyCode: 0, ctrlKey: false, altKey: false, shiftKey: false,
    metaKey: false, repeat: false, getModifierState: () => false, ...extra };
}

test('herdr physical positions work on Korean keyboards, with jamo fallback and exact modifiers', () => {
  const prefix = event('ㅔ', { ctrlKey: true, code: 'KeyP' });
  assert.equal(matchHerdrKey(prefix, keys, false), 'enter');
  assert.equal(matchHerdrKey(prefix, keys, true), 'literal');
  assert.equal(matchHerdrKey({ ...prefix, repeat: true }, keys, true), 'repeat');
  assert.equal(matchHerdrKey(event('ㅆ', { code: 'KeyT', shiftKey: true }), keys, true), 'new-tab');
  assert.equal(matchHerdrKey(event('ㅆ'), keys, true), 'new-tab');
  assert.equal(matchHerdrKey(event('t'), keys, true), 'unsupported');
  assert.equal(matchHerdrKey(event('L', { shiftKey: true, ctrlKey: true }), keys, false), 'tab-next');
  assert.equal(matchHerdrKey(event('v'), keys, false), 'pass');
  assert.equal(matchHerdrKey(event('v'), keys, true), 'split-right');
  assert.equal(matchHerdrKey(event('-'), keys, true), 'split-down');
  for (const [glyph, key] of [[',', 'comma'], ['+', 'plus'], ['&', 'ampersand'], ['`', 'backtick'], ['F24', 'f24']]) {
    const other: HerdrKeys = { ...keys, commands: [{ prefix: true, mods: [], command: 'goto', key }] };
    assert.equal(matchHerdrKey(event(glyph), other, true), 'goto');
  }
  assert.equal(matchHerdrKey(event('ArrowLeft'), keys, true), 'pane-left');
  assert.equal(matchHerdrKey(event('g', { ctrlKey: true }), keys, true), 'goto');
  assert.equal(matchHerdrKey(event('Shift'), keys, true), 'ignore');
  assert.equal(matchHerdrKey(event('Escape'), undefined, true), 'cancel');
  assert.equal(matchHerdrKey(event('d'), keys, true), 'unsupported');
});

test('composition, paste, clipboard shortcuts and AltGraph never become herdr commands', () => {
  for (const input of [event('v', { isComposing: true }), event('v', { keyCode: 229 }), event('Process'),
    event('v', { ctrlKey: true }), event('ㅍ', { metaKey: true, code: 'KeyV' }), event('c', { metaKey: true }),
    event('Insert', { shiftKey: true }), event('v', { getModifierState: () => true })]) {
    assert.equal(matchHerdrKey(input, keys, true), 'pass');
  }
});

test('unavailable, malformed and ambiguous bindings do not capture direct terminal input', () => {
  assert.equal(usableKeys({ ...keys, source: 'unavailable' }), undefined);
  assert.equal(usableKeys({ ...keys, prefix: { mods: ['ctrl', 'ctrl'], key: 'b' } }), undefined);
  assert.equal(usableKeys(keys), keys);
  const conflict = { ...keys, unsupported: [{ prefix: false, key: 'p', mods: ['ctrl'] } as const] };
  assert.equal(matchHerdrKey(event('p', { ctrlKey: true }), conflict, false), 'pass');
  assert.equal(matchHerdrKey(event('p', { ctrlKey: true }), undefined, false), 'pass');
});

test('navigation requires a fresh host and all identifiers, including the workspace', () => {
  const pane: PaneInfo = { host: { id: 'remote', label: 'Remote', platform: 'linux' }, workspace: { id: 'w', label: 'W' },
    tab: { id: 't', label: 'T' }, paneId: 'p', terminalId: 'a', label: '1' };
  const host = { ...pane.host, stale: false, status: 'connected' as const, updatedAt: null };
  const result = { paneId: 'p', terminalId: 'a', tabId: 't', workspaceId: 'w' };
  assert.deepEqual(targetOf(pane), { hostId: 'remote', paneId: 'p', terminalId: 'a', workspaceId: 'w' });
  assert.equal(findExactPane([pane], [host], host.id, result), pane);
  assert.equal(findExactPane([pane], undefined, host.id, result), undefined);
  assert.equal(findExactPane([pane], [{ ...host, stale: true }], host.id, result), undefined);
  for (const id of Object.keys(result)) assert.equal(findExactPane([pane], [host], host.id, { ...result, [id]: 'old' }), undefined);
});

test('independent capabilities, encoded hosts and a single write even when its outcome is unknown', async t => {
  const transport = new WebSocketTransport();
  assert.equal(!!transport.herdrCommand, false);
  assert.equal(!!transport.readHerdrKeys, false);
  const calls: [string, RequestInit | undefined][] = [];
  t.mock.method(globalThis, 'fetch', async (url: string, init?: RequestInit) => {
    calls.push([url, init]);
    if (init?.method === 'POST') throw new TypeError('offline');
    return Response.json(keys);
  });
  transport.updateCapabilities(['herdr-keys']);
  assert.deepEqual(await transport.readHerdrKeys!('local&other=x'), keys);
  assert.equal(calls[0][0], '/api/herdr/keys?hostId=local%26other%3Dx');
  transport.updateCapabilities(['herdr-commands']);
  assert.equal(!!transport.readHerdrKeys, false);
  const request = { ...requests['split-right'], hostId: 'local', paneId: 'p', workspaceId: 'w', terminalId: 'a' };
  await assert.rejects(transport.herdrCommand!(request), error => error instanceof GatewayError && error.code === 'herdr_command_failed');
  assert.equal(calls.length, 2);
  assert.equal(calls[1][0], '/api/herdr/command');
  assert.equal(calls[1][1]?.redirect, 'error');
  assert.deepEqual(JSON.parse(String(calls[1][1]?.body)), request);
});

test('unknown commands leave other shortcuts usable but cannot turn a collision into an action', () => {
  const future = (key: string, prefix: boolean, mods: string[]) => ({ key, prefix, mods, command: 'future' });
  const mixed = usableKeys({ ...keys, commands: [...keys.commands, future('z', true, []),
    future('-', true, []), future('l', false, ['ctrl', 'shift']), { command: 'future-format' }] } as HerdrKeys);
  assert.deepEqual(mixed?.commands, keys.commands);
  assert.equal(matchHerdrKey(event('v'), mixed, true), 'split-right');
  assert.equal(matchHerdrKey(event('z'), mixed, true), 'unsupported');
  assert.equal(matchHerdrKey(event('-'), mixed, true), 'unsupported');
  assert.equal(matchHerdrKey(event('l', { ctrlKey: true, shiftKey: true }), mixed, false), 'pass');
  const malformed = { command: 'new-tab', key: 'b', mods: ['ctrl', 'ctrl'], prefix: false } as const;
  assert.equal(usableKeys({ ...keys, commands: [malformed] }), undefined);
});

test('404 on either herdr endpoint refreshes session capabilities without replaying the request', async t => {
  const calls: string[] = [];
  const transport = new WebSocketTransport(['herdr-commands', 'herdr-keys']);
  transport.onHerdrNotFound = async () => {
    const access = await currentAccess();
    if (access) transport.updateCapabilities(access.capabilities);
  };
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    if (url === '/api/session') return Response.json({ role: 'owner', capabilities: calls.length === 2 ? ['herdr-commands'] : [] });
    return new Response('Not Found', { status: 404 });
  });
  await assert.rejects(transport.readHerdrKeys!('local'), { status: 404 });
  assert.equal(!!transport.readHerdrKeys, false);
  const request = { ...requests['new-tab'], hostId: 'local', paneId: 'p', workspaceId: 'w', terminalId: 'a' };
  await assert.rejects(transport.herdrCommand!(request), { status: 404 });
  assert.equal(!!transport.herdrCommand, false);
  assert.deepEqual(calls, ['/api/herdr/keys?hostId=local', '/api/session', '/api/herdr/command', '/api/session']);
});

test('target errors survive a failed 404 refresh; other errors never cause refresh', async t => {
  const transport = new WebSocketTransport(['herdr-commands']);
  let checks = 0;
  transport.onHerdrNotFound = async () => { checks++; throw new TypeError('offline'); };
  const request = { ...requests['new-tab'], hostId: 'local', paneId: 'p', workspaceId: 'w', terminalId: 'a' };
  let status = 404;
  t.mock.method(globalThis, 'fetch', async () => Response.json({ error: { code: 'command_target_not_found' } }, { status }));
  await assert.rejects(transport.herdrCommand!(request), { code: 'command_target_not_found', status: 404 });
  status = 502;
  await assert.rejects(transport.herdrCommand!(request), { status: 502 });
  assert.equal(checks, 1);
});

test('an unsupported herdr command is told apart from an unknown outcome and is never resent', async t => {
  const transport = new WebSocketTransport(['herdr-commands']);
  const request = { ...requests['new-tab'], hostId: 'local', paneId: 'p', workspaceId: 'w', terminalId: 'a' };
  let calls = 0;
  t.mock.method(globalThis, 'fetch', async () => {
    calls++;
    return Response.json({ error: { code: 'herdr_command_unsupported' } }, { status: 502 });
  });
  await assert.rejects(transport.herdrCommand!(request), (error: unknown) => error instanceof GatewayError &&
    error.code === 'herdr_command_unsupported' && error.status === 502 && /지원하지 않아 아무것도 실행하지 않았/.test(error.message) &&
    !/확인하지 못했/.test(error.message));
  assert.equal(calls, 1);
});

test('another request while busy repeats the status instead of running or queuing the action', async () => {
  const messages: string[] = [];
  let calls = 0;
  let finish!: () => void;
  const first = new Promise<void>(resolve => { finish = resolve; });
  const run = createHerdrRunner(async () => { calls++; await first; }, text => messages.push(text));
  const pane = {} as PaneInfo;
  const pending = run(pane, 'new-tab');
  await run(pane, 'split-right');
  assert.equal(calls, 1);
  assert.match(messages.at(-1)!, /기다려/);
  finish();
  await pending;
  assert.equal(calls, 1);
  await run(pane, 'tab-next');
  assert.equal(calls, 2);
});

function setupControls(t: TestContext) {
  const element = () => ({ hidden: true, disabled: false, textContent: '', append() {}, replaceChildren() {}, addEventListener() {} });
  const nodes = new Map<string, ReturnType<typeof element>>();
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'document');
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'document', previous);
    else Reflect.deleteProperty(globalThis, 'document');
  });
  Object.defineProperty(globalThis, 'document', { configurable: true, value: {
    addEventListener() {}, createElement: element,
    getElementById(id: string) {
      const node = element();
      nodes.set(id, node);
      return node;
    },
  } });
  const pane: PaneInfo = { host: { id: 'local', label: 'Local', platform: 'linux' }, workspace: { id: 'w', label: 'W' },
    tab: { id: 't', label: 'T' }, paneId: 'p', terminalId: 'a', label: '1' };
  const transport = new WebSocketTransport(['herdr-keys', 'herdr-commands']);
  const controls = bindHerdrControls(transport, { pane: () => pane, bindings: () => new Map(), enabled: true,
    save() {}, ready: () => true, prepare() {}, focus() {}, showBar() {}, notice() {}, literal() {}, run() {} });
  transport.onAccessDenied = controls.invalidate;
  return { pane, transport, controls, toggle: nodes.get('herdr-shortcuts')!, settings: nodes.get('herdr-settings')! };
}

test('an empty command 405 renegotiates once and disables the loaded shortcuts without replay', async t => {
  const { pane, transport, controls, toggle, settings } = setupControls(t);
  const calls: string[] = [];
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    calls.push(url);
    if (url === '/api/session') return Response.json({ role: 'owner', capabilities: [] });
    if (url === '/api/herdr/command') return new Response(null, { status: 405 });
    return Response.json(keys);
  });
  transport.onHerdrNotFound = async () => transport.updateCapabilities((await currentAccess())?.capabilities);
  transport.onAccessChanged = () => { void controls.load(true); };
  await controls.load();
  assert.equal(toggle.disabled, false);
  assert.equal(settings.hidden, false);
  await assert.rejects(transport.herdrCommand!({ ...targetOf(pane), ...requests['new-tab'] }), { status: 405 });
  assert.equal(transport.herdrCommand, undefined);
  assert.equal(toggle.disabled, true);
  assert.equal(settings.hidden, true);
  assert.equal(controls.keydown(event('p', { ctrlKey: true }) as KeyboardEvent), false);
  assert.deepEqual(calls, ['/api/herdr/keys?hostId=local', '/api/herdr/command', '/api/session']);
});

test('pi path errors preserve loaded and pending herdr shortcuts, but gateway access failures revoke them', async t => {
  const { pane, transport, controls, toggle } = setupControls(t);
  let status = 403;
  let code = 'path_outside_pi_directory';
  let resolve!: (response: Response) => void;
  t.mock.method(globalThis, 'fetch', async (url: string) => {
    if (url.startsWith('/api/herdr/keys?')) return new Promise(done => { resolve = done; });
    assert.ok(url.startsWith('/api/keybindings?'));
    return Response.json({ error: { code } }, { status });
  });
  const rejectPath = () => assert.rejects(transport.readKeybindings(pane.host.id, 'custom.json'), { code, status });
  const local = controls.load();
  resolve(Response.json(keys));
  await local;
  assert.equal(toggle.disabled, false);
  await rejectPath();
  assert.equal(toggle.disabled, false);

  pane.host.id = 'remote';
  const remote = controls.load();
  code = 'remote_keybindings_unsupported';
  await rejectPath();
  resolve(Response.json(keys));
  await remote;
  assert.equal(toggle.disabled, false);

  code = 'invalid_origin';
  await rejectPath();
  assert.equal(toggle.disabled, true);
  const pending = controls.load();
  status = 401;
  code = 'unauthenticated';
  await rejectPath();
  resolve(Response.json(keys));
  await pending;
  assert.equal(toggle.disabled, true);
});

test('only successful same-host shortcuts survive pane switches; stale loads cannot replace newer keys', async t => {
  const { pane, transport, controls, toggle } = setupControls(t);
  const calls: string[] = [];
  let resolve!: (keys: HerdrKeys) => void;
  transport.readHerdrKeys = async host => {
    calls.push(host);
    if (calls.length === 2) throw new TypeError('offline');
    if (calls.length === 3) return { ...keys, source: 'unavailable' };
    if (host === 'remote') return new Promise(done => { resolve = done; });
    return keys;
  };
  await controls.load();
  pane.paneId = 'p2';
  await controls.load();
  assert.deepEqual(calls, ['local']);
  assert.equal(toggle.disabled, false);
  await controls.load(true);
  assert.equal(toggle.disabled, true);
  await controls.load();
  assert.equal(toggle.disabled, true);
  await controls.load();
  assert.equal(toggle.disabled, false);
  pane.host.id = 'remote';
  const old = controls.load();
  assert.equal(toggle.disabled, true);
  pane.host.id = 'local';
  await controls.load();
  resolve({ ...keys, source: 'unavailable' });
  await old;
  assert.equal(toggle.disabled, false);
  pane.host.id = 'remote';
  const revoked = controls.load();
  controls.invalidate();
  resolve(keys);
  await revoked;
  assert.equal(toggle.disabled, true);
  assert.deepEqual(calls, ['local', 'local', 'local', 'local', 'remote', 'local', 'remote']);
});

test('identity and capability changes notify the controls after negotiation, not on identical session refreshes', () => {
  const transport = new WebSocketTransport(['herdr-keys', 'herdr-commands'], 'owner');
  const changes: boolean[] = [];
  transport.onAccessChanged = () => changes.push(!!transport.readHerdrKeys);
  transport.updateCapabilities(['herdr-commands', 'herdr-keys'], 'owner');
  assert.deepEqual(changes, []);
  transport.updateCapabilities(['herdr-commands', 'herdr-keys'], 'device');
  transport.updateCapabilities(['herdr-commands'], 'device');
  transport.updateCapabilities(['herdr-commands', 'herdr-keys'], 'device');
  assert.deepEqual(changes, [true, false, true]);
});
