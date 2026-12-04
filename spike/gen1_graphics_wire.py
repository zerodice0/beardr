"""Small recording decoder for the herdr v0.9.5 gen-1 spike, not a client library.

Wire reference: herdrdev/herdr v0.9.5 (2ecf19a92fc3a7fff75b6ce3655ef04f4625ec01),
src/protocol/{wire,endpoint}.rs. Only full PaneSurface frames without popups
are used; reuse, deltas and scroll patches are not negotiated.
"""
import hashlib
import json
import struct


# Bincode standard varints and the gen-1 length prefix.
def varint(n):
    if n < 251:
        return bytes([n])
    return b'\xfb' + struct.pack('<H', n) if n <= 65535 else b'\xfc' + struct.pack('<I', n)


def frame(tag, *strings):
    data = varint(tag)
    for value in strings:
        encoded = value.encode()
        data += varint(len(encoded)) + encoded
    return struct.pack('<I', len(data)) + data


def hello(cols, rows, active=False):
    return frame(20, 'endpoint.hello.v1', json.dumps(dict(
        generation=1, cell_width_px=8, cell_height_px=16,
        surface_size=dict(cols=cols, rows=rows), pixel_mouse=False,
        direct_graphics=False, endpoint_keybindings=False, mouse_capture=False,
        surface_active=active, snapshot_codecs=['shell.snapshot.v1'],
        surface_codecs=['shell.surface.v1'], input_codecs=['shell.input.semantic.v1'],
        blob_codecs=['shell.blob.v1'],
    )))


def request(boot, ident, method, **params):
    return frame(15, boot, json.dumps(dict(id=ident, method=method, params=params)))


class Reader:
    def __init__(self, data):
        self.data = data
        self.pos = 0

    def read(self, count):
        end = self.pos + count
        if end > len(self.data):
            raise ValueError('bincode field extends past frame')
        value = self.data[self.pos:end]
        self.pos = end
        return value

    def byte(self):
        return self.read(1)[0]

    def integer(self):
        first = self.byte()
        if first < 251:
            return first
        if first > 253:
            raise ValueError(f'unexpected integer marker {first}')
        return int.from_bytes(self.read(2 << (first - 251)), 'little')

    def bytes(self):
        return self.read(self.integer())

    def text(self):
        return self.bytes().decode()

    def option(self, decode):
        return decode() if self.byte() else None

    def vector(self, decode):
        length = self.integer()
        if length > len(self.data) - self.pos:
            raise ValueError('impossible vector length')
        return [decode() for _ in range(length)]

    def numbers(self, fields):
        return {name: self.integer() for name in fields.split()}

    def rect(self):
        return self.numbers('x y width height')

    def cell(self):
        symbol = self.text()
        self.numbers('fg bg modifier')
        self.byte()
        self.option(self.integer)
        return symbol

    def pane(self):
        pane_id = self.text()
        revision = self.integer()
        rect, inner = self.rect(), self.rect()
        bar = self.option(self.rect)
        scroll = self.option(lambda: self.numbers('offset_from_bottom max_offset_from_bottom viewport_rows'))
        flags = {key: bool(self.byte()) for key in ('focused', 'mouse', 'pixel_mouse', 'alternate')}
        return dict(pane_id=pane_id, content_revision=revision, rect=rect, inner_rect=inner,
                    scrollbar=bar, scroll=scroll, **flags, **self.numbers('pixel_width pixel_height'))

    def split(self):
        self.numbers('direction pos')
        self.rect()
        self.rect()
        self.vector(self.byte)

    def asset_key(self):
        source = self.integer()
        if source == 0:
            target_type = ('pane', 'popup')[self.integer()]
            target = dict(type=target_type, id=self.text(), image_id=self.integer())
        elif source == 1:
            target = dict(type='layer', id=self.text(), layer_id=self.text())
        else:
            raise ValueError(f'unexpected asset source {source}')
        return dict(target=target, **self.numbers('image_width image_height format data_len data_fingerprint'))

    def asset(self):
        key, data = self.asset_key(), self.bytes()
        if key['data_len'] != len(data):
            raise ValueError('asset byte count mismatch')
        return dict(key=key, sha256=hashlib.sha256(data).hexdigest(), png_magic=data.startswith(b'\x89PNG\r\n\x1a\n'))

    def placement(self):
        asset = self.asset_key()
        fields = self.numbers('logical_placement_id x y cols rows source_x source_y source_width source_height x_offset y_offset z scrollback_offset')
        z = fields['z']
        fields['z'] = (z >> 1) ^ -(z & 1)
        return dict(asset=asset, **fields)

    def surface(self):
        boot = self.text()
        revisions = self.numbers('projection_revision surface_revision')
        cells = self.vector(self.cell)
        width, height = self.integer(), self.integer()
        if not width or len(cells) != width * height:
            raise ValueError('inconsistent cell grid')
        cursor = self.option(lambda: dict(**self.numbers('x y'), visible=bool(self.byte()), shape=self.byte()))
        self.vector(self.text)
        direct_bytes = len(self.bytes())
        panes = self.vector(self.pane)
        self.vector(self.split)
        if self.byte():
            raise ValueError('unexpected popup')
        graphics = dict(assets=self.vector(self.asset), placements=self.vector(self.placement),
                        retained_assets=self.vector(self.asset_key))
        outer = {p['pane_id']: p['inner_rect'] for p in panes}
        for item in graphics['placements']:
            target = item['asset']['target']
            if target['type'] == 'pane':
                rect = outer[target['id']]
                item['pane_x'] = item['x'] - rect['x']
                item['pane_y'] = item['y'] - rect['y']
        lines = [''.join(cells[i:i + width]).rstrip() for i in range(0, len(cells), width)]
        return dict(boot_id=boot, **revisions, width=width, height=height, cursor=cursor,
                    direct_bytes=direct_bytes, panes=panes, lines=lines, graphics=graphics)


def decode(payload):
    r = Reader(payload)
    tag = r.integer()
    if tag == 13:
        event = dict(kind='PaneSurface', **r.surface())
    elif tag == 18:
        event = dict(kind='response', boot_id=r.text(), id=r.text(), final=bool(r.byte()), data=r.bytes().decode())
    elif tag == 20:
        kind, data = r.text(), json.loads(r.text())
        event = dict(kind=kind, data=data)
    else:
        return dict(kind='other', tag=tag, size=len(payload))
    if r.pos != len(payload):
        raise ValueError(f'trailing data in tag {tag}: {len(payload) - r.pos} bytes')
    return event
