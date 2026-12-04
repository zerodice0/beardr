"""Replay the small ANSI subset emitted by herdr v0.9.5 for this fixture."""
import re
import unicodedata


CONTROL = re.compile(r'\x1b(?:\[[0-?]*[ -/]*[@-~]|[\]_^P].*?(?:\x07|\x1b\\)|.)|[\x00-\x1f]', re.S)


def replay(data, size):
    cols, rows = size
    grid = [[' '] * cols for _ in range(rows)]
    styles = [[''] * cols for _ in range(rows)]
    style = ''
    x = y = 0
    saved = (0, 0)
    visible = True
    apcs = 0

    def text(chars):
        nonlocal x
        for char in chars:
            if unicodedata.combining(char):
                continue
            width = 2 if unicodedata.east_asian_width(char) in ('F', 'W') else 1
            if 0 <= x < cols and 0 <= y < rows:
                grid[y][x], styles[y][x] = char, style
                if width == 2 and x + 1 < cols:
                    grid[y][x + 1], styles[y][x + 1] = ' ', style
            x += width

    end = 0
    decoded = data.decode(errors='replace')
    for match in CONTROL.finditer(decoded):
        text(decoded[end:match.start()])
        end = match.end()
        escape = match[0]
        if escape == '\x1b7':
            saved = (x, y)
        elif escape == '\x1b8':
            x, y = saved
        elif escape == '\x1b[?25h':
            visible = True
        elif escape == '\x1b[?25l':
            visible = False
        elif escape == '\x1b[2J':
            grid = [[' '] * cols for _ in range(rows)]
            styles = [[''] * cols for _ in range(rows)]
        elif escape.startswith('\x1b[') and escape[-1] == 'm':
            style = escape[2:-1]
        elif escape.startswith('\x1b[') and escape[-1] == 'H':
            params = (escape[2:-1].split(';') + ['1', '1'])[:2]
            y, x = (int(param or '1') - 1 for param in params)
        elif escape.startswith('\x1b_G'):
            apcs += 1
        elif escape == '\r':
            x = 0
        elif escape == '\n':
            y += 1
    text(decoded[end:])
    lines = [''.join(row).rstrip() for row in grid]
    pane_markers = {}
    for row, line in enumerate(lines):
        for label in ('left', 'target', 'other'):
            col = line.find('GFX-' + label)
            if col >= 0:
                pane_markers[label] = dict(x=col, y=row, border=line[col - 1] if col else None,
                                           border_sgr=styles[row][col - 1] if col else None)
    return dict(lines=lines, cursor=[x, y] if visible else None, kitty_apcs=apcs,
                pane_markers=pane_markers)
