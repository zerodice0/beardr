import assert from 'node:assert/strict';
import { test } from 'node:test';
import { beginTouchDrag, canReportTouch, touchClickReport } from '../src/terminal-touch.ts';

const grid = { rect: { left: 12, top: 30, width: 100, height: 60 }, cols: 10, rows: 4 };

test('a touch click pairs one-based SGR press and release at the same cell', () => {
  assert.equal(touchClickReport({ clientX: 32, clientY: 45 }, grid), '\x1b[<0;3;2M\x1b[<0;3;2m');
});

test('touch click coordinates clamp to the visible grid', () => {
  assert.equal(touchClickReport({ clientX: 11, clientY: 0 }, grid), '\x1b[<0;1;1M\x1b[<0;1;1m');
  assert.equal(touchClickReport({ clientX: 130, clientY: 99 }, grid), '\x1b[<0;10;4M\x1b[<0;10;4m');
});

test('a collapsed canvas or an empty grid cannot produce a click', () => {
  const point = { clientX: 40, clientY: 40 };
  assert.equal(touchClickReport(point, { ...grid, rect: { ...grid.rect, width: 0 } }), undefined);
  assert.equal(touchClickReport(point, { ...grid, rows: 0 }), undefined);
});

test('a touch drag presses at the origin, reports each new cell, and releases at the clamped lift cell', () => {
  const sent: [string, boolean | undefined][] = [];
  const drag = beginTouchDrag({ clientX: 0, clientY: 0 }, () => grid, (data, first) => sent.push([data, first]));
  assert.ok(drag);
  drag.move({ clientX: 15, clientY: 33 }); // Still in cell 1,1.
  drag.move({ clientX: 40, clientY: 50 });
  drag.move({ clientX: 41, clientY: 51 }); // Still in cell 3,2.
  drag.move({ clientX: 142, clientY: 65 });
  drag.finish({ clientX: 190, clientY: 120 });
  assert.deepEqual(sent, [
    ['\x1b[<0;1;1M', true], ['\x1b[<32;3;2M', undefined],
    ['\x1b[<32;10;3M', undefined], ['\x1b[<0;10;4m', undefined],
  ]);
});

test('cancel and pinch release the last reported drag cell exactly once', () => {
  const sent: string[] = [];
  const drag = beginTouchDrag({ clientX: 25, clientY: 38 }, () => grid, data => sent.push(data));
  assert.ok(drag);
  drag.move({ clientX: 40, clientY: 50 });
  drag.finish();
  drag.finish({ clientX: 100, clientY: 80 });
  drag.move({ clientX: 100, clientY: 80 });
  assert.deepEqual(sent, ['\x1b[<0;2;1M', '\x1b[<32;3;2M', '\x1b[<0;3;2m']);
});

test('detaching takes the last drag release once without sending through the touch listener', () => {
  const sent: string[] = [];
  const drag = beginTouchDrag({ clientX: 25, clientY: 38 }, () => grid, data => sent.push(data));
  assert.ok(drag);
  drag.move({ clientX: 40, clientY: 50 });
  assert.equal(drag.takeRelease(), '\x1b[<0;3;2m');
  assert.equal(drag.takeRelease(), undefined);
  drag.finish();
  assert.deepEqual(sent, ['\x1b[<0;2;1M', '\x1b[<32;3;2M']);
});

test('touch reports require input permission and a confirmed live viewport outside the demo', () => {
  assert.equal(canReportTouch(true, true, false), true);
  assert.equal(canReportTouch(false, true, false), false);
  assert.equal(canReportTouch(true, false, false), false);
  assert.equal(canReportTouch(true, true, true), false);
  assert.equal(beginTouchDrag({ clientX: 32, clientY: 45 }, () => ({ ...grid, rows: 0 }),
    () => assert.fail('An empty grid cannot produce a press')), undefined);
});
