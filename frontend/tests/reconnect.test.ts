import assert from 'node:assert/strict';
import test from 'node:test';
import { isTransientEnd, reconnectDelay } from '../src/reconnect.ts';
import { GatewayError } from '../src/web-transport.ts';

test('retry delay grows exponentially, jitters and stays capped indefinitely', () => {
  assert.deepEqual([1, 2, 3, 4, 5, 6, 7, 10000].map(n => reconnectDelay(n, () => 0)),
    [500, 1000, 2000, 4000, 8000, 12000, 12000, 12000]);
  assert.equal(reconnectDelay(1, () => 1), 625);
  assert.equal(reconnectDelay(6, () => 1), 15000);
});

test('retry on network failures, general gateway errors and flow control', () => {
  assert.equal(isTransientEnd({ kind: 'error', error: new TypeError('Network error') }), true);
  assert.equal(isTransientEnd({ kind: 'error', error: new GatewayError('error') }), true);
  assert.equal(isTransientEnd({ kind: 'flow-control', code: 4008 }), true);
});

test('do not retry normal ends, takeovers, exits, missing terminals, busy panes or access errors', () => {
  assert.equal(isTransientEnd({ kind: 'normal' }), false);
  assert.equal(isTransientEnd({ kind: 'takeover' }), false);
  assert.equal(isTransientEnd({ kind: 'pty-exit', exitCode: 1 }), false);
  for (const code of ['attach_busy', 'pane_not_found', 'terminal_not_found', 'unknown_host',
    'machine_unavailable', 'machine_auth_required', 'machine_incompatible', 'unauthenticated']) {
    assert.equal(isTransientEnd({ kind: 'error', error: new GatewayError(code) }), false, code);
  }
  for (const status of [401, 403]) assert.equal(isTransientEnd({ kind: 'error', error: new GatewayError('error', status) }), false);
});
