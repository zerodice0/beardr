import { bindKeyGesture } from './key-gesture.ts';
import type { Stream } from './transport.ts';
import { GatewayError, validateAttachment } from './web-transport.ts';

type Target = { stream: Stream; ready: boolean };

export function bindImageAttachment(button: HTMLButtonElement, picker: HTMLInputElement, status: HTMLElement) {
  let target: Target | undefined;
  let pickingFor: Stream | undefined;
  let uploadingFor: Stream | undefined;
  let progressNotice = '';
  let noticeTimer: ReturnType<typeof setTimeout> | undefined;

  function announce(text: string, duration = 0) {
    clearTimeout(noticeTimer);
    status.textContent = text;
    if (duration) noticeTimer = setTimeout(() => {
      status.textContent = uploadingFor && target?.stream === uploadingFor ? progressNotice : '';
    }, duration);
  }

  function render() {
    button.hidden = !target?.stream.attachImage;
    button.disabled = !target?.ready || uploadingFor === target.stream;
  }

  async function upload(file: File, stream: Stream) {
    if (target?.stream !== stream) return;
    if (!stream.attachImage) return;
    let media: 'image' | 'video';
    try {
      media = validateAttachment(file);
    } catch (error) {
      if (!(error instanceof GatewayError)) throw error;
      announce(error.message, 7000);
      return;
    }
    const kind = media === 'video' ? '영상' : '이미지';
    const object = `${kind}${media === 'video' ? '을' : '를'}`;
    if (!target.ready) {
      announce(`터미널에 연결된 뒤 ${object} 첨부할 수 있습니다.`, 5000);
      return;
    }
    if (uploadingFor === stream) {
      announce('파일을 올리는 중이어서 두 번째 파일은 보내지 않았습니다.', 5000);
      return;
    }
    uploadingFor = stream;
    progressNotice = `${object} 올리는 중입니다.`;
    announce(progressNotice);
    render();
    try {
      let last = -1;
      const { usedFallback } = await stream.attachImage(file, (loaded, total) => {
        if (target?.stream !== stream || total <= 0) return;
        const percent = Math.min(100, Math.floor(loaded / total * 20) * 5);
        if (percent <= last) return;
        last = percent;
        progressNotice = percent === 100 ? `${object} 보냈습니다. 호스트 응답을 기다리는 중입니다.`
          : `${object} 올리는 중입니다. (${percent}%)`;
        announce(progressNotice);
      });
      if (target?.stream === stream) announce(usedFallback
        ? '작업 폴더에 저장할 수 없어 게이트웨이 상태 폴더에 저장하고 경로를 넣었습니다.'
        : `입력 줄에 ${kind} 경로를 넣었습니다.`, 5000);
    } catch (error) {
      if (target?.stream === stream) announce(error instanceof GatewayError ? error.message
        : error instanceof Error && error.name === 'AbortError' ? `${kind} 첨부를 취소했습니다.`
        : `${object} 첨부하지 못했습니다. 연결 상태를 확인하세요.`, 7000);
    } finally {
      if (uploadingFor === stream) uploadingFor = undefined;
      render();
    }
  }

  bindKeyGesture(button, () => {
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
    setTarget(stream?: Stream, ready = false) {
      if (target?.stream !== stream) {
        pickingFor = undefined;
        announce('');
      }
      target = stream && { stream, ready };
      render();
    },
    upload,
  };
}
