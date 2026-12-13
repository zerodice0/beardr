import assert from 'node:assert/strict';
import test from 'node:test';
import { distanceLabel, jumpOutcome, MAX_QUERY, queryProblem, summary } from '../src/output-search.ts';
import type { OutputSearchResult } from '../src/transport.ts';

const result = (patch: Partial<OutputSearchResult> = {}): OutputSearchResult => ({
  source: 'scrollback', matches: [], total: 0, searchedRows: 120, complete: true, maxRows: 1000,
  scroll: { offsetFromBottom: 0, maxOffsetFromBottom: 80, viewportRows: 40 }, ...patch,
});

test('queries are trimmed, bounded and free of control characters', () => {
  assert.equal(queryProblem('  needle '), undefined);
  assert.equal(queryProblem('한글 검색'), undefined);
  assert.match(queryProblem('   ')!, /입력/);
  assert.match(queryProblem('a\u001b[31m')!, /제어 문자/);
  assert.match(queryProblem('a\nb')!, /제어 문자/);
  assert.equal(queryProblem('x'.repeat(MAX_QUERY)), undefined);
  assert.match(queryProblem('x'.repeat(MAX_QUERY + 1))!, /200자/);
});

test('the summary says when older output was not searched', () => {
  assert.equal(summary(result()), '일치하는 줄이 없습니다.');
  assert.match(summary(result({ complete: false, searchedRows: 1000 })), /최근 1000줄.*없습니다.*검색하지 못했습니다/);
  const match = { row: 1, text: 'a', fromBottom: 3, offsetFromBottom: 0 };
  assert.equal(summary(result({ matches: [match], total: 1 })), '1건 찾았습니다.');
  assert.match(summary(result({ matches: [match], total: 250, complete: false })), /250건 중 최근 1건.*오래된 출력/);
});

test('distance is counted from the bottom row', () => {
  assert.equal(distanceLabel({ row: 9, text: '', fromBottom: 0 }), '맨 아래 줄');
  assert.equal(distanceLabel({ row: 4, text: '', fromBottom: 5 }), '맨 아래에서 5줄 위');
});

test('a jump is confirmed only when the same line is visible afterwards', () => {
  const visible = result({ source: 'viewport', matches: [{ row: 19, text: 'needle two' }], total: 1 });
  assert.deepEqual(jumpOutcome(visible, 'needle two'), {
    found: true, row: 19, message: '검색 결과로 이동했습니다. 화면 위에서 20번째 줄입니다.',
  });
  assert.equal(jumpOutcome(visible, 'other').found, false);
  assert.equal(jumpOutcome(undefined, 'needle two').found, false);
});
