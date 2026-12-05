import assert from 'node:assert/strict';
import test from 'node:test';
import { agentStatus, displayText, paneColor, paneHeading, tabName, workspaceName } from '../src/pane-display.ts';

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

test('workspaces keep their number; unnamed tabs only show beside other tabs', () => {
  assert.deepEqual(workspaceName({ id: 'w1', label: '~', number: 1 }), { number: '1', label: '~' });
  assert.deepEqual(workspaceName({ id: 'w2', label: '' }), { number: undefined, label: 'w2' });
  assert.equal(tabName({ id: 't1', label: '1', number: 1 }, 1), undefined);
  assert.equal(tabName({ id: 't2', label: '2', number: 2 }, 2), '탭 2');
  assert.equal(tabName({ id: 't3', label: 'logs', number: 3 }, 1), 'logs');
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
