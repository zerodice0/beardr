use crate::{fonts::{Fonts, D2CODING_BASELINE_FACTOR, SYMBOLS_FACE}, paint::{cell_metrics, cell_span, color, symbol_rect, Atlas}, procedural};
use glow::HasContext;
use crate::terminal::{CellData, Frame};

const VERTEX: &str = "#version 300 es\nprecision highp float;\nlayout(location=0) in vec2 position;\nlayout(location=1) in vec2 uv;\nlayout(location=2) in vec4 color;\nuniform vec2 viewport;\nuniform vec3 zoom;\nout vec2 v_uv;\nout vec4 v_color;\nvoid main(){vec2 p=position*zoom.x+zoom.yz;gl_Position=vec4(p.x/viewport.x*2.0-1.0,1.0-p.y/viewport.y*2.0,0.0,1.0);v_uv=uv;v_color=color;}";
const FRAGMENT: &str = "#version 300 es\nprecision mediump float;\nuniform sampler2D atlas;\nin vec2 v_uv;\nin vec4 v_color;\nout vec4 result;\nvoid main(){result=texture(atlas,v_uv)*v_color;}";

/// Owned by the GLSurfaceView thread. Unchanged revisions only draw the retained VBO.
pub struct Renderer {
    gl: glow::Context,
    program: glow::Program,
    vao: glow::VertexArray,
    buffer: glow::Buffer,
    texture: glow::Texture,
    graphics_buffer: glow::Buffer,
    graphics_vao: glow::VertexArray,
    pub graphics: Vec<[i32; 17]>,
    pub grid: [i32; 2],
    pub graphics_scroll: i32,
    texture_size: usize,
    viewport_uniform: Option<glow::UniformLocation>,
    zoom_uniform: Option<glow::UniformLocation>,
    // [scale, pivot_x, pivot_y] in surface pixels, independent of the PTY grid.
    pub preview_zoom: [f32; 3],
    atlas: Atlas,
    fonts: Fonts,
    vertices: Vec<f32>,
    run: String,
    clusters: Vec<(u32, usize)>,
    shape_buffer: Option<rustybuzz::UnicodeBuffer>,
    uploaded_vertex_count: i32,
    background_vertex_count: i32,
    width: i32,
    height: i32,
    font_size: f32,
    ligatures: bool,
    focused: bool,
    cached: Option<u64>,
}
impl Renderer {
    pub unsafe fn new(gl: glow::Context) -> Result<Self, String> {
        let fonts = Fonts::new()?;
        let atlas = Atlas::new();
        let program = gl.create_program()?;
        for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, source); gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let error = gl.get_shader_info_log(shader);
                gl.delete_shader(shader); gl.delete_program(program); return Err(error);
            }
            gl.attach_shader(program, shader); gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) { let error = gl.get_program_info_log(program); gl.delete_program(program); return Err(error); }
        let vao = gl.create_vertex_array()?;
        let buffer = gl.create_buffer()?;
        let texture = gl.create_texture()?;
        let graphics_buffer = gl.create_buffer()?;
        let graphics_vao = gl.create_vertex_array()?;
        for (vao, buffer) in [(vao, buffer), (graphics_vao, graphics_buffer)] {
            gl.bind_vertex_array(Some(vao)); gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for (index, size, offset) in [(0, 2, 0), (1, 2, 8), (2, 4, 16)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, 32, offset);
            }
        }
        gl.active_texture(glow::TEXTURE0); gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        gl.use_program(Some(program)); gl.uniform_1_i32(gl.get_uniform_location(program, "atlas").as_ref(), 0);
        let viewport_uniform = gl.get_uniform_location(program, "viewport");
        let zoom_uniform = gl.get_uniform_location(program, "zoom");
        gl.enable(glow::BLEND); gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        Ok(Self { gl, program, vao, buffer, texture, graphics_buffer, graphics_vao,
            graphics: Vec::new(), grid: [0, 0], graphics_scroll: 0, texture_size: 0, viewport_uniform, zoom_uniform,
            preview_zoom: [1.0, 0.0, 0.0], vertices: Vec::new(), run: String::new(), clusters: Vec::new(),
            shape_buffer: Some(rustybuzz::UnicodeBuffer::new()), uploaded_vertex_count: 0, background_vertex_count: 0, atlas, fonts,
            width: 1, height: 1, font_size: 32.0, ligatures: true, focused: true, cached: None })
    }
    pub fn resize(&mut self, width: i32, height: i32, font_size: f32) {
        self.width = width.max(1);
        self.height = height.max(1);
        if self.font_size != font_size {
            self.font_size = font_size;
            self.atlas.reset_for_zoom();
            self.cached = None;
        }
    }
    fn cw(&self) -> f32 { cell_metrics(self.font_size)[0] }
    fn ch(&self) -> f32 { cell_metrics(self.font_size)[1] }
    pub fn destroy(self) { unsafe {
        self.gl.delete_texture(self.texture); self.gl.delete_buffer(self.buffer);
        self.gl.delete_vertex_array(self.vao); self.gl.delete_program(self.program);
        self.gl.delete_vertex_array(self.graphics_vao); self.gl.delete_buffer(self.graphics_buffer);
    } }
    pub fn render(&mut self, frame: &Frame) -> Result<(), String> {
        if self.cached != Some(frame.revision) {
            let mut attempts = 0;
            let background_count = loop {
                let generation = self.atlas.generation;
                let count = self.rebuild(frame)?;
                if generation == self.atlas.generation { break count; }
                attempts += 1;
                if attempts > 6 { return Err("visible glyph working set exceeds atlas capacity".into()); }
            };
            unsafe {
                self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
                let bytes = std::slice::from_raw_parts(self.vertices.as_ptr().cast::<u8>(), self.vertices.len() * 4);
                self.gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::DYNAMIC_DRAW);
            }
            self.uploaded_vertex_count = i32::try_from(self.vertices.len() / 8).map_err(|_| "too many vertices")?;
            self.background_vertex_count = background_count;
            self.cached = Some(frame.revision);
        }
        self.redraw(frame.background); Ok(())
    }
    pub fn redraw(&mut self, bg: u32) { unsafe {
        let gl = &self.gl;
        gl.viewport(0, 0, self.width, self.height);
        let bg = color(bg, false); gl.clear_color(bg[0], bg[1], bg[2], 1.0); gl.clear(glow::COLOR_BUFFER_BIT);
        gl.use_program(Some(self.program)); gl.uniform_2_f32(self.viewport_uniform.as_ref(), self.width as f32, self.height as f32);
        let [scale, x, y] = self.preview_zoom;
        gl.uniform_3_f32(self.zoom_uniform.as_ref(), scale, x * (1.0 - scale), y * (1.0 - scale));
        gl.bind_vertex_array(Some(self.vao)); gl.active_texture(glow::TEXTURE0); gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        if let Some([left, top, right, bottom]) = self.atlas.dirty_rect.take() {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            if self.texture_size != self.atlas.size {
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, self.atlas.size as i32, self.atlas.size as i32,
                    0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&self.atlas.pixels)));
                self.texture_size = self.atlas.size;
            } else if right > left && bottom > top {
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, self.atlas.size as i32);
                let start = (top * self.atlas.size + left) * 4;
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, left as i32, top as i32, (right-left) as i32, (bottom-top) as i32,
                    glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&self.atlas.pixels[start..])));
                gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            }
        }
        const BELOW_BACKGROUND: i32 = -1073741824;
        self.draw_graphics(|z| z < BELOW_BACKGROUND);
        gl.bind_vertex_array(Some(self.vao)); gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        gl.draw_arrays(glow::TRIANGLES, 0, self.background_vertex_count);
        self.draw_graphics(|z| (BELOW_BACKGROUND..0).contains(&z));
        gl.bind_vertex_array(Some(self.vao)); gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        gl.draw_arrays(glow::TRIANGLES, self.background_vertex_count, self.uploaded_vertex_count-self.background_vertex_count);
        self.draw_graphics(|z| z >= 0);
    } }

    unsafe fn draw_graphics(&self, in_layer: impl Fn(i32) -> bool) {
        let [grid_cols, grid_rows] = self.grid;
        if self.graphics.is_empty() || self.graphics_scroll >= grid_rows { return; }
        let gl = &self.gl;
        let (cw, ch) = (self.cw(), self.ch());
        gl.bind_vertex_array(Some(self.graphics_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.graphics_buffer));
        let mut vertices = Vec::with_capacity(48);
        for &[texture, format, z, col, row, cols, rows, sx, sy, sw, sh, ox, oy, cell_w, cell_h, iw, ih] in &self.graphics {
            let row = row + self.graphics_scroll;
            let Some(name) = std::num::NonZeroU32::new(texture as u32) else { continue; };
            if !in_layer(z) || col >= grid_cols || row >= grid_rows { continue; }
            let x = col as f32 * cw + (ox as f32 * cw / cell_w as f32).round();
            let y = row as f32 * ch + (oy as f32 * ch / cell_h as f32).round();
            let (width, height) = (cols as f32 * cw, rows as f32 * ch);
            let w = (width * (iw - sx).min(sw) as f32 / sw as f32).min(grid_cols as f32 * cw - x);
            let h = (height * (ih - sy).min(sh) as f32 / sh as f32).min(grid_rows as f32 * ch - y);
            if w <= 0.0 || h <= 0.0 { continue; }
            let uv = [sx as f32 / iw as f32, sy as f32 / ih as f32,
                (sx as f32 + sw as f32 * w / width) / iw as f32,
                (sy as f32 + sh as f32 * h / height) / ih as f32];
            vertices.clear();
            quad(&mut vertices, [x, y, w, h], uv, [1.0; 4]);
            let data = std::slice::from_raw_parts(vertices.as_ptr().cast::<u8>(), vertices.len() * 4);
            gl.bind_texture(glow::TEXTURE_2D, Some(glow::NativeTexture(name)));
            gl.blend_func(if format == 2 { glow::ONE } else { glow::SRC_ALPHA }, glow::ONE_MINUS_SRC_ALPHA);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, data, glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLES, 0, 6);
        }
    }
    fn solid(&mut self, rect: [f32; 4], fg: [f32; 4]) {
        quad(&mut self.vertices, rect, [0.5 / self.atlas.size as f32; 4], fg);
    }
    fn rebuild(&mut self, frame: &Frame) -> Result<i32, String> {
        self.vertices.clear();
        let (cw, ch) = (self.cw(), self.ch());
        if frame.width == 0 || frame.height == 0 { return Ok(0); }
        if frame.cells.len() != usize::from(frame.width) * usize::from(frame.height) { return Err("surface dimensions do not match cells".into()); }
        let cursor = frame.cursor.as_ref().filter(|c| c.x < frame.width && c.y < frame.height);
        let block = cursor.filter(|c| self.focused && c.shape <= 2);
        for (index, cell) in frame.cells.iter().enumerate() {
            let x = index % frame.width as usize; let y = index / frame.width as usize;
            let selected = block.is_some_and(|c| c.x as usize == x && c.y as usize == y);
            let reverse = (cell.modifier & 0x40 != 0) ^ selected;
            // The global clear supplies default backgrounds; low-z images must
            // remain visible through them. Explicit and reversed cells cover them.
            if reverse || cell.bg != 0 {
                self.solid([x as f32 * cw, y as f32 * ch, cw, ch], color(if reverse { cell.fg } else { cell.bg }, reverse));
            }
        }
        let background_count = i32::try_from(self.vertices.len()/8).map_err(|_| "too many background vertices")?;
        for (y, row) in frame.cells.chunks(frame.width as usize).enumerate() {
            let mut x = 0;
            while x < row.len() {
                let cell = &row[x];
                if cell.skip || cell.symbol.is_empty() || cell.modifier & 0x80 != 0 { x += 1; continue; }
                let span = cell_span(row, x);
                let selected = block.is_some_and(|c| c.x as usize == x && c.y as usize == y);
                let fg = foreground(cell, selected);
                let first = cell.symbol.chars().next().unwrap();
                if procedural::is_procedural(first) && cell.symbol.chars().count() == 1 {
                    let uv = [0.5 / self.atlas.size as f32; 4];
                    procedural::draw(first, [x as f32 * cw, y as f32 * ch, span as f32 * cw, ch], |rect| quad(&mut self.vertices, rect, uv, fg));
                    self.decorate(cell, [x as f32 * cw, y as f32 * ch, span as f32 * cw, ch], fg);
                    x += span; continue;
                }
                let style = ((cell.modifier & 1) | ((cell.modifier & 4) >> 1)) as u8;
                let face = self.fonts.resolve(&cell.symbol, style);
                if self.fonts.color_source(face).is_some() {
                    // Android Skia resolves full COLRv1 paint graphs and performs
                    // emoji GSUB on the whole grapheme (including ZWJ and flags).
                    let glyph = self.atlas.color_grapheme(&self.fonts, face, &cell.symbol, self.font_size)?;
                    let target = span as f32 * cw;
                    let fit = (target / glyph.width).min(ch / glyph.height).min(1.0);
                    let rect = [x as f32 * cw + (target - glyph.width * fit) * 0.5,
                        y as f32 * ch + (ch - glyph.height * fit) * 0.5,
                        glyph.width * fit, glyph.height * fit];
                    quad(&mut self.vertices, rect, glyph.uv, [1.0, 1.0, 1.0, fg[3]]);
                    self.decorate(cell, [x as f32 * cw, y as f32 * ch, target, ch], fg);
                    x += span; continue;
                }
                let start = x;
                self.run.clear(); self.clusters.clear();
                while x < row.len() {
                    let next = &row[x];
                    let next_selected = block.is_some_and(|c| c.x as usize == x && c.y as usize == y);
                    if next.skip || next.symbol.is_empty() || next.modifier != cell.modifier || next.fg != cell.fg || next.bg != cell.bg || next.hyperlink != cell.hyperlink || next_selected != selected { break; }
                    if next.symbol.chars().next().is_some_and(procedural::is_procedural) { break; }
                    if self.fonts.resolve(&next.symbol, style) != face { break; }
                    self.clusters.push((self.run.len() as u32, x)); self.run.push_str(&next.symbol);
                    let width = cell_span(row, x);
                    self.decorate(next, [x as f32 * cw, y as f32 * ch, width as f32 * cw, ch], fg);
                    x += width;
                }
                self.clusters.push((self.run.len() as u32, x));
                if x == start { x += span; continue; }
                self.shape_run(face, y, fg)?;
            }
        }
        if let Some(cursor) = cursor {
            let rect = [cursor.x as f32 * cw, cursor.y as f32 * ch, cw, ch];
            let fg = color(frame.cursor_color, true); let t = (self.font_size / 14.0).round().max(1.0);
            if cursor.shape == 7 || !self.focused {
                self.solid([rect[0], rect[1], cw, t], fg); self.solid([rect[0], rect[1]+ch-t, cw, t], fg);
                self.solid([rect[0], rect[1], t, ch], fg); self.solid([rect[0]+cw-t, rect[1], t, ch], fg);
            } else if matches!(cursor.shape, 3 | 4) { self.solid([rect[0], rect[1]+ch-t*2.0, cw, t*2.0], fg); }
            else if matches!(cursor.shape, 5 | 6) { self.solid([rect[0], rect[1], t*2.0, ch], fg); }
        }
        Ok(background_count)
    }
    fn shape_run(&mut self, face: usize, row: usize, fg: [f32; 4]) -> Result<(), String> {
        let shaped = self.fonts.shape(face, &self.run, self.ligatures, self.shape_buffer.take().unwrap());
        let infos = shaped.glyph_infos(); let positions = shaped.glyph_positions();
        let unit = self.font_size / self.fonts.units_per_em(face);
        let (cw, ch) = (self.cw(), self.ch());
        let mut i = 0;
        while i < infos.len() {
            let cluster = infos[i].cluster;
            let mut end = i + 1;
            while end < infos.len() && infos[end].cluster == cluster { end += 1; }
            let cell_index = self.clusters.partition_point(|(byte, _)| *byte <= cluster).saturating_sub(1);
            let start_cell = self.clusters[cell_index].1;
            let next_cluster = if end < infos.len() { infos[end].cluster } else { self.run.len() as u32 };
            let end_index = self.clusters.partition_point(|(byte, _)| *byte < next_cluster);
            let end_cell = self.clusters[end_index.min(self.clusters.len()-1)].1;
            let target = (end_cell.saturating_sub(start_cell).max(1)) as f32 * cw;
            let advance = positions[i..end].iter().map(|p| p.x_advance as f32 * unit).sum::<f32>();
            let sx = if advance > 0.0 { (target / advance).min(1.0) } else { 1.0 };
            let mut pen = start_cell as f32 * cw + (target - advance * sx).max(0.0) * 0.5;
            for n in i..end {
                let p = positions[n];
                let glyph = self.atlas.glyph(&self.fonts, face, infos[n].glyph_id as u16, self.font_size)?;
                if glyph.width > 0.0 {
                    let rect = if face == SYMBOLS_FACE {
                        // Icons are pictures, not letters: fit the ink uniformly,
                        // ignoring the Mono font's em-wide advance and bearings.
                        let text_start = cluster as usize;
                        let separator = self.run[text_start..].chars().next()
                            .is_some_and(|c| matches!(c, '\u{e0b4}'..='\u{e0d7}'));
                        symbol_rect([start_cell as f32 * cw, row as f32 * ch, target, ch],
                            [glyph.width, glyph.height], separator)
                    } else {
                        let fit = (target / glyph.width).min((ch * 0.95) / glyph.height).min(1.0);
                        let scale_x = sx.min(fit);
                        let scale_y = if glyph.color { fit } else { 1.0 };
                        let left = pen + (p.x_offset as f32 * unit + glyph.left) * scale_x;
                        let top = if glyph.color { row as f32 * ch + (ch - glyph.height * scale_y) * 0.5 }
                            else { row as f32 * ch + self.font_size * D2CODING_BASELINE_FACTOR - (glyph.top + p.y_offset as f32 * unit) };
                        [left.round(), top.round(), glyph.width * scale_x, glyph.height * scale_y]
                    };
                    let tint = if glyph.color { [1.0, 1.0, 1.0, fg[3]] } else { fg };
                    quad(&mut self.vertices, rect, glyph.uv, tint);
                }
                pen += p.x_advance as f32 * unit * sx;
            }
            i = end;
        }
        self.shape_buffer = Some(shaped.clear());
        Ok(())
    }
    fn decorate(&mut self, cell: &CellData, rect: [f32; 4], fg: [f32; 4]) {
        let [x, y, w, h] = rect;
        let t = (self.font_size / 16.0).round().max(1.0);
        let style = (cell.modifier >> 12) & 15;
        let style = if style == 0 && cell.modifier & 8 != 0 { 1 } else { style };
        let style = if style == 0 && cell.hyperlink.is_some() { 4 } else { style };
        let baseline = y + h - t * 2.0;
        match style {
            1 => self.solid([x, baseline, w, t], fg),
            2 => { self.solid([x, baseline - t*2.0, w, t], fg); self.solid([x, baseline, w, t], fg); }
            3 => { // Pixel-locked wave is continuous across cell boundaries.
                let mut px = x;
                while px < x + w {
                    let dy = ((px / (t*2.0)) * std::f32::consts::PI).sin() * t;
                    self.solid([px, baseline + dy, t.min(x+w-px), t], fg); px += t;
                }
            }
            4 | 5 => {
                let period = if style == 4 { t*3.0 } else { t*6.0 };
                let length = if style == 4 { t } else { t*4.0 };
                let mut px = (x / period).floor() * period;
                while px < x + w { let l = px.max(x); let r = (px+length).min(x+w); if r > l { self.solid([l, baseline, r-l, t], fg); } px += period; }
            }
            _ => {}
        }
        if cell.modifier & 0x100 != 0 { self.solid([x, y + h * 0.52, w, t], fg); }
    }
}
fn foreground(cell: &CellData, selected: bool) -> [f32; 4] {
    let reverse = (cell.modifier & 0x40 != 0) ^ selected;
    let mut fg = color(if reverse { cell.bg } else { cell.fg }, !reverse);
    if cell.modifier & 2 != 0 { fg[3] = 0.55; } fg
}
fn quad(vertices: &mut Vec<f32>, rect: [f32; 4], uv: [f32; 4], color: [f32; 4]) {
    let [x,y,w,h] = rect;
    for (px,py,u,v) in [(x,y,uv[0],uv[1]),(x+w,y,uv[2],uv[1]),(x,y+h,uv[0],uv[3]),
        (x,y+h,uv[0],uv[3]),(x+w,y,uv[2],uv[1]),(x+w,y+h,uv[2],uv[3])] {
        vertices.extend_from_slice(&[px,py,u,v,color[0],color[1],color[2],color[3]]);
    }
}
