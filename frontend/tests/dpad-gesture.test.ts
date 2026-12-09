import assert from 'node:assert/strict';
import test from 'node:test';
import { createJoystick, joystickDirection, type Direction } from '../src/dpad-gesture.ts';
import { nextDpadMode } from '../src/dpad.ts';
import { directionKey, parseKeybindings, resolveEntry } from '../src/keybar-model.ts';
import type { Latch } from '../src/keys.ts';

test('selecting mouse mode closes the directions, dismissal preserves mouse mode, and the trigger only disables it', () => {
  const open = nextDpadMode('closed', 'trigger');
  assert.equal(open, 'directions');
  assert.equal(nextDpadMode(open, 'dismiss'), 'closed');
  const mouse = nextDpadMode(open, 'select-mouse');
  assert.equal(mouse, 'mouse');
  assert.equal(nextDpadMode(mouse, 'dismiss'), 'mouse');
  const off = nextDpadMode(mouse, 'trigger');
  assert.equal(off, 'closed');
  assert.equal(nextDpadMode(off, 'select-mouse'), 'closed');
  assert.equal(nextDpadMode(off, 'trigger'), 'directions');
});

function clock() {
  let time = 0;
  const pending = new Map<() => void, number>();
  return {
    schedule(callback: () => void, delay: number) {
      pending.set(callback, time + delay);
      return () => { pending.delete(callback); };
    },
    async advance(duration: number) {
      const end = time + duration;
      while (pending.size) {
        const [callback, at] = [...pending.entries()].sort((a, b) => a[1] - b[1])[0];
        if (at > end) break;
        pending.delete(callback);
        time = at;
        await callback();
      }
      time = end;
    },
  };
}

test('the joystick uses a 16px radial dead zone and the dominant axis, preferring horizontal ties', () => {
  assert.equal(joystickDirection(16, 0), undefined);
  assert.equal(joystickDirection(-9, 12), undefined);
  assert.equal(joystickDirection(14, -12), 'right');
  assert.equal(joystickDirection(-12, -12), 'left');
  assert.equal(joystickDirection(4, -24), 'up');
  assert.equal(joystickDirection(8, 24), 'down');
});

test('drag sends immediately, repeats at 400/50ms, resets on turn and stops on center or release', async () => {
  const inputs: Direction[] = [];
  const hints: (Direction | undefined)[] = [];
  const timer = clock();
  const pad = createJoystick(direction => { inputs.push(direction); }, direction => { hints.push(direction); }, timer.schedule);
  pad.move(2, -24);
  assert.deepEqual(inputs, ['up']);
  await timer.advance(399);
  pad.move(3, -28);
  assert.deepEqual(inputs, ['up']);
  await timer.advance(1);
  await timer.advance(50);
  assert.deepEqual(inputs, ['up', 'up', 'up']);

  pad.move(-25, -2);
  assert.equal(inputs.at(-1), 'left');
  await timer.advance(399);
  assert.equal(inputs.length, 4);
  await timer.advance(1);
  assert.equal(inputs.length, 5);
  pad.move(5, 3);
  await timer.advance(450);
  assert.deepEqual(inputs, ['up', 'up', 'up', 'left', 'left']);

  pad.move(0, 21);
  pad.stop();
  await timer.advance(450);
  assert.deepEqual(inputs, ['up', 'up', 'up', 'left', 'left', 'down']);
  assert.deepEqual(hints, ['up', 'left', undefined, 'down', undefined]);
});

test('a pending transport send does not leave stale repeats after a turn', async () => {
  const inputs: Direction[] = [];
  const timer = clock();
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const pad = createJoystick(direction => {
    inputs.push(direction);
    if (direction === 'left') return pending;
  }, () => {}, timer.schedule);
  pad.move(-21, 0);
  const firstRepeat = timer.advance(400);
  pad.move(0, 21);
  assert.deepEqual(inputs, ['left', 'down']);
  release();
  await firstRepeat;
  await timer.advance(400);
  assert.deepEqual(inputs, ['left', 'down', 'down']);
});

test('pad directions resolve as ordinary logical arrows and keep all active latches', () => {
  const bindings = parseKeybindings('{"tui.editor.cursorUp":"ctrl+p","app.message.dequeue":"alt+up"}');
  const fixed = new Set<Latch>(['ctrl', 'alt', 'shift']);
  for (const direction of ['up', 'down', 'left', 'right'] as const) {
    const result = resolveEntry(directionKey(direction), bindings, fixed, 'linux');
    assert.equal(result.kind, 'logical');
    assert.equal(result.value, `ctrl+alt+shift+${direction}`);
    assert.equal(result.repeats, true);
  }
  assert.deepEqual([...fixed], ['ctrl', 'alt', 'shift']);
  const result = resolveEntry(directionKey('up'), bindings, new Set(), 'linux');
  assert.equal(result.kind === 'logical' && result.value, 'up', 'pi still interprets arrows using its own host configuration');
});
