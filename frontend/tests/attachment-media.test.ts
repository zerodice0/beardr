import assert from 'node:assert/strict';
import { test } from 'node:test';
import { isMediaAttachment, isVideoAttachment } from '../src/attachment-media.ts';

test('video attachments are recognised by MIME type or, when it is missing, by extension', () => {
  for (const [name, type] of [['a.mp4', 'video/mp4'], ['a.mov', 'video/quicktime'], ['a.webm', 'video/webm'],
    ['a.MOV', ''], ['clip.mp4', 'application/octet-stream']]) {
    assert.equal(isVideoAttachment(new File(['x'], name, { type })), true, name);
  }
  for (const [name, type] of [['a.mkv', 'video/x-matroska'], ['a.avi', ''], ['a.mp4', 'text/plain'], ['a.png', 'image/png']]) {
    assert.equal(isVideoAttachment(new File(['x'], name, { type })), false, name);
  }
  assert.equal(isMediaAttachment(new File(['x'], 'a.png', { type: 'image/png' })), true);
  assert.equal(isMediaAttachment(new File(['x'], 'a.txt', { type: 'text/plain' })), false);
});
