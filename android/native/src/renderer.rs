use crate::{fonts::{Fonts, D2CODING_BASELINE_FACTOR, SYMBOLS_FACE}, paint::{cell_metrics, cell_span, color, symbol_rect, Atlas, Deferred}, procedural};
#[cfg(target_os = "android")]
use glow::HasContext;
use crate::terminal::{CellData, Cursor, Frame};
use std::ops::Range;

#[cfg(target_os = "android")]
const VERTEX: &str = "#version 300 es\nprecision highp float;\nlayout(location=0) in vec2 position;\nlayout(location=1) in vec2 uv;\nlayout(location=2) in vec4 color;\nuniform vec2 viewport;\nuniform vec3 zoom;\nuniform float uv_scale;\nout highp vec2 v_uv;\nout vec4 v_color;\nvoid main(){vec2 p=position*zoom.x+zoom.yz;gl_Position=vec4(p.x/viewport.x*2.0-1.0,1.0-p.y/viewport.y*2.0,0.0,1.0);v_uv=uv*uv_scale;v_color=color;}";
#[cfg(target_os = "android")]
const FRAGMENT: &str = "#version 300 es\nprecision mediump float;\nuniform sampler2D atlas;\nin highp vec2 v_uv;\nin vec4 v_color;\nout vec4 result;\nvoid main(){result=texture(atlas,v_uv)*v_color;}";

/// Owned by the GLSurfaceView thread. Unchanged revisions only draw the retained VBO.
#[cfg(target_os = "android")]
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
    atlas_copy: glow::Framebuffer,
    ime_tail: Option<(glow::Texture, i32)>,
    texture_size: usize,
    texture_generation: u64,
    uv_scale_uniform: Option<glow::UniformLocation>,
    viewport_uniform: Option<glow::UniformLocation>,
    zoom_uniform: Option<glow::UniformLocation>,
    // [scale, pivot_x, pivot_y] in surface pixels, independent of the PTY grid.
    pub preview_zoom: [f32; 3],
    geometry: Geometry,
    cache: RowCache,
    vbo: VboLayout,
    width: i32,
    height: i32,
}
#[cfg(target_os = "android")]
impl Renderer {
    pub unsafe fn new(gl: glow::Context, wake: crate::color_font::Wake) -> Result<Self, String> {
        let mut geometry = Geometry::new()?;
        geometry.atlas.set_color_wake(wake);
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
        let atlas_copy = gl.create_framebuffer()?;
        let graphics_buffer = gl.create_buffer()?;
        let graphics_vao = gl.create_vertex_array()?;
        for (vao, buffer) in [(vao, buffer), (graphics_vao, graphics_buffer)] {
            gl.bind_vertex_array(Some(vao)); gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            for (index, size, offset) in [(0, 2, 0), (1, 2, 8), (2, 4, 16)] {
                gl.enable_vertex_attrib_array(index);
                gl.vertex_attrib_pointer_f32(index, size, glow::FLOAT, false, 32, offset);
            }
        }
        gl.use_program(Some(program)); gl.uniform_1_i32(gl.get_uniform_location(program, "atlas").as_ref(), 0);
        let viewport_uniform = gl.get_uniform_location(program, "viewport");
        let zoom_uniform = gl.get_uniform_location(program, "zoom");
        let uv_scale_uniform = gl.get_uniform_location(program, "uv_scale");
        gl.enable(glow::BLEND); gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
        Ok(Self { gl, program, vao, buffer, texture, atlas_copy, graphics_buffer, graphics_vao,
            graphics: Vec::new(), grid: [0, 0], graphics_scroll: 0, texture_size: 0, texture_generation: 0, uv_scale_uniform, viewport_uniform, zoom_uniform,
            preview_zoom: [1.0, 0.0, 0.0], ime_tail: None, geometry, cache: RowCache::default(), vbo: VboLayout::default(),
            width: 1, height: 1 })
    }
    pub fn resize(&mut self, width: i32, height: i32, font_size: f32) {
        if (self.width, self.height) != (width.max(1), height.max(1)) {
            self.width = width.max(1);
            self.height = height.max(1);
            self.cache.revision = None;
        }
        if self.geometry.font_size != font_size {
            self.geometry.font_size = font_size;
            self.geometry.atlas.reset_for_zoom();
        }
    }
    // When opening the keyboard the new grid is shorter than the visible area.
    // Keep the old lower pixels until the moving clip covers them; never scale text.
    pub fn retain_ime_tail(&mut self, grid_height: i32, background: u32) {
        let height = self.height - grid_height;
        if height <= 0 || self.redraw(background).is_err() { return; }
        unsafe {
            let gl = &self.gl;
            let Ok(texture) = gl.create_texture() else { return; };
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            // GLSurfaceView can choose an opaque EGL config without alpha.
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
            gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB, 0, 0, self.width, height, 0);
            if gl.get_error() == glow::NO_ERROR {
                self.ime_tail = Some((texture, height));
            } else {
                gl.delete_texture(texture);
            }
        }
    }

    pub fn draw_ime_tail(&self) {
        let Some((texture, height)) = self.ime_tail else { return; };
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.atlas_copy));
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            if gl.check_framebuffer_status(glow::READ_FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE {
                gl.blit_framebuffer(0, 0, self.width, height, 0, 0, self.width, height, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            }
            gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        }
    }

    pub fn clear_ime_tail(&mut self) {
        if let Some((texture, _)) = self.ime_tail.take() {
            unsafe { self.gl.delete_texture(texture); }
        }
    }

    pub fn destroy(mut self) {
        self.clear_ime_tail();
        unsafe {
        self.gl.delete_texture(self.texture); self.gl.delete_framebuffer(self.atlas_copy); self.gl.delete_buffer(self.buffer);
        self.gl.delete_vertex_array(self.vao); self.gl.delete_program(self.program);
        self.gl.delete_vertex_array(self.graphics_vao); self.gl.delete_buffer(self.graphics_buffer);
    } }
    pub fn render(&mut self, frame: &Frame) -> Result<(), String> {
        self.geometry.atlas.begin_draw(64);
        self.geometry.atlas.drain_colors()?;
        if self.cache.update(&mut self.geometry, frame)? {
            let repack = self.vbo.update(&self.cache).inspect_err(|_| {
                self.cache.revision = None;
                self.vbo = VboLayout::default();
            })?;
            unsafe {
                self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
                if repack {
                    self.gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&self.vbo.data), glow::DYNAMIC_DRAW);
                } else {
                    for range in &self.vbo.writes {
                        let (offset, data) = self.vbo.sub_upload(range);
                        self.gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, offset, data);
                    }
                }
            }
        }
        self.redraw(frame.background)
    }
    pub fn needs_glyph_budget_frame(&self) -> bool { self.cache.budget_retry }

    unsafe fn upload_atlas(&mut self) -> Result<(), String> {
        let gl = &self.gl;
        let atlas = &mut self.geometry.atlas;
        gl.active_texture(glow::TEXTURE0);
        if self.texture_size != atlas.size {
            // Attribute only errors from allocating or copying this texture.
            while gl.get_error() != glow::NO_ERROR {}
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            let size = atlas.size as i32;
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, size, size);
            if self.texture_size != 0 && self.texture_generation == atlas.generation {
                // Copy the old storage GPU-to-GPU, at identical texel offsets.
                // No atlas pixels travel over JNI or from a CPU backing store.
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.atlas_copy));
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.texture), 0);
                let old = self.texture_size as i32;
                gl.copy_tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, 0, 0, old, old);
                gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, None, 0);
                gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            }
            let error = gl.get_error();
            if error != glow::NO_ERROR {
                gl.delete_texture(texture);
                return Err(format!("cannot grow terminal atlas (GLES {error:#x})"));
            }
            gl.delete_texture(self.texture);
            self.texture = texture;
            self.texture_size = atlas.size;
        }
        self.texture_generation = atlas.generation;
        gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        if !atlas.uploads.is_empty() {
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            for upload in atlas.uploads.drain(..) {
                let [x, y, w, h] = upload.rect.map(|n| n as i32);
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, x, y, w, h, glow::RGBA, glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&upload.pixels)));
            }
        }
        Ok(())
    }
    pub fn redraw(&mut self, bg: u32) -> Result<(), String> { unsafe {
        self.upload_atlas()?;
        let gl = &self.gl;
        gl.viewport(0, 0, self.width, self.height);
        let bg = color(bg, false); gl.clear_color(bg[0], bg[1], bg[2], 1.0); gl.clear(glow::COLOR_BUFFER_BIT);
        gl.use_program(Some(self.program)); gl.uniform_2_f32(self.viewport_uniform.as_ref(), self.width as f32, self.height as f32);
        let [scale, x, y] = self.preview_zoom;
        gl.uniform_3_f32(self.zoom_uniform.as_ref(), scale, x * (1.0 - scale), y * (1.0 - scale));
        gl.bind_vertex_array(Some(self.vao)); gl.active_texture(glow::TEXTURE0); gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        for pass in self.vbo.draw_passes() {
            match pass {
                DrawPass::Graphics(layer) => self.draw_graphics(layer),
                DrawPass::Terminal { first, count } => {
                    gl.bind_vertex_array(Some(self.vao)); gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
                    gl.uniform_1_f32(self.uv_scale_uniform.as_ref(), 1.0 / self.texture_size as f32);
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    gl.draw_arrays(glow::TRIANGLES, first, count);
                }
            }
        }
        Ok(())
    } }

    unsafe fn draw_graphics(&self, layer: GraphicsLayer) {
        let [grid_cols, grid_rows] = self.grid;
        if self.graphics.is_empty() || self.graphics_scroll >= grid_rows { return; }
        let gl = &self.gl;
        let (cw, ch) = (self.geometry.cw(), self.geometry.ch());
        gl.uniform_1_f32(self.uv_scale_uniform.as_ref(), 1.0);
        gl.bind_vertex_array(Some(self.graphics_vao));
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.graphics_buffer));
        let mut vertices = Vec::with_capacity(48);
        for &[texture, format, z, col, row, cols, rows, sx, sy, sw, sh, ox, oy, cell_w, cell_h, iw, ih] in &self.graphics {
            let row = row + self.graphics_scroll;
            let Some(name) = std::num::NonZeroU32::new(texture as u32) else { continue; };
            if !layer.contains(z) || col >= grid_cols || row >= grid_rows { continue; }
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
            gl.bind_texture(glow::TEXTURE_2D, Some(glow::NativeTexture(name)));
            gl.blend_func(if format == 2 { glow::ONE } else { glow::SRC_ALPHA }, glow::ONE_MINUS_SRC_ALPHA);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&vertices), glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLES, 0, vertex_count(vertices.len()));
        }
    }
}

const FLOATS_PER_VERTEX: usize = 8;
const QUAD: usize = 6 * FLOATS_PER_VERTEX;

fn vertex_count(float_count: usize) -> i32 {
    (float_count / FLOATS_PER_VERTEX) as i32
}

fn bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), std::mem::size_of_val(data)) }
}

struct Geometry {
    atlas: Atlas,
    fonts: Fonts,
    vertices: Vec<f32>,
    run: String,
    clusters: Vec<(u32, usize)>,
    shape_buffer: Option<rustybuzz::UnicodeBuffer>,
    font_size: f32,
    ligatures: bool,
    focused: bool,
}
impl Geometry {
    fn new() -> Result<Self, String> {
        Ok(Self { atlas: Atlas::new(), fonts: Fonts::new()?, vertices: Vec::new(), run: String::new(),
            clusters: Vec::new(), shape_buffer: Some(rustybuzz::UnicodeBuffer::new()),
            font_size: 32.0, ligatures: true, focused: true })
    }
    fn cw(&self) -> f32 { cell_metrics(self.font_size)[0] }
    fn ch(&self) -> f32 { cell_metrics(self.font_size)[1] }
    fn cursor<'a>(&self, frame: &'a Frame) -> Option<&'a Cursor> {
        frame.cursor.as_ref().filter(|c| c.x < frame.width && c.y < frame.height)
    }
    fn block(&self, frame: &Frame) -> Option<(usize, usize)> {
        self.cursor(frame).filter(|c| self.focused && c.shape <= 2).map(|c| (c.x as usize, c.y as usize))
    }
    fn solid(&mut self, rect: [f32; 4], fg: [f32; 4]) {
        quad(&mut self.vertices, rect, [0.5; 4], fg);
    }
    fn background(&mut self, row: &[CellData], y: usize, block_col: Option<usize>) {
        let (cw, ch) = (self.cw(), self.ch());
        for (x, cell) in row.iter().enumerate() {
            let reverse = (cell.modifier & 0x40 != 0) ^ (block_col == Some(x));
            // The global clear supplies default backgrounds; low-z images must
            // remain visible through them. Explicit and reversed cells cover them.
            if reverse || cell.bg != 0 {
                self.solid([x as f32 * cw, y as f32 * ch, cw, ch], color(if reverse { cell.fg } else { cell.bg }, reverse));
            }
        }
    }
    fn foreground(&mut self, row: &[CellData], y: usize, block_col: Option<usize>) -> Result<(), String> {
        let (cw, ch) = (self.cw(), self.ch());
        let mut x = 0;
        while x < row.len() {
            let cell = &row[x];
            if cell.skip || cell.symbol.is_empty() || cell.modifier & 0x80 != 0 { x += 1; continue; }
            let span = cell_span(row, x);
            let selected = block_col == Some(x);
            let fg = foreground(cell, selected);
            let first = cell.symbol.chars().next().unwrap();
            if procedural::is_procedural(first) && cell.symbol.chars().count() == 1 {
                let rect = [x as f32 * cw, y as f32 * ch, span as f32 * cw, ch];
                if fg[3] < 1.0 {
                    // Keep repeated blending at overlapping dim strokes.
                    procedural::draw(first, rect, |r| quad(&mut self.vertices, r, [0.5; 4], fg));
                } else if let Some(glyph) = self.atlas.mask(first, rect)? {
                    if glyph.width > 0.0 { quad(&mut self.vertices, rect, glyph.uv, fg); }
                }
                self.decorate(cell, rect, fg);
                x += span; continue;
            }
            let style = ((cell.modifier & 1) | ((cell.modifier & 4) >> 1)) as u8;
            let face = self.fonts.resolve(&cell.symbol, style);
            #[cfg(target_os = "android")]
            if self.fonts.color_source(face).is_some() {
                // Skia shapes the whole grapheme (including flags and ZWJ) and
                // resolves COLRv1 paint graphs. Omit ink only while it is pending.
                use crate::color_font::Lookup;
                let target = span as f32 * cw;
                let rect = [x as f32 * cw, y as f32 * ch, target, ch];
                match self.atlas.color_grapheme(&self.fonts, face, &cell.symbol, self.font_size) {
                    Lookup::Ready(glyph) => {
                        let fit = (target / glyph.width).min(ch / glyph.height).min(1.0);
                        let ink = [rect[0] + (target - glyph.width * fit) * 0.5,
                            rect[1] + (ch - glyph.height * fit) * 0.5, glyph.width * fit, glyph.height * fit];
                        quad(&mut self.vertices, ink, glyph.uv, [1.0, 1.0, 1.0, fg[3]]);
                    }
                    Lookup::Busy | Lookup::Pending(_) => {}
                    Lookup::Failed => {
                        self.run.clear(); self.run.push_str(&cell.symbol);
                        self.clusters.clear(); self.clusters.extend([(0, x), (self.run.len() as u32, x + span)]);
                        self.shape_run(face, y, fg)?;
                    }
                }
                self.decorate(cell, rect, fg);
                x += span; continue;
            }
            let start = x;
            self.run.clear(); self.clusters.clear();
            while x < row.len() {
                let next = &row[x];
                let next_selected = block_col == Some(x);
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
        Ok(())
    }
    fn draw_cursor(&mut self, frame: &Frame) {
        let (cw, ch) = (self.cw(), self.ch());
        let cursor = self.cursor(frame);
        if let Some(cursor) = cursor {
            let rect = [cursor.x as f32 * cw, cursor.y as f32 * ch, cw, ch];
            let fg = color(frame.cursor_color, true); let t = (self.font_size / 14.0).round().max(1.0);
            if cursor.shape == 7 || !self.focused {
                self.solid([rect[0], rect[1], cw, t], fg); self.solid([rect[0], rect[1]+ch-t, cw, t], fg);
                self.solid([rect[0], rect[1], t, ch], fg); self.solid([rect[0]+cw-t, rect[1], t, ch], fg);
            } else if matches!(cursor.shape, 3 | 4) { self.solid([rect[0], rect[1]+ch-t*2.0, cw, t*2.0], fg); }
            else if matches!(cursor.shape, 5 | 6) { self.solid([rect[0], rect[1], t*2.0, ch], fg); }
        }
    }
    fn shape_run(&mut self, face: usize, row: usize, fg: [f32; 4]) -> Result<(), String> {
        let shaped = self.fonts.shape(face, &self.run, self.ligatures, self.shape_buffer.take().unwrap_or_else(rustybuzz::UnicodeBuffer::new));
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
                if let Some(glyph) = self.atlas.glyph(&self.fonts, face, infos[n].glyph_id as u16, self.font_size)?.filter(|g| g.width > 0.0) {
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
#[derive(Default)]
struct RowMesh {
    revision: u64,
    layers: [Vec<f32>; 2],
    crosses_row: bool,
    deferred: Deferred,
}

#[derive(Default)]
struct RowCache {
    revision: Option<u64>,
    atlas_generation: u64,
    dimensions: (u16, u16),
    block: Option<(usize, usize)>,
    rows: Vec<RowMesh>,
    cursor: Vec<f32>,
    changed: Vec<usize>,
    full: bool,
    pending_glyphs: bool,
    budget_retry: bool,
}
impl RowCache {
    fn update(&mut self, geometry: &mut Geometry, frame: &Frame) -> Result<bool, String> {
        let atlas_changed = self.atlas_generation != geometry.atlas.generation;
        if self.revision == Some(frame.revision) && !atlas_changed && !self.pending_glyphs { return Ok(false); }
        let dimensions = (frame.width, frame.height);
        let (cols, rows) = (usize::from(frame.width), usize::from(frame.height));
        if frame.cells.len() != cols * rows || frame.row_revisions.len() != rows {
            return Err("surface dimensions do not match cells".into());
        }
        let block = geometry.block(frame);
        self.changed.clear();
        let previous_revision = self.revision.take();
        let mut rebuild_all = previous_revision.is_none() || atlas_changed || self.dimensions != dimensions;
        let full;
        self.rows.resize_with(rows, RowMesh::default);
        let mut attempts = 0;
        loop {
            let generation = geometry.atlas.generation;
            self.changed.clear();
            self.pending_glyphs = false;
            self.budget_retry = false;
            let mut crossing_changed = false;
            for (y, mesh) in self.rows.iter_mut().enumerate() {
                let block_col = |at: Option<(usize, usize)>| at.filter(|&(_, row)| row == y).map(|(x, _)| x);
                if !rebuild_all && mesh.revision == frame.row_revisions[y] && block_col(self.block) == block_col(block)
                    && !mesh.deferred.ready(&geometry.atlas) {
                    self.pending_glyphs |= mesh.deferred.pending();
                    self.budget_retry |= mesh.deferred.budget;
                    continue;
                }
                let row = &frame.cells[y * cols..(y + 1) * cols];
                std::mem::swap(&mut geometry.vertices, &mut mesh.layers[0]);
                geometry.vertices.clear();
                geometry.background(row, y, block_col(block));
                std::mem::swap(&mut geometry.vertices, &mut mesh.layers[0]);
                std::mem::swap(&mut geometry.vertices, &mut mesh.layers[1]);
                geometry.vertices.clear();
                geometry.atlas.deferred.clear();
                geometry.foreground(row, y, block_col(block))?;
                std::mem::swap(&mut mesh.deferred, &mut geometry.atlas.deferred);
                self.pending_glyphs |= mesh.deferred.pending();
                self.budget_retry |= mesh.deferred.budget;
                std::mem::swap(&mut geometry.vertices, &mut mesh.layers[1]);
                // A wide glyph can leave a spacer at the right edge when it
                // wraps to the next row. Ink can also overhang vertically.
                let wrapped = row.last().is_some_and(|cell| cell.skip)
                    && !row.len().checked_sub(2).is_some_and(|x| row[x].span == 2);
                let ch = geometry.ch();
                let top = y as f32 * ch;
                let crosses = wrapped || mesh.layers[1].chunks_exact(8)
                    .any(|v| v[1] < top - 0.001 || v[1] > top + ch + 0.001);
                crossing_changed |= mesh.crosses_row || crosses;
                mesh.crosses_row = crosses;
                mesh.revision = frame.row_revisions[y];
                self.changed.push(y);
            }
            if generation != geometry.atlas.generation {
                // After eviction even clean rows hold stale UVs.
                attempts += 1;
                if attempts > 6 { return Err("visible glyph working set exceeds atlas capacity".into()); }
                rebuild_all = true;
            } else {
                full = rebuild_all || crossing_changed;
                break;
            }
        }
        if self.changed.is_empty() && previous_revision == Some(frame.revision) {
            self.revision = previous_revision;
            return Ok(false);
        }
        geometry.vertices.clear();
        geometry.draw_cursor(frame);
        std::mem::swap(&mut geometry.vertices, &mut self.cursor);
        self.full = full || (rows != 0 && self.changed.len() == rows);
        self.dimensions = dimensions;
        self.block = block;
        self.atlas_generation = geometry.atlas.generation;
        self.revision = Some(frame.revision);
        Ok(true)
    }

    fn vertices(&self, layer: usize, row: usize) -> &[f32] {
        if row == self.rows.len() { &self.cursor } else { &self.rows[row].layers[layer] }
    }
}

#[derive(Default)]
struct Slot { start: usize, capacity: usize, used: usize }

// Backgrounds and foregrounds must each remain in row order, with images
// drawn between the two. Geometrically sized slots absorb most row growth
// without shifting subsequent rows or adding a GL draw call per row. Empty
// slot space is filled with degenerate triangles. Only a capacity overflow
// repacks unchanged rows; decorations and shaping can make a fixed bound large.
#[derive(Default)]
struct VboLayout {
    dimensions: (u16, u16),
    slots: [Vec<Slot>; 2],
    split: usize,
    data: Vec<f32>,
    writes: Vec<Range<usize>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GraphicsLayer { BelowBackground, Between, Above }
impl GraphicsLayer {
    fn contains(self, z: i32) -> bool {
        const BELOW_BACKGROUND: i32 = -1073741824;
        match self {
            Self::BelowBackground => z < BELOW_BACKGROUND,
            Self::Between => (BELOW_BACKGROUND..0).contains(&z),
            Self::Above => z >= 0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DrawPass {
    Graphics(GraphicsLayer),
    Terminal { first: i32, count: i32 },
}

impl VboLayout {
    fn draw_passes(&self) -> [DrawPass; 5] {
        use DrawPass::{Graphics, Terminal};
        use GraphicsLayer::{Above, BelowBackground, Between};
        let split = vertex_count(self.split);
        [Graphics(BelowBackground), Terminal { first: 0, count: split }, Graphics(Between),
            Terminal { first: split, count: vertex_count(self.data.len() - self.split) }, Graphics(Above)]
    }

    fn sub_upload(&self, range: &Range<usize>) -> (i32, &[u8]) {
        ((range.start * size_of::<f32>()) as i32, bytes(&self.data[range.clone()]))
    }

    fn update(&mut self, cache: &RowCache) -> Result<bool, String> {
        let rows = cache.rows.len();
        self.writes.clear();
        let resize = self.dimensions != cache.dimensions;
        let repack = resize || (0..2).any(|layer| {
            let cursor = (layer == 1).then_some(rows);
            cache.changed.iter().copied().chain(cursor).any(|row| {
                self.slots[layer].get(row).is_none_or(|slot| cache.vertices(layer, row).len() > slot.capacity)
            })
        });
        if repack {
            let mut start = 0;
            for layer in 0..2 {
                let slots = &mut self.slots[layer];
                if resize { slots.clear(); }
                slots.resize_with(rows + layer, Slot::default);
                for (row, slot) in slots.iter_mut().enumerate() {
                    let used = cache.vertices(layer, row).len();
                    if used > slot.capacity {
                        slot.capacity = used.div_ceil(QUAD).next_power_of_two() * QUAD;
                    }
                    debug_assert!(used <= slot.capacity);
                    *slot = Slot { start, capacity: slot.capacity, used: 0 };
                    // GLES offsets are signed byte counts (glow's API).
                    start = start.checked_add(slot.capacity).filter(|&n| n <= i32::MAX as usize / size_of::<f32>())
                        .ok_or("terminal vertex buffer exceeds GLES offsets")?;
                }
                if layer == 0 { self.split = start; }
            }
            self.data.clear();
            self.data.resize(start, 0.0);
            self.dimensions = cache.dimensions;
        }
        let upload_all = repack || cache.full;
        for layer in 0..2 {
            let cursor = (layer == 1).then_some(rows);
            let indices = if upload_all { 0..rows } else { 0..cache.changed.len() };
            for row in indices.map(|i| if upload_all { i } else { cache.changed[i] }).chain(cursor) {
                let slot = &mut self.slots[layer][row];
                let vertices = cache.vertices(layer, row);
                let used = vertices.len();
                debug_assert!(used <= slot.capacity);
                let start = slot.start;
                let end = start + used.max(slot.used);
                if self.data[start..start + used] != *vertices || slot.used != used {
                    self.data[start..start + used].copy_from_slice(vertices);
                    self.data[start + used..end].fill(0.0);
                    slot.used = used;
                    if !upload_all && start < end {
                        if let Some(last) = self.writes.last_mut().filter(|last| last.end == start) {
                            last.end = end;
                        } else {
                            self.writes.push(start..end);
                        }
                    }
                }
            }
        }
        Ok(upload_all)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    #[derive(Default)]
    struct Fixture {
        cache: RowCache,
        vbo: VboLayout,
        gpu: Vec<f32>,
    }
    impl Fixture {
        fn compare(&mut self, geometry: &mut Geometry, frame: &Frame) -> bool {
            assert!(self.cache.update(geometry, frame).unwrap());
            let upload_all = self.vbo.update(&self.cache).unwrap();
            if upload_all { self.gpu.clone_from(&self.vbo.data); }
            else {
                for range in &self.vbo.writes {
                    let (offset, data) = self.vbo.sub_upload(range);
                    let float_size = size_of::<f32>();
                    let offset = usize::try_from(offset).unwrap();
                    assert_eq!(offset % float_size, 0);
                    assert_eq!(data.len() % float_size, 0);
                    let start = offset / float_size;
                    for (i, bytes) in data.chunks_exact(float_size).enumerate() {
                        self.gpu[start + i] = f32::from_ne_bytes(bytes.try_into().unwrap());
                    }
                }
            }
            assert_eq!(self.gpu, self.vbo.data);

            // Compare submitted data with an uncached reconstruction in the
            // original background/foreground order, excluding slot padding.
            // Both sample the same current glyph atlas.
            let generation = geometry.atlas.generation;
            let cols = usize::from(frame.width);
            let block = geometry.block(frame);
            assert_eq!(self.vbo.split, self.vbo.slots[0].iter().map(|slot| slot.capacity).sum());
            for (layer, slots) in self.vbo.slots.iter().enumerate() {
                geometry.vertices.clear();
                for (y, row) in frame.cells.chunks_exact(cols).enumerate() {
                    let col = block.filter(|&(_, at)| at == y).map(|(x, _)| x);
                    if layer == 0 { geometry.background(row, y, col); }
                    else { geometry.foreground(row, y, col).unwrap(); }
                }
                if layer == 1 { geometry.draw_cursor(frame); }
                let mut actual = Vec::new();
                for slot in slots {
                    actual.extend_from_slice(&self.gpu[slot.start..slot.start + slot.used]);
                    assert!(self.gpu[slot.start + slot.used..slot.start + slot.capacity].iter().all(|v| *v == 0.0));
                }
                assert_eq!(actual, geometry.vertices, "layer {layer}");
            }
            assert_eq!(generation, geometry.atlas.generation);
            upload_all
        }
    }

    #[test]
    fn deferred_cells_settle_without_new_terminal_output() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(12, 4, 16, 37).unwrap();
        terminal.consume("\x1b[?25lABC\x1b[2;1H한글漢字\x1b[3;1H╭─╮⣿".as_bytes());
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut cache = RowCache::default();
        let revision = terminal.frame.revision;
        geometry.atlas.begin_draw(1);
        assert!(cache.update(&mut geometry, &terminal.frame).unwrap());
        assert!(cache.pending_glyphs);
        for _ in 0..32 {
            geometry.atlas.begin_draw(1);
            cache.update(&mut geometry, &terminal.frame).unwrap();
            if !cache.pending_glyphs { break; }
        }
        assert_eq!(cache.revision, Some(revision));
        assert!(!cache.pending_glyphs);
        assert!(!cache.update(&mut geometry, &terminal.frame).unwrap());
        let mut reference = RowCache::default();
        geometry.atlas.begin_draw(usize::MAX);
        reference.update(&mut geometry, &terminal.frame).unwrap();
        for (actual, wanted) in cache.rows.iter().zip(reference.rows) {
            assert_eq!(actual.layers, wanted.layers);
        }
    }

    #[test]
    fn deferred_rows_wait_for_a_bitmap_budget_slot() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(12, 3, 16, 37).unwrap();
        terminal.consume(b"\x1b[?25lAB\x1b[2;1HCD\x1b[3;1HEF");
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut cache = RowCache::default();
        geometry.atlas.begin_draw(1);
        assert!(cache.update(&mut geometry, &terminal.frame).unwrap());
        assert!(cache.budget_retry);
        geometry.atlas.begin_draw(1);
        assert!(cache.update(&mut geometry, &terminal.frame).unwrap());
        assert_eq!(cache.changed, [0]);
        assert!(cache.budget_retry);
        geometry.atlas.begin_draw(1);
        assert!(cache.update(&mut geometry, &terminal.frame).unwrap());
        assert_eq!(cache.changed, [1]);
    }

    #[test]
    fn dense_procedural_cells_submit_one_quad_per_opaque_cell() {
        let mut geometry = Geometry::new().unwrap();
        let row: Vec<_> = "┏▓⣿⠀".chars().map(|c| CellData {
            symbol: c.into(), ..CellData::default()
        }).collect();
        geometry.foreground(&row, 1, None).unwrap();
        assert_eq!(geometry.vertices.len(), 4 * QUAD);
        assert_eq!(geometry.atlas.uploads.len(), 5); // Four tiles and the white texel.
        geometry.vertices.clear();
        geometry.foreground(&row, 1, None).unwrap();
        assert_eq!(geometry.vertices.len(), 4 * QUAD);
        assert_eq!(geometry.atlas.uploads.len(), 5);
    }

    #[test]
    fn partial_upload_preserves_the_image_pass_between_terminal_layers() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        terminal.consume(b"\x1b[?25l\x1b[41mAAA\x1b[0m\x1b[2;1HBBBB");
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        fixture.compare(&mut geometry, &terminal.frame);
        let passes_before = fixture.vbo.draw_passes();
        let split = fixture.vbo.split;
        assert!(split > 0 && split < fixture.gpu.len());
        let background = fixture.gpu[..split].to_vec();
        terminal.consume(b"\x1b[2;1HZ");
        terminal.snapshot().unwrap();
        assert!(!fixture.compare(&mut geometry, &terminal.frame));
        assert_eq!(fixture.vbo.split, split);
        assert_eq!(&fixture.gpu[..split], background);
        assert!(!fixture.vbo.writes.is_empty());
        assert!(fixture.vbo.writes.iter().all(|range| range.start >= split));

        // Record the plan actually dispatched by redraw, including the
        // z predicate used by draw_graphics. The counts include rounded-up
        // slots (three background quads, then three plus four text quads).
        use DrawPass::{Graphics, Terminal as Text};
        use GraphicsLayer::{Above, BelowBackground, Between};
        let expected = [Graphics(BelowBackground), Text { first: 0, count: 24 }, Graphics(Between),
            Text { first: 24, count: 48 }, Graphics(Above)];
        assert_eq!(passes_before, expected);
        let passes = fixture.vbo.draw_passes();
        assert_eq!(passes, expected);
        let mut quad_vertices = Vec::new();
        quad(&mut quad_vertices, [0.0, 0.0, 32.0, 74.0], [0.0, 0.0, 1.0, 1.0], [1.0; 4]);
        let image_z = [-1073741825, -1073741824, -1, 0];
        let mut image_calls = Vec::new();
        for (pass, draw) in passes.into_iter().enumerate() {
            if let Graphics(layer) = draw {
                for z in image_z.into_iter().filter(|&z| layer.contains(z)) {
                    image_calls.push((pass, z, vertex_count(quad_vertices.len())));
                }
            }
        }
        assert_eq!(image_calls, [(0, -1073741825, 6), (2, -1073741824, 6), (2, -1, 6), (4, 0, 6)]);
    }

    #[test]
    fn region_scroll_alternate_screen_and_erase_match_full_rebuild() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        let row_heads = |frame: &Frame| -> String {
            frame.cells.chunks_exact(usize::from(frame.width))
                .map(|row| row[0].symbol.chars().next().unwrap_or(' ')).collect()
        };
        for (input, heads, full) in [
            ("\x1b[?25lP\r\nQ\r\nR\r\nS\r\nT\r\nU", "PQRSTU", true),
            ("\x1b[2;4r\x1b[1S", "PRS TU", false),
            ("\x1b[?1049h\x1b[1;1HALT", "A     ", true),
            ("\x1b[?1049l", "PRS TU", true),
            ("\x1b[2J", "      ", true),
        ] {
            terminal.consume(input.as_bytes());
            terminal.snapshot().unwrap();
            assert_eq!(row_heads(&terminal.frame), heads, "{input:?}");
            fixture.compare(&mut geometry, &terminal.frame);
            assert_eq!(fixture.cache.full, full, "{input:?}");
        }
        assert!(fixture.gpu.iter().all(|&v| v == 0.0));
    }

    #[test]
    fn partial_row_growth_repacks_without_rebuilding_other_rows() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        terminal.consume(b"\x1b[?25lA\x1b[2;1HZ\x1b[1;2H");
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        let old_slot = &fixture.vbo.slots[1][1];
        let (old_start, old_used) = (old_slot.start, old_slot.used);
        let unchanged = fixture.gpu[old_start..old_start + old_used].to_vec();
        terminal.consume(b"BC");
        terminal.snapshot().unwrap();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert!(!fixture.cache.full);
        assert!(!fixture.cache.changed.contains(&1));
        let moved = &fixture.vbo.slots[1][1];
        assert!(moved.start > old_start);
        assert_eq!(&fixture.gpu[moved.start..moved.start + moved.used], unchanged);
        assert!(fixture.vbo.writes.is_empty());
    }

    #[test]
    fn slot_capacity_rounds_up_when_the_mesh_ends_in_a_triangle() {
        let mut cache = RowCache { dimensions: (1, 1), changed: vec![0], ..RowCache::default() };
        let used = QUAD + 3 * FLOATS_PER_VERTEX;
        cache.rows.push(RowMesh { layers: [vec![1.0; used], vec![2.0; QUAD]], ..RowMesh::default() });
        let mut vbo = VboLayout::default();
        assert!(vbo.update(&cache).unwrap());
        assert_eq!(vbo.split, 2 * QUAD);
        assert_eq!(&vbo.data[..used], vec![1.0; used]);
        assert!(vbo.data[used..vbo.split].iter().all(|&v| v == 0.0));
        assert_eq!(&vbo.data[vbo.split..], vec![2.0; QUAD]);
    }

    #[test]
    fn atlas_reset_rebuilds_rows_even_without_new_terminal_input() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        terminal.consume(b"first\r\nsecond");
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert!(!fixture.cache.update(&mut geometry, &terminal.frame).unwrap());
        geometry.atlas.reset_for_zoom();
        assert_ne!(fixture.cache.atlas_generation, geometry.atlas.generation);
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert_eq!(fixture.cache.changed, (0..6).collect::<Vec<_>>());
        assert_eq!(fixture.cache.atlas_generation, geometry.atlas.generation);
        assert!(!fixture.cache.update(&mut geometry, &terminal.frame).unwrap());
    }

    #[test]
    fn hollow_cursor_slot_is_drawn_last_and_cleared_when_hidden() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        terminal.consume(b"\x1b[?25hAA\x1b[1;1H");
        terminal.snapshot().unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert_eq!(fixture.cache.block, Some((0, 0)));
        assert!(fixture.cache.cursor.is_empty());

        // The terminal can supply a hollow visual style; DECSCUSR cannot
        // request it directly. Exercise the renderer with that frame value.
        terminal.frame.cursor.as_mut().unwrap().shape = 7;
        terminal.frame.revision += 1;
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert_eq!(fixture.cache.block, None);
        assert_eq!(fixture.cache.changed, [0]);
        let cursor = fixture.vbo.slots[1].last().unwrap();
        let start = cursor.start;
        assert_eq!(cursor.used, 4 * QUAD);
        assert_eq!(start + cursor.capacity, fixture.gpu.len());
        assert_eq!(&fixture.gpu[start..start + cursor.used], fixture.cache.cursor);

        terminal.consume(b"\x1b[?25l");
        terminal.snapshot().unwrap();
        assert!(!fixture.compare(&mut geometry, &terminal.frame));
        assert!(fixture.cache.cursor.is_empty());
        assert_eq!(fixture.vbo.slots[1].last().unwrap().used, 0);
        assert!(fixture.gpu[start..].iter().all(|&v| v == 0.0));
        assert!(fixture.vbo.writes.contains(&(start..start + 4 * QUAD)));
    }

    #[test]
    fn partial_upload_matches_uncached_vertices_after_terminal_updates() {
        let mut terminal = Terminal::new(0).unwrap();
        terminal.resize(16, 6, 16, 37).unwrap();
        let mut geometry = Geometry::new().unwrap();
        let mut fixture = Fixture::default();
        terminal.consume(b"\x1b[?25l\x1b[41;4mAAAA\x1b[0m\x1b[2;1HBBBB\x1b[4;1HDDDD");
        terminal.snapshot().unwrap();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert!(!fixture.cache.update(&mut geometry, &terminal.frame).unwrap());

        terminal.consume(b"\x1b[2;1HZ");
        terminal.text_grid().unwrap(); // A selection begins by taking a snapshot.
        terminal.consume(b"\x1b[4;1HW");
        terminal.snapshot().unwrap();
        assert!(!fixture.compare(&mut geometry, &terminal.frame));
        assert_eq!(fixture.cache.changed, vec![1, 3]);
        assert!(!fixture.vbo.writes.is_empty());

        for (input, rows) in [("\x1b[2;1H\x1b[?25h", &[1][..]), ("\x1b[4;1H", &[1, 3]),
            ("\x1b[?25l", &[3])] {
            terminal.consume(input.as_bytes());
            terminal.snapshot().unwrap();
            fixture.compare(&mut geometry, &terminal.frame);
            assert!(rows.iter().all(|row| fixture.cache.changed.contains(row)));
            assert!(!fixture.cache.full);
        }

        // A narrower row must erase old vertices without overwriting other rows.
        terminal.consume(b"\x1b[2;1H\x1b[2K");
        terminal.snapshot().unwrap();
        assert!(!fixture.compare(&mut geometry, &terminal.frame));
        assert!(fixture.cache.changed.contains(&1));
        assert!(!fixture.vbo.writes.is_empty());

        for input in ["\x1b[3;1H한👍🏽", "\x1b[3;16H글", "\x1b[6;1H\nnext\nend", "\x1b]11;#123456\x07"] {
            terminal.consume(input.as_bytes());
            terminal.snapshot().unwrap();
            fixture.compare(&mut geometry, &terminal.frame);
            if !input.contains('👍') { assert!(fixture.cache.full, "{input:?}"); }
        }
        for delta in [-1, 1] {
            terminal.scroll(delta);
            terminal.snapshot().unwrap();
            assert!(fixture.compare(&mut geometry, &terminal.frame));
            assert!(fixture.cache.full);
        }
        terminal.resize(12, 5, 14, 32).unwrap();
        terminal.snapshot().unwrap();
        geometry.font_size = 28.0;
        geometry.atlas.reset_for_zoom();
        assert!(fixture.compare(&mut geometry, &terminal.frame));
        assert!(fixture.cache.full);
        // As on EGL context recreation, a new atlas and empty slots must work
        // with no new terminal input.
        assert!(Fixture::default().compare(&mut Geometry::new().unwrap(), &terminal.frame));
    }
}
