import { Ghostty, Terminal } from 'ghostty-web';
import wasmUrl from 'ghostty-web/ghostty-vt.wasm?url';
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
  try {
    terminal.open(host);
    for await (const chunk of stream.output) {
      await new Promise<void>(resolve => terminal.write(chunk.data, resolve));
      demo.ack(chunk.offset);
      break; // The first chunk is the recording; the next only adds the demo prompt.
    }
    const lines = reference.paneText.trimEnd().split('\n');
    const buffer = terminal.buffer.active;
    const actual = Array.from({ length: reference.rows }, (_, y) => buffer.getLine(y)?.translateToString(true));
    equal(actual, [...lines, ...Array<string>(reference.rows - lines.length).fill('')], 'pane read (all rows)');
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
    const hangul = /␛\[6;1H\|한␛\[6;(\d+)H글␛\[6;(\d+)H\|/.exec(vt);
    const emoji = /␛\[7;1H\|😀␛\[7;(\d+)H\|/.exec(vt);
    if (!hangul || !emoji) throw new Error('herdr attach did not record the wide character columns');
    const color = /␛\[38;2;(\d+);(\d+);(\d+)mTruecolor/.exec(printable(reference.paneAnsi));
    if (!color) throw new Error('herdr pane read did not record the truecolor value');
    const rgb = (Number(color[1]) << 16) | (Number(color[2]) << 8) | Number(color[3]);
    equal(buffer.getLine(4)?.getCell(0)?.getFgColor(), rgb, 'truecolor from pane read');
    const second = Number(hangul[1]) - 1;
    const last = Number(hangul[2]) - 1;
    const emojiEnd = Number(emoji[1]) - 1;
    for (const [y, x, chr, width] of [
      [5, 1, '한', second - 1], [5, second, '글', last - second], [5, last, '|', 1],
      [6, 1, '😀', emojiEnd - 1], [6, emojiEnd, '|', 1],
    ] as const) {
      const cell = buffer.getLine(y)?.getCell(x);
      equal([cell?.getChars(), cell?.getWidth()], [chr, width], `wide cells ${x},${y}`);
    }
    return { textRows: lines.length, color: rgb.toString(16), hangul: [second - 1, last - second], emoji: emojiEnd - 1 };
  } finally {
    stream.close();
    terminal.dispose();
    host.remove();
  }
}
