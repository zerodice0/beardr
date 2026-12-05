import type { Stream } from './transport.ts';
import { GatewayError } from './web-transport.ts';

const remoteNotice = '저장 머신의 pane에는 이미지를 첨부할 수 없습니다.';
const progressNotice = '이미지를 올리는 중입니다.';

type Target = { stream: Stream; remote: boolean; ready: boolean };

export function bindImageAttachment(button: HTMLButtonElement, picker: HTMLInputElement, status: HTMLElement) {
  let target: Target | undefined;
  let pickingFor: Stream | undefined;
  let uploadingFor: Stream | undefined;
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;

  function announce(text: string, duration = 0) {
    clearTimeout(noticeTimer);
    status.textContent = text;
    if (duration) noticeTimer = setTimeout(() => {
      status.textContent = uploadingFor && target?.stream === uploadingFor ? progressNotice : '';
    }, duration);
  }

  function render() {
    const label = target?.remote ? '이미지 첨부 미지원 (저장 머신)' : '이미지 첨부';
    button.setAttribute('aria-label', label);
    button.title = target?.remote ? remoteNotice : label;
    button.toggleAttribute('data-remote', target?.remote === true);
    button.hidden = !target?.remote && !target?.stream.attachImage;
    button.disabled = !target?.remote && (!target?.ready || uploadingFor === target.stream);
  }

  async function upload(file: File, stream: Stream) {
    if (target?.stream !== stream) return;
    if (target.remote) {
      announce(remoteNotice, 5000);
      return;
    }
    if (!stream.attachImage) return;
    if (!target.ready) {
      announce('터미널에 연결된 뒤 이미지를 첨부할 수 있습니다.', 5000);
      return;
    }
    if (uploadingFor === stream) {
      announce('이미지를 올리는 중이어서 두 번째 이미지는 보내지 않았습니다.', 5000);
      return;
    }
    uploadingFor = stream;
    announce(progressNotice);
    render();
    try {
      const { usedFallback } = await stream.attachImage(file);
      if (target?.stream === stream) announce(usedFallback
        ? '작업 폴더에 저장할 수 없어 게이트웨이 상태 폴더에 저장하고 경로를 넣었습니다.'
        : '입력 줄에 이미지 경로를 넣었습니다.', 5000);
    } catch (error) {
      if (target?.stream === stream) announce(error instanceof GatewayError ? error.message
        : error instanceof Error && error.name === 'AbortError' ? '이미지 첨부를 취소했습니다.'
        : '이미지를 첨부하지 못했습니다. 연결 상태를 확인하세요.', 7000);
    } finally {
      if (uploadingFor === stream) uploadingFor = undefined;
      render();
    }
  }

  button.addEventListener('click', () => {
    if (target?.remote) { announce(remoteNotice, 5000); return; }
    if (!target?.ready || !target.stream.attachImage || button.disabled) return;
    pickingFor = target.stream;
    picker.value = '';
    picker.click();
  });
  picker.addEventListener('change', () => {
    const stream = pickingFor;
    const file = picker.files?.[0];
    pickingFor = undefined;
    picker.value = '';
    if (file && stream) void upload(file, stream);
  });

  return {
    setTarget(stream?: Stream, remote = false, ready = false) {
      if (target?.stream !== stream) {
        pickingFor = undefined;
        announce('');
      }
      target = stream && { stream, remote, ready };
      render();
    },
    upload,
  };
}
