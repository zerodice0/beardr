import assert from 'node:assert/strict';
import test from 'node:test';
import { agentStatus, displayText, paneColor, paneHeading, tabName, terminalRowName, workspaceName } from '../src/pane-display.ts';

test('pane text from herdr is cleaned and clamped before display', () => {
  assert.equal(displayText('a\x1b[31m\tb\n\u202ec\u200dd  '), 'a [31m b c\u200dd');
  assert.equal(displayText(' \ufeff\x07 '), '');
  assert.equal(displayText('abcdef', 4), 'abc…');
  assert.equal(displayText('ab cdef', 4), 'ab…');
  assert.equal(displayText({ toString: () => 'x' }), '');
});

test('only herdr agent states and named colours are accepted', () => {
  assert.equal(agentStatus('blocked'), 'blocked');
  assert.equal(agentStatus('unknown'), undefined);
  assert.equal(agentStatus('toString'), undefined);
  assert.equal(paneColor('orange'), 'orange');
  assert.equal(paneColor('url(x)'), undefined);
});

test('workspaces show only their name and unnamed tabs do not get a title row', () => {
  assert.equal(workspaceName({ id: 'w1', label: '~', number: 1 }), '~');
  assert.equal(workspaceName({ id: 'w2', label: '' }), 'w2');
  assert.equal(tabName({ id: 't1', label: '1', number: 1 }), undefined);
  assert.equal(tabName({ id: 't2', label: 't2' }), undefined);
  assert.equal(tabName({ id: 't3', label: 'logs', number: 3 }), 'logs');
});

test('terminal rows use the title’s shell and prefer the directory from metadata', () => {
  const title = '~/projects/demo - fish';
  const pane = { paneId: 'p1', label: title };
  assert.deepEqual(terminalRowName(pane), { name: 'fish · demo', title });
  assert.deepEqual(terminalRowName({ ...pane, cwdName: 'current folder' }), { name: 'fish · current folder', title });
  assert.equal(terminalRowName({ ...pane, label: '/example/dash - folder/ - zsh' }).name, 'zsh · dash - folder');
  assert.equal(terminalRowName({ ...pane, label: '/ - sh' }).name, 'sh · /');
  assert.equal(terminalRowName({ ...pane, label: '~ - bash' }).name, 'bash · ~');
});

test('terminal rows keep the full cleaned title and leave unrecognized names alone', () => {
  const fullLabel = `~/projects/${'nested/'.repeat(16)}demo - fish`;
  const pane = { paneId: 'p1', label: displayText(fullLabel, 80), fullLabel };
  assert.deepEqual(terminalRowName(pane), { name: 'fish · demo', title: fullLabel });
  assert.deepEqual(terminalRowName({ ...pane, fullLabel: `${fullLabel}\u202e\u0007` }), terminalRowName(pane));
  for (const label of ['Build - paused', '~/demo - build log', '~/demo', 'Custom name']) {
    assert.deepEqual(terminalRowName({ paneId: 'p1', label, cwdName: 'demo' }), { name: label, title: label });
  }
  assert.deepEqual(terminalRowName({ paneId: 'p1', label: '' }), { name: 'p1', title: 'p1' });
  assert.deepEqual(terminalRowName({ paneId: 'p1', label: 'p1', cwdName: 'demo' }), { name: 'demo', title: 'demo' });
  assert.deepEqual(terminalRowName({ paneId: 'p1', label: 'p1', fullLabel: 'p1', cwdName: 'demo' }), { name: 'p1', title: 'p1' });
});

test('the heading leads with state and workspace, then what the pane is doing', () => {
  const pane = { host: { id: 'ssh:m', label: 'mini' }, workspace: { id: 'w1', label: 'beardr', number: 1 },
    tab: { id: 't1', label: '1', number: 1 }, paneId: 'p1', label: '[main] beaver', agent: 'pi' };
  assert.deepEqual(paneHeading({ ...pane, agentStatus: 'working', summary: 'Measuring\x1b[0m render' }, false),
    { state: 'working', place: ['beardr'], alias: '[main] beaver', doing: 'Measuring [0m render' });
  assert.deepEqual(paneHeading({ ...pane, tab: { id: 't2', label: 'logs', number: 2 } }, true),
    { state: 'unknown', place: ['mini', 'beardr', 'logs'], doing: '[main] beaver' });
  assert.equal(paneHeading({ ...pane, agent: undefined }, false).state, undefined);
});
