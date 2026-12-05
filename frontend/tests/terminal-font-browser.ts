import assert from 'node:assert/strict';
import type { Browser, Page } from 'playwright';
import { closeSettings, openSettings } from './sidebar-browser.ts';

const family = 'D2KodingLigature Nerd Font Mono';
// Powerline separators are drawn from cell geometry, not by fillText.
const regular = '한글\uf015';
const bold = '굵게\uf015';

declare global {
  interface Window {
    fontMeasurements: { font: string; faces: string[] }[];
    fontGlyphs: { regular: string[]; bold: string[] };
  }
}

export async function recordTerminalFont(page: Page) {
  await page.addInitScript(({ family, regular, bold }) => {
    window.fontMeasurements = [];
    window.fontGlyphs = { regular: [], bold: [] };
    const measureText = CanvasRenderingContext2D.prototype.measureText;
    CanvasRenderingContext2D.prototype.measureText = function (text) {
      if (text === 'M') window.fontMeasurements.push({ font: this.font,
        faces: Array.from(document.fonts).filter(face => face.family.replace(/["']/g, '') === family)
          .map(face => `${face.weight}:${face.status}`).sort() });
      return measureText.call(this, text);
    };
    const fillText = CanvasRenderingContext2D.prototype.fillText;
    CanvasRenderingContext2D.prototype.fillText = function (text, x, y, maxWidth) {
      if (this.font.includes(family)) {
        const isBold = /^(bold|700) /.test(this.font);
        const glyphs = isBold ? window.fontGlyphs.bold : window.fontGlyphs.regular;
        if ((isBold ? bold : regular).includes(text) && !glyphs.includes(text)) glyphs.push(text);
      }
      if (maxWidth === undefined) fillText.call(this, text, x, y);
      else fillText.call(this, text, x, y, maxWidth);
    };
  }, { family, regular, bold });
}

export async function checkRenderedFont(page: Page) {
  await page.waitForFunction(({ regular, bold }) => Array.from(regular).every(char => window.fontGlyphs.regular.includes(char))
    && Array.from(bold).every(char => window.fontGlyphs.bold.includes(char)), { regular, bold });
  const measurements = await page.evaluate(() => window.fontMeasurements);
  assert.ok(measurements[0].font.includes(family), 'The first cell measurement used the fallback');
  assert.deepEqual(measurements[0].faces, ['400:loaded', '700:loaded']);
}

export async function checkTerminalFontFallback(browser: Browser, origin: string) {
  for (const mode of ['failed', 'late'] as const) {
    const page = await browser.newPage();
    let requested = false;
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    await recordTerminalFont(page);
    await page.route('**/D2KodingLigatureNerdFontMono-Bold.woff2', async route => {
      requested = true;
      if (mode === 'failed') await route.abort();
      else { await held; await route.continue(); }
    });
    try {
      await page.goto(origin, { waitUntil: 'domcontentloaded' });
      await page.locator('#connection-indicator[data-ready="true"]').waitFor({ timeout: 12000 });
      assert.equal(requested, true);
      if (mode === 'late') {
        release();
        await page.evaluate(() => document.fonts.load('700 15px "D2KodingLigature Nerd Font Mono"').then(() => {}));
      }
      const before = await page.evaluate(() => window.fontMeasurements.length);
      await openSettings(page);
      await page.getByRole('button', { name: '터미널 글꼴 키우기' }).click();
      await closeSettings(page);
      await page.waitForFunction(count => window.fontMeasurements.length > count, before);
      const measurements = await page.evaluate(() => window.fontMeasurements);
      assert.ok(measurements.every(({ font }) => !font.includes(family) && font.includes('DejaVu Sans Mono')));
    } finally {
      release();
      await page.close();
    }
  }
  console.log('terminal fonts: fallback remains stable after failed or late bold load and a font-size change');
}
