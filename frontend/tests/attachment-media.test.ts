import assert from 'node:assert/strict';
import { test } from 'node:test';
import { isMediaAttachment, isUnsupportedVideoAttachment, isVideoAttachment } from '../src/attachment-media.ts';
import { bindImageAttachment } from '../src/image-attachment.ts';
import type { Stream } from '../src/transport.ts';
import { GatewayError, MAX_IMAGE_BYTES, uploadAttachment } from '../src/web-transport.ts';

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

test('picker rejects unsupported and oversized files before announcing progress', async context => {
  context.mock.timers.enable({ apis: ['setTimeout'] });
  const notices: string[] = [];
  const button = new EventTarget() as HTMLButtonElement;
  const picker = new EventTarget() as HTMLInputElement;
  picker.click = () => {};
  const status = { set textContent(text: string) { notices.push(text); } } as HTMLElement;
  const stream = { attachImage() { assert.fail('invalid attachment reached the transport'); } } as unknown as Stream;
  const binding = bindImageAttachment(button, picker, status);
  binding.setTarget(stream, true);
  const triggerPicker = (file: File) => {
    const click = new Event('click');
    Object.defineProperty(click, 'detail', { value: 0 });
    button.dispatchEvent(click);
    Object.defineProperty(picker, 'files', { configurable: true, value: [file] });
    picker.dispatchEvent(new Event('change'));
  };
  triggerPicker(new File(['x'], 'clip.mkv', { type: 'application/octet-stream' }));
  const oversized = new File(['x'], 'image.png', { type: 'image/png' });
  Object.defineProperty(oversized, 'size', { value: MAX_IMAGE_BYTES + 1 });
  triggerPicker(oversized);
  assert.deepEqual(notices, ['', 'MP4, MOV, WebM만 영상으로 첨부할 수 있습니다.', '이미지는 32 MiB까지 첨부할 수 있습니다.']);
  assert.equal(button.disabled, false);
});

test('upload preserves Retry-After and explains 408 low-rate aborts', async context => {
  let status = 429;
  let error: { code: string; reason?: string } = { code: 'image_upload_busy' };
  class MockUpload extends EventTarget {
    status = status;
    response = { error };
    upload = new EventTarget();
    open() { /* No network. */ }
    setRequestHeader() { /* No network. */ }
    getResponseHeader(header: string) { return header === 'Retry-After' ? '3' : null; }
    send() { this.dispatchEvent(new Event('load')); this.dispatchEvent(new Event('loadend')); }
  }
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'XMLHttpRequest');
  Object.defineProperty(globalThis, 'XMLHttpRequest', { configurable: true, value: MockUpload });
  context.after(() => {
    if (descriptor) Object.defineProperty(globalThis, 'XMLHttpRequest', descriptor);
    else Reflect.deleteProperty(globalThis, 'XMLHttpRequest');
  });
  const file = new File(['x'], 'clip.mp4', { type: 'video/mp4' });
  await assert.rejects(uploadAttachment(new URLSearchParams(), 'token', file, new AbortController().signal),
    (error: unknown) => error instanceof GatewayError && error.status === 429 && error.retryAfter === 3);
  status = 408;
  const timeoutCode = 'image_upload_timeout';
  for (const [reason, message] of [
    [undefined, '파일을 올리는 데 시간이 너무 오래 걸렸습니다.'],
    ['low_upload_rate', '연결이 너무 느려 영상 업로드를 중단했습니다. 더 빠른 네트워크에서 다시 시도하세요.'],
    ['other', '파일을 올리는 데 시간이 너무 오래 걸렸습니다.'],
  ]) {
    error = { code: timeoutCode, reason };
    await assert.rejects(uploadAttachment(new URLSearchParams(), 'token', file, new AbortController().signal),
      (error: unknown) => error instanceof GatewayError && error.status === 408 &&
        error.code === timeoutCode && error.message === message);
  }
});
