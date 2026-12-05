import assert from 'node:assert/strict';
import { test } from 'node:test';
import { coast, scrollAxis, scrollSteps } from '../src/terminal-scroll.ts';

test('drag locks only after the threshold and chooses one axis', () => {
  assert.equal(scrollAxis(3, 4), undefined);
  assert.equal(scrollAxis(11, 4), 'x');
  assert.equal(scrollAxis(5, -9), 'y');
});

test('signed wheel steps accumulate residual pixels and cancel on reversal', () => {
  assert.deepEqual(scrollSteps(19, 20), { steps: 0, rest: 19 });
  assert.deepEqual(scrollSteps(47, 20), { steps: 2, rest: 7 });
  assert.deepEqual(scrollSteps(-47, 20), { steps: -2, rest: -7 });
  assert.deepEqual(scrollSteps(-7 + 12, 20), { steps: 0, rest: 5 });
});

test('coasting is symmetric, decelerates, and does not depend on frame interval', () => {
  const { speed, pixels } = coast(1, 20);
  const next = coast(speed, 30);
  const whole = coast(1, 50);
  const reverse = coast(-1, 50);
  assert.ok(0 < next.speed && next.speed < speed && speed < 1);
  assert.ok(Math.abs(pixels + next.pixels - whole.pixels) < 1e-12);
  assert.ok(Math.abs(next.speed - whole.speed) < 1e-12);
  assert.deepEqual(reverse, { pixels: -whole.pixels, speed: -whole.speed });
});
