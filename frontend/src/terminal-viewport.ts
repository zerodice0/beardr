export function bindTerminalViewport(workbench: HTMLElement, fit: () => void) {
  const viewport = window.visualViewport;
  let height: number | undefined;
  let frame: number | undefined;

  function scheduleFit() {
    if (frame !== undefined) window.cancelAnimationFrame(frame);
    // Wait for one complete frame without another viewport height change.
    frame = window.requestAnimationFrame(() => {
      frame = window.requestAnimationFrame(() => {
        frame = undefined;
        fit();
      });
    });
  }

  function sync() {
    // The body keeps its CSS viewport height even while the workbench is inset.
    const layoutHeight = document.body.clientHeight;
    // A smaller visual viewport at page zoom is not an on-screen keyboard.
    const visibleHeight = viewport?.scale === 1 ? Math.floor(viewport.height) : layoutHeight;
    const inset = visibleHeight > 0 && visibleHeight < layoutHeight;
    if (viewport && inset) {
      workbench.style.setProperty('--visual-height', `${visibleHeight}px`);
      workbench.style.setProperty('--visual-top', `${Math.max(0, viewport.offsetTop)}px`);
    }
    workbench.classList.toggle('visual-viewport-inset', inset);

    const nextHeight = inset ? visibleHeight : layoutHeight;
    if (height !== undefined && height !== nextHeight) {
      scheduleFit();
    }
    height = nextHeight;
  }

  sync();
  window.addEventListener('resize', sync);
  viewport?.addEventListener('resize', sync);
  viewport?.addEventListener('scroll', sync);
  return () => {
    // ResizeObserver can run before a browser delivers the viewport event.
    sync();
    return frame !== undefined;
  };
}
