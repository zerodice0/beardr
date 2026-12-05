import { Ghostty, Terminal } from '@zerodice0/ghostty-web';
import wasmUrl from '@zerodice0/ghostty-web/ghostty-vt.wasm?url';
import reference from '../fixtures/herdr-0.9.5.json' with { type: 'json' };
import { FakeTransport } from '../src/fake-transport.ts';

function equal(actual: unknown, expected: unknown, label: string) {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
  }
}

export async function checkFixture() {
  const demo = new FakeTransport();
  const pane = (await demo.listPanes())[0];
  const stream = demo.attach(pane.host.id, pane.terminalId, reference.cols, reference.rows, {});
  const host = document.createElement('div');
  host.style.cssText = 'position:fixed;inset:0;visibility:hidden;pointer-events:none';
  document.body.append(host);
  const terminal = new Terminal({ ghostty: await Ghostty.load(wasmUrl), cols: reference.cols, rows: reference.rows });
  const drawn = new Set<string>();
  const fillText = CanvasRenderingContext2D.prototype.fillText;
  CanvasRenderingContext2D.prototype.fillText = function (text, x, y, maxWidth) {
    if (host.contains(this.canvas)) drawn.add(text);
    if (maxWidth === undefined) fillText.call(this, text, x, y);
    else fillText.call(this, text, x, y, maxWidth);
  };
  try {
    terminal.open(host);
    for await (const chunk of stream.output) {
      await new Promise<void>(resolve => terminal.write(chunk.data, resolve));
      stream.ack(chunk.offset);
      break; // The first chunk is the recording; the next only adds the demo prompt.
    }
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    const lines = reference.paneText.trimEnd().split('\n');
    const buffer = terminal.buffer.active;
    const actual = Array.from({ length: reference.rows }, (_, y) => buffer.getLine(y)?.translateToString(true));
    // The browser's cell API exposes only the first codepoint for these clusters.
    // Record the current differences separately, including their measured widths.
    const clusterDifferences = { zwj: ['👩'], vs16: ['❤'], nfd: ['ᄒ', 'ᄀ'] };
    const expected = [...lines, ...Array<string>(reference.rows - lines.length).fill('')];
    for (const [i, chars] of Object.values(clusterDifferences).entries()) expected[7 + i] = `|${chars.join('')}|`;
    equal(actual, expected, 'pane read (including known grapheme differences)');
    for (let y = 0; y < 3; y++) {
      for (const [x, chr] of [...lines[y]].entries()) {
        const cell = buffer.getLine(y)?.getCell(x);
        equal([cell?.getChars(), cell?.getWidth()], [chr, 1], `box cells ${x},${y}`);
      }
    }
    const recorded = atob(reference.attachBase64);
    const printable = (vt: string) => vt.replaceAll('\x1b', '␛');
    const vt = printable(new TextDecoder().decode(Uint8Array.from(recorded, char => char.charCodeAt(0))));
    // The attach painter emits absolute columns after wide characters. Read the
    // offsets from herdr, then compare them with the replay's cell widths.
    const samples = {
      hangul: ['한', '글'], emoji: ['😀'], zwj: ['👩‍💻'], vs16: ['❤️'], nfd: ['한'.normalize('NFD'), '글'.normalize('NFD')],
    };
    const comparison: Record<string, unknown> = {};
    for (const [index, [name, graphemes]] of Object.entries(samples).entries()) {
      const row = index + 6;
      const cursor = `␛\\[${row};`;
      const pattern = `${cursor}1H\\|${graphemes.join(`${cursor}(\\d+)H`)}${cursor}(\\d+)H\\|`;
      const columns = new RegExp(pattern).exec(vt)?.slice(1).map(col => Number(col) - 1);
      if (!columns) throw new Error(`herdr attach did not record columns for ${name}`);
      const line = buffer.getLine(row - 1);
      let x = 1;
      const widths: number[] = [];
      const cells = columns.map((end, i) => {
        const cell = line?.getCell(x);
        const width = end - x;
        const exposed = clusterDifferences[name as keyof typeof clusterDifferences]?.[i] ?? graphemes[i];
        equal([cell?.getChars(), cell?.getWidth()], [exposed, width], `${name} at column ${x + 1}`);
        x = end;
        widths.push(width);
        return cell?.getChars();
      });
      equal([line?.getCell(x)?.getChars(), line?.getCell(x)?.getWidth()], ['|', 1], `${name} trailing marker`);
      const painted = graphemes.map((text, i) => drawn.has(text) ? text : drawn.has(cells[i] ?? '') ? cells[i] : undefined);
      equal(painted, graphemes, `${name} canvas text`);
      comparison[name] = { widths, herdr: graphemes, browserCells: cells, painted };
    }
    const color = /␛\[38;2;(\d+);(\d+);(\d+)mTruecolor/.exec(printable(reference.paneAnsi));
    if (!color) throw new Error('herdr pane read did not record the truecolor value');
    const rgb = (Number(color[1]) << 16) | (Number(color[2]) << 8) | Number(color[3]);
    equal(buffer.getLine(4)?.getCell(0)?.getFgColor(), rgb, 'truecolor from pane read');
    return { textRows: lines.length, color: rgb.toString(16), comparison };
  } finally {
    CanvasRenderingContext2D.prototype.fillText = fillText;
    stream.close();
    terminal.dispose();
    host.remove();
  }
}
