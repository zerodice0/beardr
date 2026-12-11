use std::{ffi::c_void, mem::size_of, ptr::null_mut};

#[allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]
mod ffi { include!(concat!(env!("OUT_DIR"), "/ghostty.rs")); }
use ffi::*;

pub const BACKGROUND: u32 = 0x02101a21;
const FOREGROUND: u32 = 0x02eff5ed;
const CURSOR: u32 = 0x0291ddcb;
// GHOSTTY_MODE_GRAPHEME_CLUSTER is a function-like macro expression that bindgen omits.
// DEC private modes leave the high (ANSI) bit clear.
const GRAPHEME_CLUSTER_MODE: GhosttyMode = 2027;
const ANSI: [u32; 16] = [0x778693,0xe28082,0x9bbe8c,0xcba96f,0x82aad5,0xb79aca,0x81bdb8,0xc7d0ca,
    0x9aa9ad,0xf7a1a1,0xb9dba2,0xe8cb8a,0xa2c7f1,0xd3b5e7,0x91ddcb,0xeff5ed];

#[derive(Clone, Default)]
pub struct CellData {
    pub symbol: String, pub fg: u32, pub bg: u32, pub modifier: u16,
    pub skip: bool, pub span: u8, pub hyperlink: Option<String>,
}
#[derive(PartialEq, Eq)]
pub struct Cursor { pub x: u16, pub y: u16, pub shape: u8 }
pub struct Frame {
    pub width: u16, pub height: u16, pub cells: Vec<CellData>, pub cursor: Option<Cursor>,
    pub background: u32, pub cursor_color: u32, pub revision: u64,
    // text_grid() can take and clean a snapshot without a draw. Retain the
    // last change per row instead of exposing only the latest dirty list.
    pub row_revisions: Vec<u64>,
    caret: Option<(u16, u16)>,
}
impl Frame {
    pub fn viewport_caret(&self) -> Option<(u16, u16)> {
        self.caret.filter(|&(x, y)| x < self.width && y < self.height)
    }

    pub fn cursor_positions(&self, w: i32, h: i32) -> [i32; 6] {
        let mut positions = [-1; 6];
        if let Some(c) = &self.cursor {
            positions[..4].copy_from_slice(&[i32::from(c.x) * w, i32::from(c.y) * h, w, h]);
        }
        if let Some((x, y)) = self.viewport_caret() {
            positions[4] = i32::from(x) * w;
            positions[5] = i32::from(y) * h;
        }
        positions
    }
}

// All handles and their borrowed iterator data stay on the GLSurfaceView thread.
pub struct Terminal {
    vt: GhosttyTerminal, state: GhosttyRenderState, rows: GhosttyRenderStateRowIterator,
    cells: GhosttyRenderStateRowCells, pub frame: Frame, scratch: Vec<u32>,
    invalidate_rows: bool,
}
fn val<T>(p: &mut T) -> *mut c_void { (p as *mut T).cast() }
fn check(result: GhosttyResult) -> Result<(), String> {
    if result == GHOSTTY_SUCCESS { Ok(()) } else { Err(format!("libghostty-vt result {result}")) }
}
fn unpack(n: u32) -> GhosttyColorRgb { GhosttyColorRgb { r: (n >> 16) as u8, g: (n >> 8) as u8, b: n as u8 } }
fn pack(c: GhosttyColorRgb) -> u32 { 0x02000000 | u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b) }

impl Terminal {
    pub fn new(revision: u64) -> Result<Self, String> {
        let mut this = Self { vt: null_mut(), state: null_mut(), rows: null_mut(), cells: null_mut(),
            frame: Frame { width: 0, height: 0, cells: Vec::new(), cursor: None, background: BACKGROUND,
                cursor_color: CURSOR, revision, row_revisions: Vec::new(), caret: None },
            scratch: Vec::new(), invalidate_rows: true };
        unsafe {
            check(ghostty_terminal_new(null_mut(), &mut this.vt, 80, 24))?;
            // Shape emoji from a complete grid cell, including after a VT reset.
            let mut mode = GhosttyTerminalModeConfig { mode: GRAPHEME_CLUSTER_MODE, value: true };
            check(ghostty_terminal_set(this.vt, GHOSTTY_TERMINAL_OPT_MODE_DEFAULT, val(&mut mode)))?;
            check(ghostty_render_state_new(null_mut(), &mut this.state))?;
            check(ghostty_render_state_row_iterator_new(null_mut(), &mut this.rows))?;
            check(ghostty_render_state_row_cells_new(null_mut(), &mut this.cells))?;
            for (option, c) in [(GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, FOREGROUND),
                (GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, BACKGROUND), (GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, CURSOR)] {
                check(ghostty_terminal_set(this.vt, option, val(&mut unpack(c))))?;
            }
            let mut palette = std::array::from_fn::<_, 256, _>(|i| {
                if i < 16 { return unpack(ANSI[i]); }
                if i >= 232 { let n = 8 + 10 * (i as u8 - 232); return GhosttyColorRgb { r: n, g: n, b: n }; }
                let n = i - 16;
                let level = |v: usize| if v == 0 { 0 } else { 55 + 40 * v as u8 };
                GhosttyColorRgb { r: level(n / 36), g: level(n / 6 % 6), b: level(n % 6) }
            });
            check(ghostty_terminal_set(this.vt, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, val(&mut palette)))?;
            check(ghostty_terminal_set(this.vt, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, val(&mut 0u64)))?;
        }
        Ok(this)
    }
    pub fn resize(&mut self, cols: u16, rows: u16, cw: u32, ch: u32) -> Result<(), String> {
        unsafe { check(ghostty_terminal_resize(self.vt, cols, rows, cw, ch))?; }
        self.invalidate_rows = true;
        Ok(())
    }
    pub fn consume(&mut self, bytes: &[u8]) {
        unsafe { ghostty_terminal_vt_write(self.vt, bytes.as_ptr(), bytes.len()); }
    }
    pub fn alternate_screen(&self) -> Result<bool, String> {
        let mut screen: GhosttyTerminalScreen = GHOSTTY_TERMINAL_SCREEN_PRIMARY;
        unsafe { check(ghostty_terminal_get(self.vt, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, val(&mut screen)))?; }
        Ok(screen != GHOSTTY_TERMINAL_SCREEN_PRIMARY)
    }
    pub fn scroll(&mut self, delta: i32) {
        self.invalidate_rows |= delta != 0;
        unsafe { ghostty_terminal_scroll_viewport(self.vt, GhosttyTerminalScrollViewport {
            tag: GHOSTTY_SCROLL_VIEWPORT_DELTA,
            value: GhosttyTerminalScrollViewportValue { _padding: [delta as i64 as u64, 0] },
        }); }
    }
    fn grid_ref(&self, tag: GhosttyPointTag, x: u16, y: u32) -> Result<GhosttyGridRef, String> {
        let mut grid = GhosttyGridRef { size: size_of::<GhosttyGridRef>(), ..Default::default() };
        let point = GhosttyPoint { tag, value: GhosttyPointValue { coordinate: GhosttyPointCoordinate { x, y } } };
        unsafe { check(ghostty_terminal_grid_ref(self.vt, point, &mut grid))?; }
        Ok(grid)
    }
    fn wrapped(&self, grid: &GhosttyGridRef) -> Result<bool, String> {
        let mut row = 0;
        let mut wrapped = false;
        unsafe {
            check(ghostty_grid_ref_row(grid, &mut row))?;
            check(ghostty_row_get(row, GHOSTTY_ROW_DATA_WRAP_CONTINUATION, val(&mut wrapped)))?;
        }
        Ok(wrapped)
    }
    fn osc_label(&self, at: GhosttyPointCoordinate, cols: u16, screen_end: u32,
        visible: std::ops::RangeInclusive<u32>, uri: &[u8]) -> Result<(u16, u32, String), String> {
        let grid = |x, y| self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, x, y);
        let mut probe = vec![0; uri.len()];
        let mut same_link = |cell: &GhosttyGridRef| -> Result<bool, String> {
            let mut len = 0;
            let result = unsafe { ghostty_grid_ref_hyperlink_uri(cell, probe.as_mut_ptr(), probe.len(), &mut len) };
            if result == GHOSTTY_OUT_OF_SPACE { return Ok(false); }
            check(result)?;
            Ok(len == uri.len() && probe == uri)
        };
        // Limit both grid work and repeated URI copies. A partial label must never bypass confirmation.
        let limit = (8 * 1024 * 1024 / uri.len()).min(4096);
        let (mut x, mut y) = (at.x, at.y);
        for n in 0..limit {
            let previous = if x > 0 { (x - 1, y) } else {
                if y == 0 {
                    if self.wrapped(&grid(x, y)?)? { return Err("OSC label starts before retained scrollback".into()); }
                    break;
                }
                (cols - 1, y - 1)
            };
            if !same_link(&grid(previous.0, previous.1)?)? { break; }
            if !visible.contains(&previous.1) { return Err("OSC label extends above viewport".into()); }
            if n + 1 == limit { return Err("OSC label exceeds scan limit".into()); }
            (x, y) = previous;
        }
        let start = (x, y);
        let mut label = String::new();
        let mut scratch = vec![0u32; 8];
        for _ in 0..limit {
            let cell = grid(x, y)?;
            let mut raw = 0;
            let mut wide = GHOSTTY_CELL_WIDE_NARROW;
            let mut len = 0;
            unsafe {
                check(ghostty_grid_ref_cell(&cell, &mut raw))?;
                check(ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, val(&mut wide)))?;
                if wide != GHOSTTY_CELL_WIDE_SPACER_HEAD && wide != GHOSTTY_CELL_WIDE_SPACER_TAIL {
                    let mut style = GhosttyStyle { size: size_of::<GhosttyStyle>(), ..Default::default() };
                    check(ghostty_grid_ref_style(&cell, &mut style))?;
                    if style.invisible { return Err("OSC label contains hidden text".into()); }
                    let result = ghostty_grid_ref_graphemes(&cell, scratch.as_mut_ptr(), scratch.len(), &mut len);
                    if result == GHOSTTY_OUT_OF_SPACE && len <= 4096 {
                        scratch.resize(len, 0);
                        check(ghostty_grid_ref_graphemes(&cell, scratch.as_mut_ptr(), scratch.len(), &mut len))?;
                    } else { check(result)?; }
                    if len == 0 { label.push(' '); }
                    else { label.extend(scratch[..len].iter().copied().filter_map(char::from_u32)); }
                }
            }
            if label.len() > 65_536 { return Err("OSC label exceeds byte limit".into()); }
            // A TUI redraw can erase wrap metadata while preserving adjacent OSC cells.
            let next = if x + 1 < cols { (x + 1, y) } else {
                if y == screen_end { return Ok((start.0, start.1, label)); }
                (0, y + 1)
            };
            if !same_link(&grid(next.0, next.1)?)? { return Ok((start.0, start.1, label)); }
            if !visible.contains(&next.1) { return Err("OSC label extends below viewport".into()); }
            (x, y) = next;
        }
        Err("OSC label exceeds scan limit".into())
    }
    pub fn link_grid(&self, x: u16, y: u32) -> Result<Vec<u8>, String> {
        if x >= self.frame.width || y >= u32::from(self.frame.height) { return Err("link hit outside viewport".into()); }
        let hit = self.grid_ref(GHOSTTY_POINT_TAG_VIEWPORT, x, y)?;
        let mut at = GhosttyPointCoordinate::default();
        let mut total = 0usize;
        let mut cols = 0u16;
        unsafe {
            check(ghostty_terminal_point_from_grid_ref(self.vt, &hit, GHOSTTY_POINT_TAG_SCREEN, &mut at))?;
            check(ghostty_terminal_get(self.vt, GHOSTTY_TERMINAL_DATA_TOTAL_ROWS, val(&mut total)))?;
            check(ghostty_terminal_get(self.vt, GHOSTTY_TERMINAL_DATA_COLS, val(&mut cols)))?;
        }
        let mut has_link = false;
        let mut cell = 0;
        unsafe {
            check(ghostty_grid_ref_cell(&hit, &mut cell))?;
            check(ghostty_cell_get(cell, GHOSTTY_CELL_DATA_HAS_HYPERLINK, val(&mut has_link)))?;
        }
        let screen_end = (total as u32).saturating_sub(1);
        if has_link {
            let mut len = 0usize;
            let mut data = vec![1];
            let result = unsafe { ghostty_grid_ref_hyperlink_uri(&hit, null_mut(), 0, &mut len) };
            if result != GHOSTTY_OUT_OF_SPACE || len == 0 || len > 65_536 { return Ok(data); }
            let mut uri = vec![0; len];
            unsafe { check(ghostty_grid_ref_hyperlink_uri(&hit, uri.as_mut_ptr(), len, &mut len))?; }
            let visible_top = at.y.saturating_sub(y);
            let visible_bottom = visible_top + u32::from(self.frame.height) - 1;
            let (start_x, start_y, label) = self.osc_label(at, cols, screen_end, visible_top..=visible_bottom, &uri)
                .unwrap_or_else(|_| (at.x, at.y, String::new()));
            // Little-endian: start cell, length-prefixed destination, then the label's UTF-8 bytes.
            data.extend(start_y.to_le_bytes());
            data.extend(start_x.to_le_bytes());
            data.extend((uri.len() as u32).to_le_bytes());
            data.extend(uri);
            data.extend(label.as_bytes());
            return Ok(data);
        }
        const JOIN_CONTEXT: u32 = 23;
        const MAX_WRAPPED_ROWS: u32 = 512;
        let row_ref = |row| self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, 0, row);
        let mut first = at.y;
        let mut last = at.y;
        while first > 0 && self.wrapped(&row_ref(first)?)? {
            if at.y - first >= MAX_WRAPPED_ROWS { return Err("wrapped link exceeds row limit".into()); }
            first -= 1;
        }
        while last < screen_end && self.wrapped(&row_ref(last + 1)?)? {
            if last - first >= MAX_WRAPPED_ROWS - 1 { return Err("wrapped link exceeds row limit".into()); }
            last += 1;
        }
        if first == last {
            first = first.saturating_sub(JOIN_CONTEXT);
            last = (last + JOIN_CONTEXT).min(screen_end);
        }
        let rows = (last - first + 1) as u16;
        // Little-endian: row window and hit row, then per-row wrap flags and cells.
        // Each cell carries two colors, flags and a length-prefixed UTF-8 grapheme.
        let mut data = Vec::with_capacity(11 + usize::from(rows) * (1 + usize::from(cols) * 12));
        data.push(0);
        data.extend(first.to_le_bytes());
        data.extend(cols.to_le_bytes());
        data.extend(rows.to_le_bytes());
        data.extend(((at.y - first) as u16).to_le_bytes());
        let mut scratch = vec![0u32; 8];
        let mut text = String::new();
        for y in first..=last {
            let mut grid = row_ref(y)?;
            data.push(u8::from(self.wrapped(&grid)?));
            for x in 0..cols {
                grid.x = x;
                let mut raw = 0;
                let mut wide = GHOSTTY_CELL_WIDE_NARROW;
                let mut explicit = false;
                let mut len = 0;
                let mut style = GhosttyStyle { size: size_of::<GhosttyStyle>(), ..Default::default() };
                unsafe {
                    check(ghostty_grid_ref_cell(&grid, &mut raw))?;
                    check(ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, val(&mut wide)))?;
                    check(ghostty_cell_get(raw, GHOSTTY_CELL_DATA_HAS_HYPERLINK, val(&mut explicit)))?;
                    check(ghostty_grid_ref_style(&grid, &mut style))?;
                    let res = ghostty_grid_ref_graphemes(&grid, scratch.as_mut_ptr(), scratch.len(), &mut len);
                    if res == GHOSTTY_OUT_OF_SPACE && len <= 4096 {
                        scratch.resize(len, 0);
                        check(ghostty_grid_ref_graphemes(&grid, scratch.as_mut_ptr(), scratch.len(), &mut len))?;
                    } else { check(res)?; }
                }
                let color = |c: GhosttyStyleColor| unsafe { match c.tag {
                    GHOSTTY_STYLE_COLOR_PALETTE => 0x01000000 | u32::from(c.value.palette),
                    GHOSTTY_STYLE_COLOR_RGB => pack(c.value.rgb),
                    _ => 0,
                } };
                data.extend(color(style.fg_color).to_le_bytes());
                data.extend(color(style.bg_color).to_le_bytes());
                data.push(u8::from(wide == GHOSTTY_CELL_WIDE_WIDE) | u8::from(explicit) << 1 |
                    u8::from(style.bold) << 2 | u8::from(style.italic) << 3 | u8::from(style.underline != 0) << 4);
                text.clear();
                text.extend(scratch[..len].iter().copied().filter_map(char::from_u32));
                if data.len() + text.len() > 4 * 1024 * 1024 { return Err("link grid too large".into()); }
                data.extend((text.len() as u16).to_le_bytes());
                data.extend(text.as_bytes());
            }
        }
        Ok(data)
    }
    pub fn text_grid(&mut self) -> Result<Vec<u8>, String> {
        self.snapshot()?;
        let Frame { width, height, cells, .. } = &self.frame;
        let mut data = Vec::with_capacity(8 + usize::from(*height) + cells.len() * 4);
        data.extend(width.to_le_bytes());
        data.extend(height.to_le_bytes());
        // Keep the viewport caret even when the TUI hides the drawn cursor.
        let (x, y) = self.frame.viewport_caret().unwrap_or((u16::MAX, u16::MAX));
        data.extend(x.to_le_bytes());
        data.extend(y.to_le_bytes());
        for y in 0..usize::from(*height) {
            let grid = self.grid_ref(GHOSTTY_POINT_TAG_VIEWPORT, 0, y as u32)?;
            data.push(u8::from(self.wrapped(&grid)?));
            for cell in &cells[y * usize::from(*width)..][..usize::from(*width)] {
                let text = cell.symbol.as_bytes();
                let len = u16::try_from(text.len()).map_err(|_| "text grid cell too large")?;
                if data.len() + text.len() > 4 * 1024 * 1024 { return Err("text grid too large".into()); }
                data.push(cell.span);
                data.extend(len.to_le_bytes());
                data.extend(text);
            }
        }
        Ok(data)
    }
    pub fn snapshot(&mut self) -> Result<(), String> {
        unsafe {
            check(ghostty_render_state_update(self.state, self.vt))?;
            let (mut width, mut height) = (0u16, 0u16);
            check(ghostty_render_state_get(self.state, GHOSTTY_RENDER_STATE_DATA_COLS, val(&mut width)))?;
            check(ghostty_render_state_get(self.state, GHOSTTY_RENDER_STATE_DATA_ROWS, val(&mut height)))?;
            let mut colors = GhosttyRenderStateColors { size: size_of::<GhosttyRenderStateColors>(), ..Default::default() };
            check(ghostty_render_state_get(self.state, GHOSTTY_RENDER_STATE_DATA_COLORS, val(&mut colors)))?;
            let mut cursor = GhosttyRenderStateCursor { size: size_of::<GhosttyRenderStateCursor>(), ..Default::default() };
            check(ghostty_render_state_get(self.state, GHOSTTY_RENDER_STATE_DATA_CURSOR, val(&mut cursor)))?;
            let current = (cursor.visible && cursor.viewport_has_value).then(|| Cursor {
                x: cursor.viewport_x.saturating_sub(u16::from(cursor.wide_tail)), y: cursor.viewport_y,
                shape: match cursor.visual_style {
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_BAR => 5,
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_UNDERLINE => 3,
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_BLOCK_HOLLOW => 7,
                    _ => 1,
                },
            });
            let reshape = (width, height) != (self.frame.width, self.frame.height);
            let background = pack(colors.background);
            let cursor_color = if colors.cursor_has_value { pack(colors.cursor) } else { CURSOR };
            let refresh_all = reshape || self.invalidate_rows || self.frame.background != background;
            let mut changed = refresh_all || self.frame.cursor != current || self.frame.cursor_color != cursor_color;
            let revision = self.frame.revision.wrapping_add(1);
            // Publish current metadata before any row processing. If a later
            // read fails, force a full refresh instead of comparing against an
            // already updated header on the next snapshot.
            self.invalidate_rows = true;
            self.frame.width = width;
            self.frame.height = height;
            self.frame.caret = cursor.viewport_has_value.then(|| (cursor.viewport_x, cursor.viewport_y));
            self.frame.cursor = current;
            self.frame.background = background;
            self.frame.cursor_color = cursor_color;
            if reshape {
                self.frame.cells.resize_with(usize::from(width) * usize::from(height), CellData::default);
                self.frame.row_revisions.resize(usize::from(height), revision);
            }
            check(ghostty_render_state_get(self.state, GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR, val(&mut self.rows)))?;
            let mut y = 0u16;
            loop {
                // Ghostty also visits every row on global changes (e.g.
                // viewport movement or a palette change).
                if refresh_all {
                    if !ghostty_render_state_row_iterator_next(self.rows) { break; }
                } else if !ghostty_render_state_row_iterator_next_dirty(self.rows, &mut y) { break; }
                changed = true;
                self.frame.row_revisions[usize::from(y)] = revision;
                check(ghostty_render_state_row_get(self.rows, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS, val(&mut self.cells)))?;
                let row = &mut self.frame.cells[usize::from(y) * usize::from(width)..][..usize::from(width)];
                for cell in row {
                    if !ghostty_render_state_row_cells_next(self.cells) { return Err("short render row".into()); }
                    let mut raw = 0u64;
                    check(ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW, val(&mut raw)))?;
                    let mut wide = GHOSTTY_CELL_WIDE_NARROW;
                    check(ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, val(&mut wide)))?;
                    cell.skip = matches!(wide, GHOSTTY_CELL_WIDE_SPACER_TAIL | GHOSTTY_CELL_WIDE_SPACER_HEAD);
                    cell.span = if wide == GHOSTTY_CELL_WIDE_WIDE { 2 } else { 1 };
                    let mut len = 0u32;
                    check(ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_LEN, val(&mut len)))?;
                    cell.symbol.clear();
                    if len != 0 {
                        self.scratch.resize(len as usize, 0);
                        check(ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF,
                            self.scratch.as_mut_ptr().cast()))?;
                        cell.symbol.extend(self.scratch.iter().copied().filter_map(char::from_u32));
                    }
                    let mut fg = colors.foreground;
                    if ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR, val(&mut fg)) != GHOSTTY_SUCCESS { fg = colors.foreground; }
                    cell.fg = pack(fg);
                    let mut bg = colors.background;
                    if ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR, val(&mut bg)) != GHOSTTY_SUCCESS { bg = colors.background; }
                    cell.bg = if pack(bg) == background { 0 } else { pack(bg) };
                    let mut style = GhosttyStyle { size: size_of::<GhosttyStyle>(), ..Default::default() };
                    check(ghostty_render_state_row_cells_get(self.cells, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE, val(&mut style)))?;
                    cell.modifier = u16::from(style.bold) | u16::from(style.faint) << 1 | u16::from(style.italic) << 2
                        | u16::from(style.inverse) << 6 | u16::from(style.invisible) << 7 | u16::from(style.strikethrough) << 8
                        | ((style.underline as u16) & 15) << 12;
                }
                if refresh_all { y += 1; }
            }
            // The GLES consumer retains a full, coherent frame independent of these iterators.
            check(ghostty_render_state_clean(self.state))?;
            self.invalidate_rows = false;
            if changed { self.frame.revision = revision; }
        }
        Ok(())
    }
}
impl Drop for Terminal {
    fn drop(&mut self) { unsafe {
        ghostty_render_state_row_cells_free(self.cells);
        ghostty_render_state_row_iterator_free(self.rows);
        ghostty_render_state_free(self.state);
        if !self.vt.is_null() { ghostty_terminal_free(self.vt); }
    } }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://docs.test/";

    fn terminal(cols: u16, rows: u16) -> Terminal {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(cols, rows, 10, 20).unwrap();
        terminal
    }

    fn write_link(terminal: &mut Terminal, text: &str) {
        terminal.consume(format!("\x1b]8;;{URL}\x07{text}\x1b]8;;\x07").as_bytes());
    }

    fn payload_label(terminal: &Terminal, x: u16, y: u32) -> String {
        let data = terminal.link_grid(x, y).unwrap();
        assert_eq!(data[0], 1);
        let len = u32::from_le_bytes(data[7..11].try_into().unwrap()) as usize;
        assert_eq!(&data[11..11 + len], URL.as_bytes());
        String::from_utf8(data[11 + len..].to_vec()).unwrap()
    }

    #[test]
    fn emoji_sequences_keep_one_wide_cell_and_do_not_shift_following_text() {
        let fixture = [
            ("👨‍👩‍👧‍👦", 2), ("👩‍❤️‍👩", 2), ("👩‍💻", 2),
            ("🇰🇷", 2), ("🇬🇧", 2),
            ("\u{1f3f4}\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}", 2),
            ("👍🏽", 2), ("✈️", 2), ("❤️", 2),
            ("한", 2), ("\u{e0a0}", 1), ("┼", 1),
        ];
        let mut terminal = terminal(16, fixture.len() as u16 + 1);
        let mut opt_out = GhosttyTerminalModeConfig { mode: GRAPHEME_CLUSTER_MODE, value: true };
        // RIS must restore the configured default even after a host opts out.
        for reset in [false, true] {
            if reset {
                terminal.consume(b"\x1b[?2027l");
                unsafe {
                    check(ghostty_terminal_get(terminal.vt, GHOSTTY_TERMINAL_DATA_MODE, val(&mut opt_out))).unwrap();
                }
                assert!(!opt_out.value);
                terminal.consume(b"\x1bc");
            }
            for (text, _) in fixture {
                terminal.consume(format!("L{text}R\r\n").as_bytes());
            }
            terminal.snapshot().unwrap();
            for (y, (text, width)) in fixture.into_iter().enumerate() {
                let row = &terminal.frame.cells[y * 16..][..16];
                assert_eq!(row[0].symbol, "L");
                assert_eq!(row[1].symbol, text, "row {y}");
                assert_eq!(usize::from(row[1].span), width, "row {y}");
                assert!(!row[1].skip);
                assert!(row[2..1 + width].iter().all(|cell| cell.skip));
                assert_eq!(row[1 + width].symbol, "R", "row {y}");
            }
        }
    }

    #[test]
    fn soft_reset_and_alternate_screen_preserve_grapheme_cluster_mode() {
        for enabled in [true, false] {
            let mut terminal = terminal(16, 4);
            if !enabled {
                terminal.consume(b"\x1b[?2027l");
            }
            for sequence in [b"".as_slice(), b"\x1b[!p", b"\x1b[?1049h", b"\x1b[?1049l"] {
                terminal.consume(sequence);
                let mut mode = GhosttyTerminalModeConfig { mode: GRAPHEME_CLUSTER_MODE, value: !enabled };
                unsafe {
                    check(ghostty_terminal_get(terminal.vt, GHOSTTY_TERMINAL_DATA_MODE, val(&mut mode))).unwrap();
                }
                assert_eq!(mode.value, enabled, "after {sequence:?}");
            }
        }
    }

    #[test]
    fn active_screen_tracks_alternate_screen_entry_and_exit_without_a_snapshot() {
        let mut terminal = terminal(16, 4);
        assert!(!terminal.alternate_screen().unwrap());
        terminal.consume(b"\x1b[?1049h");
        assert!(terminal.alternate_screen().unwrap());
        terminal.consume(b"\x1b[?1049l");
        assert!(!terminal.alternate_screen().unwrap());
    }

    #[test]
    fn text_grid_serializes_caret_after_the_cursor_is_hidden_and_moved() {
        let mut terminal = terminal(12, 5);
        terminal.consume(b"\x1b[2;3H\x1b[?25h");
        let visible = terminal.text_grid().unwrap();
        assert!(terminal.frame.cursor.is_some());
        assert_eq!(&visible[..8], &[12, 0, 5, 0, 2, 0, 1, 0]);

        terminal.consume(b"\x1b[?25l\x1b[3;5H");
        let hidden = terminal.text_grid().unwrap();
        assert!(terminal.frame.cursor.is_none());
        assert_eq!(&hidden[..8], &[12, 0, 5, 0, 4, 0, 2, 0]);
    }

    #[test]
    fn viewport_caret_stays_in_the_wide_cell_tail_regardless_of_cursor_visibility() {
        let mut terminal = terminal(12, 5);
        terminal.consume("a한\x1b[1;3H\x1b[?25h".as_bytes());
        terminal.snapshot().unwrap();
        assert_eq!(terminal.frame.viewport_caret(), Some((2, 0)));
        assert_eq!(terminal.frame.cursor.as_ref().map(|c| (c.x, c.y)), Some((1, 0)));

        terminal.consume(b"\x1b[?25l");
        terminal.snapshot().unwrap();
        assert_eq!(terminal.frame.viewport_caret(), Some((2, 0)));
        assert!(terminal.frame.cursor.is_none());
        assert_eq!(&terminal.text_grid().unwrap()[4..8], &[2, 0, 0, 0]);
    }

    #[test]
    fn draw_positions_update_after_cup_alone_moves_a_hidden_cursor() {
        let mut terminal = terminal(12, 5);
        terminal.consume(b"\x1b[?25l\x1b[1;2H");
        terminal.snapshot().unwrap();
        assert_eq!(terminal.frame.cursor_positions(8, 16), [-1, -1, -1, -1, 8, 0]);

        terminal.consume(b"\x1b[3;5H");
        terminal.snapshot().unwrap();
        assert_eq!(terminal.frame.cursor_positions(8, 16), [-1, -1, -1, -1, 32, 32]);
    }

    #[test]
    fn viewport_caret_rejects_positions_outside_the_grid() {
        let mut terminal = terminal(12, 5);
        terminal.snapshot().unwrap();
        for caret in [None, Some((12, 0)), Some((0, 5))] {
            terminal.frame.caret = caret;
            assert_eq!(terminal.frame.viewport_caret(), None);
        }
        terminal.frame.caret = Some((0, 0));
        assert_eq!(terminal.frame.viewport_caret(), Some((0, 0)));
    }

    #[test]
    fn osc_label_reads_wide_cells_and_taps_on_their_spacer() {
        let mut terminal = terminal(12, 2);
        write_link(&mut terminal, "a한b");
        terminal.snapshot().unwrap();
        for x in 0..4 { assert_eq!(payload_label(&terminal, x, 0), "a한b"); }
    }

    #[test]
    fn osc_label_joins_visible_rows_and_ignores_wide_wrap_spacer() {
        let mut terminal = terminal(4, 3);
        write_link(&mut terminal, "abc한d");
        terminal.snapshot().unwrap();
        assert_eq!(payload_label(&terminal, 0, 0), "abc한d");
        assert_eq!(payload_label(&terminal, 1, 1), "abc한d");
    }

    #[test]
    fn osc_label_returns_no_text_if_either_end_extends_off_screen() {
        let mut terminal = terminal(8, 2);
        write_link(&mut terminal, "abcdefghijklmnopq");
        terminal.snapshot().unwrap();
        assert_eq!(payload_label(&terminal, 2, 0), "");
        terminal.scroll(-1);
        terminal.snapshot().unwrap();
        assert_eq!(payload_label(&terminal, 2, 0), "");
    }

    #[test]
    fn osc_label_does_not_return_hidden_or_over_limit_text() {
        let mut hidden = terminal(16, 2);
        write_link(&mut hidden, "a\x1b[8mb\x1b[28mc");
        hidden.snapshot().unwrap();
        assert_eq!(payload_label(&hidden, 0, 0), "");

        let mut too_long = terminal(128, 33);
        write_link(&mut too_long, &"a".repeat(4097));
        too_long.snapshot().unwrap();
        assert_eq!(payload_label(&too_long, 0, 0), "");
    }
}
