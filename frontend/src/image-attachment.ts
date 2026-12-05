import type { Stream } from './transport.ts';

type Target = { stream: Stream; remote: boolean; ready: boolean };

export function bindImageAttachment(button: HTMLButtonElement, picker: HTMLInputElement, status: HTMLElement) {
  let target: Target | undefined;
  let pickingFor: Stream | undefined;
  let uploadingFor: Stream | undefined;

  function render() {
    button.hidden = !target?.stream.attachImage;
    button.disabled = !target?.ready || uploadingFor === target.stream;
  }

  async function upload(file: File, stream: Stream) {
    if (target?.stream !== stream) return;
    if (target.remote) {
      status.textContent = '저장 머신의 pane에는 이미지를 첨부할 수 없습니다.';
      return;
    }
    if (!stream.attachImage) return;
    if (!target.ready) {
      status.textContent = '터미널에 연결된 뒤 이미지를 첨부할 수 있습니다.';
      return;
    }
    if (uploadingFor === stream) return;
    uploadingFor = stream;
    status.textContent = '이미지를 올리는 중입니다.';
    render();
    try {
      const { usedFallback } = await stream.attachImage(file);
      if (target?.stream === stream) status.textContent = usedFallback
        ? '작업 폴더를 알 수 없어 게이트웨이 상태 폴더에 저장했습니다. 입력 줄에 경로를 넣었습니다.'
        : '입력 줄에 이미지 경로를 넣었습니다.';
    } catch (error) {
      if (target?.stream === stream) status.textContent = `이미지를 첨부하지 못했습니다. ${error instanceof Error ? error.message : ''}`.trimEnd();
    } finally {
      if (uploadingFor === stream) uploadingFor = undefined;
      render();
    }
  }

  button.addEventListener('click', () => {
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
        status.textContent = '';
      }
      target = stream && { stream, remote, ready };
      render();
    },
    upload,
  };
}
