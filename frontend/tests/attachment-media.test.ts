import assert from 'node:assert/strict';
import { test } from 'node:test';
import { isMediaAttachment, isUnsupportedVideoAttachment, isVideoAttachment } from '../src/attachment-media.ts';
import { GatewayError, uploadAttachment } from '../src/web-transport.ts';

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

test('unsupported video reaches attachment guidance without sending a request', async () => {
  for (const type of ['', 'application/octet-stream', 'application/x-download', 'application/x-matroska', 'video/x-matroska']) {
    const mkv = new File(['x'], 'clip.MKV', { type });
    assert.equal(isMediaAttachment(mkv), true);
    assert.equal(isUnsupportedVideoAttachment(mkv), true);
    await assert.rejects(uploadAttachment(new URLSearchParams(), 'token', mkv, new AbortController().signal),
      (error: unknown) => error instanceof GatewayError && error.code === 'invalid_video_format');
  }
});

test('upload HTTP 429 preserves Retry-After in the gateway error', async context => {
  class BusyUpload extends EventTarget {
    status = 429;
    response = { error: { code: 'image_upload_busy' } };
    upload = new EventTarget();
    open() { /* No network. */ }
    setRequestHeader() { /* No network. */ }
    getResponseHeader(header: string) { return header === 'Retry-After' ? '3' : null; }
    send() { this.dispatchEvent(new Event('load')); this.dispatchEvent(new Event('loadend')); }
  }
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'XMLHttpRequest');
  Object.defineProperty(globalThis, 'XMLHttpRequest', { configurable: true, value: BusyUpload });
  context.after(() => {
    if (descriptor) Object.defineProperty(globalThis, 'XMLHttpRequest', descriptor);
    else Reflect.deleteProperty(globalThis, 'XMLHttpRequest');
  });
  const file = new File(['x'], 'clip.mp4', { type: 'video/mp4' });
  await assert.rejects(uploadAttachment(new URLSearchParams(), 'token', file, new AbortController().signal),
    (error: unknown) => error instanceof GatewayError && error.status === 429 && error.retryAfter === 3);
});
