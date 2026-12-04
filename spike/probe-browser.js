async (page) => {
  const keyboard = page.keyboard;
  const terminal = async () => page.evaluate(() => window.spike.screen());
  const wait = async (text) => {
    try {
      return await page.waitForFunction(marker => window.spike?.screen().includes(marker), text, {timeout: 7000});
    } catch (error) {
      throw Error(`Missing ${JSON.stringify(text)}: ${await terminal()}\n${error.message}`);
    }
  };
  const dims = () => page.evaluate(() => ({ cols: spike.term.cols, rows: spike.term.rows }));
  const command = async text => {
    await page.evaluate(text => { spike.term.focus(); spike.term.paste(text); }, text);
    await keyboard.press('Enter');
  };
  const shot = path => page.screenshot({path});
  const gpu = await page.evaluate(() => {
    const gl = document.createElement('canvas').getContext('webgl');
    const ext = gl?.getExtension('WEBGL_debug_renderer_info');
    return ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : null;
  });
  await wait('beardr$');
  await command("printf 'BEARDR_SHELL_%s\\n' OK; printf '\\355\\225\\234\\352\\270\\200 \\360\\237\\230\\200\\n'");
  await wait('BEARDR_SHELL_OK');
  await wait('한글 😀');
  await command('stty size');
  const first = await dims();
  await wait(`\n${first.rows} ${first.cols}\n`);
  await page.setViewportSize({width: 870, height: 490});
  await page.waitForFunction(first => spike.term.cols !== first.cols && spike.term.rows !== first.rows, first, {timeout: 3000});
  const last = await dims();
  await command('sleep 0.3; stty size');
  await wait(`\n${last.rows} ${last.cols}\n`);
  await command("printf 'BEARDR_%s\\n' INTERRUPT_WAIT; sleep 30");
  await wait('BEARDR_INTERRUPT_WAIT');
  await keyboard.press('Control+c');
  await command("printf 'BEARDR_%s\\n' \"AFTER_INT_$?\"");
  await wait('BEARDR_AFTER_INT_130');
  await shot('shell-resize-interrupt.png');
  const shell = await terminal();

  const keys = [
    ['shift+enter', 'Shift+Enter'], ['alt+enter', 'Alt+Enter'],
    ['shift+tab', 'Shift+Tab'], ['ctrl+shift+up', 'Control+Shift+ArrowUp'],
  ];
  const captures = [];
  const captureLines = screen => [...screen.matchAll(/^CAPTURE_RX ([0-9a-f ]+)$/gm)].map(match => match[1]);
  async function logical(key) {
    const count = await page.evaluate(() => spike.messages.length);
    await page.locator(`[data-key="${key}"]`).click();
    const result = await page.waitForFunction(({count, key}) => {
      const latest = spike.messages[count];
      return latest?.type === 'error' || (latest?.type === 'logical' && latest.key === key) ? latest : null;
    }, { count, key }, {timeout: 3000}).then(handle => handle.jsonValue());
    if (result.type === 'error') throw Error(result.message);
    return result.elapsed_ms;
  }
  const modes = {};
  for (const mode of ['legacy', 'kitty']) {
    await command(`python3 capture.py ${mode}`);
    await wait(`\nCAPTURE_READY_${mode}\n`);
    modes[mode] = (await terminal()).match(new RegExp(`^CAPTURE_MODE ${mode} (.*)$`, 'm'))?.[1];
    for (const [key, press] of keys) {
      for (const route of ['logical', 'raw']) {
        const before = captureLines(await terminal()).length;
        const start = await page.evaluate(() => spike.outbound.length);
        const rpcMs = route === 'logical' ? await logical(key) : (await keyboard.press(press), null);
        // A route may emit no bytes, so look for either a complete new burst or a timeout.
        await page.waitForFunction(before => (spike.screen().match(/^CAPTURE_RX /gm)?.length ?? 0) > before,
          before, {timeout: 700}).catch(error => {
            if (error.name !== 'TimeoutError') throw error;
          });
        const received = captureLines(await terminal()).slice(before);
        const ghostty = await page.evaluate(start => spike.outbound.slice(start), start);
        captures.push({ mode, key, route, received, ghostty, rpcMs });
        await page.evaluate(() => spike.term.focus());
      }
    }
    await keyboard.press('Control+c');
    await wait(`\nCAPTURE_END_${mode}\n`);
  }
  await shot('key-capture.png');
  const captureScreen = await terminal();
  const modeReply = flag => `1b 5b 3f 3${flag} 75`;
  if (modes.legacy !== modeReply(0) || modes.kitty !== modeReply(1)) {
    throw Error(`Unverified Kitty modes: ${JSON.stringify(modes)}`);
  }

  await command('./pi-offline');
  await wait('beardr-offline • low');
  const piBefore = await terminal();
  const editor = () => page.evaluate(() =>
    spike.screen().match(/^─+\n([\s\S]*?)\n─+$/m)?.[1].split('\n'));
  const editorBefore = await editor();
  if (editorBefore?.length !== 1 || editorBefore[0] !== '') throw Error('expected one empty editor line');
  await shot('pi-before.png');
  // Try Shift+Enter on an empty composer first: even a plain-Enter fallback
  // cannot submit anything. Never send Enter or Alt+Enter to the Pi process.
  await logical('shift+enter');
  await page.waitForFunction(() => spike.screen().match(/^─+\n([\s\S]*?)\n─+$/m)?.[1] === '\n', null, {timeout: 3000});
  const editorAfterShiftEnter = await editor();
  await page.evaluate(() => spike.term.paste('BEARDR_PI_SECOND_LINE'));
  await wait('BEARDR_PI_SECOND_LINE');
  if ((await editor()).join('\n') !== '\nBEARDR_PI_SECOND_LINE') throw Error('paste did not land on the second line');
  await logical('shift+tab');
  await wait('beardr-offline • medium');
  const piAfter = await terminal();
  await shot('pi-after.png');
  await keyboard.press('Control+c');
  await page.waitForFunction(() => !spike.screen().includes('BEARDR_PI_SECOND_LINE'), null, {timeout: 3000});
  await keyboard.press('Control+d');
  await wait('BEARDR_PI_EXIT_0');
  return { gpu, first, last, resize: true, shell, modes, captures, captureScreen, piBefore, piAfter,
    editorBefore, editorAfterShiftEnter, pi: 'input cleared; exit 0' };
}
