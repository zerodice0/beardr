use crate::fonts::{Fonts, D2CODING_CELL_HEIGHT_FACTOR, D2CODING_CELL_WIDTH_FACTOR};
use crate::terminal::CellData;
use std::collections::HashMap;
use swash::scale::{ScaleContext, Render, Source, StrikeWith, image::Content};

pub const INITIAL_ATLAS_SIZE: usize = 1024;
pub const MAX_ATLAS_SIZE: usize = 4096;

pub fn cell_metrics(font_size: f32) -> [f32; 4] {
    [(font_size * D2CODING_CELL_WIDTH_FACTOR).round_ties_even().max(1.0), (font_size * D2CODING_CELL_HEIGHT_FACTOR).ceil().max(1.0), 0.0, 0.0]
}

// Powerline Extra separators are cell-joining decorations, so their ink fills
// the entire cell (as procedural E0B0..E0B3 does). Other symbol ink keeps its
// original aspect ratio, including when a terminal allocates just one cell.
pub(crate) fn symbol_rect(cell: [f32; 4], ink: [f32; 2], separator: bool) -> [f32; 4] {
    if separator { return cell; }
    let [x, y, w, h] = cell;
    let scale = (w / ink[0]).min(h / ink[1]).min(1.0);
    let (width, height) = (ink[0] * scale, ink[1] * scale);
    [x + (w - width) * 0.5, y + (h - height) * 0.5, width, height]
}

const ANSI: [[u8; 3]; 16] = [
    [24, 27, 34], [224, 108, 117], [152, 195, 121], [229, 192, 123],
    [97, 175, 239], [198, 120, 221], [86, 182, 194], [190, 194, 204],
    [92, 99, 112], [255, 137, 146], [178, 222, 147], [255, 218, 149],
    [126, 199, 255], [224, 149, 247], [113, 209, 220], [239, 242, 247],
];

/// Gen-1 tags are Reset/named=0, indexed=1, RGB=2, not ARGB.
pub fn color(packed: u32, foreground: bool) -> [f32; 4] {
    let default = if foreground { [216, 222, 233] } else { [20, 24, 32] };
    let rgb = match packed >> 24 {
        0 => if (1..=16).contains(&packed) { ANSI[packed as usize - 1] } else { default },
        1 => {
            let index = (packed & 255) as usize;
            match index {
                0..=15 => ANSI[index],
                16..=231 => {
                    let n = index - 16;
                    let level = |v: usize| if v == 0 { 0 } else { 55 + 40 * v as u8 };
                    [level(n / 36), level(n / 6 % 6), level(n % 6)]
                }
                _ => [8 + 10 * (index as u8 - 232); 3],
            }
        }
        2 => [(packed >> 16) as u8, (packed >> 8) as u8, packed as u8],
        _ => default,
    };
    [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0, 1.0]
}

/// Ghostty supplies the actual terminal cell width, including wide tails.
pub fn cell_span(row: &[CellData], x: usize) -> usize {
    usize::from(row[x].span.max(1)).min(row.len() - x)
}

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub uv: [f32; 4],
    pub width: f32,
    pub height: f32,
    pub left: f32,
    pub top: f32,
    pub color: bool,
}

const EMPTY_GLYPH: Glyph = Glyph { uv: [0.0; 4], width: 0.0, height: 0.0, left: 0.0, top: 0.0, color: false };
#[cfg(target_os = "android")]
const RASTER_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

// Shelves are confined to nonoverlapping regions. Growing adds a right strip
// and a bottom strip; neither the allocator nor existing meshes move old ink.
struct Shelf {
    origin: usize,
    right: usize,
    bottom: usize,
    x: usize,
    y: usize,
    height: usize,
}
impl Shelf {
    fn new(x: usize, y: usize, right: usize, bottom: usize) -> Self {
        Self { origin: x, right, bottom, x, y, height: 0 }
    }
    fn place(&mut self, w: usize, h: usize) -> Option<[usize; 2]> {
        let (x, y, height) = if self.x + w > self.right {
            (self.origin, self.y + self.height, 0)
        } else { (self.x, self.y, self.height) };
        if x + w > self.right || y + h > self.bottom { return None; }
        self.x = x + w;
        self.y = y;
        self.height = height.max(h);
        Some([x, y])
    }
}

/// A pending texture rectangle whose RGBA bytes live in `Atlas::staging`
/// starting at `offset`. `shelf` identifies the allocation region so that
/// uploads from one shelf row can later be merged safely.
pub struct Upload {
    pub rect: [usize; 4],
    offset: usize,
    shelf: usize,
}

/// Pending-upload bytes kept between draws. A burst of new glyphs may grow the
/// staging buffers beyond this; they shrink back once the burst is uploaded.
const STAGING_RETAIN: usize = 1 << 20;
/// Merged rectangles may not exceed this multiple of the glyph area they
/// cover, which bounds the zero padding added below shorter glyphs.
const MERGE_AREA_FACTOR: usize = 2;
const NO_SHELF: usize = usize::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UploadStats {
    pub calls: usize,
    pub bytes: usize,
}

#[derive(Default)]
pub struct Deferred {
    pub budget: bool,
    queue: bool,
    jobs: Vec<u64>,
}
impl Deferred {
    pub fn clear(&mut self) { self.budget = false; self.queue = false; self.jobs.clear(); }
    pub fn pending(&self) -> bool { self.budget || self.queue || !self.jobs.is_empty() }
    pub fn ready(&self, atlas: &Atlas) -> bool {
        (self.budget && atlas.bitmap_available()) ||
            (self.queue && atlas.queue_ready && !atlas.queue_full) ||
            self.jobs.iter().any(|id| atlas.color_ready.binary_search(id).is_ok())
    }
}

pub struct Atlas {
    glyphs: HashMap<(usize, u16, u32), Glyph>,
    masks: HashMap<(char, usize, usize, u8), Glyph>,
    #[cfg(target_os = "android")]
    colors: crate::color_font::Cache,
    scale: ScaleContext,
    pub uploads: Vec<Upload>,
    staging: Vec<u8>,
    merged: Vec<u8>,
    pub size: usize,
    pub generation: u64,
    shelves: Vec<Shelf>,
    pub deferred: Deferred,
    color_ready: Vec<u64>,
    queue_ready: bool,
    queue_full: bool,
    new_bitmaps: usize,
    bitmap_limit: usize,
    #[cfg(target_os = "android")]
    raster_time: std::time::Duration,
}

impl Atlas {
    pub fn new() -> Self {
        let mut result = Self { glyphs: HashMap::new(), masks: HashMap::new(),
            #[cfg(target_os = "android")]
            colors: crate::color_font::Cache::default(),
            scale: ScaleContext::new(), uploads: Vec::new(), staging: Vec::new(), merged: Vec::new(), size: INITIAL_ATLAS_SIZE, generation: 0,
            shelves: Vec::new(), deferred: Deferred::default(), color_ready: Vec::new(),
            queue_ready: false, queue_full: false, new_bitmaps: 0, bitmap_limit: usize::MAX,
            #[cfg(target_os = "android")]
            raster_time: std::time::Duration::ZERO };
        result.clear();
        result
    }
    fn clear(&mut self) {
        self.glyphs.clear();
        self.masks.clear();
        #[cfg(target_os = "android")]
        self.colors.reset();
        self.shelves.clear();
        self.shelves.push(Shelf::new(0, 1, self.size, self.size));
        self.generation += 1;
        self.uploads.clear();
        self.staging.clear();
        self.uploads.push(Upload { rect: [0, 0, 1, 1], offset: 0, shelf: NO_SHELF });
        self.staging.extend_from_slice(&[255; 4]);
    }
    /// RGBA bytes of one pending upload.
    pub fn pixels(&self, upload: &Upload) -> &[u8] {
        &self.staging[upload.offset..upload.offset + upload.rect[2] * upload.rect[3] * 4]
    }
    /// Hands every pending upload to `submit` as `(rect, rgba)` and empties the
    /// queue. Uploads that touch edge to edge in one shelf row are submitted as
    /// one rectangle. Texels below a shorter member lie inside the same row, so
    /// no other glyph owns them; they are zero, like the gutters.
    pub fn upload_batches(&mut self, mut submit: impl FnMut([usize; 4], &[u8])) -> UploadStats {
        // Rectangles never overlap within a generation, so order is free.
        self.uploads.sort_unstable_by_key(|u| (u.shelf, u.rect[1], u.rect[0]));
        let mut merged = std::mem::take(&mut self.merged);
        let mut stats = UploadStats::default();
        let mut first = 0;
        while first < self.uploads.len() {
            let head = &self.uploads[first];
            let [x0, y0, mut w, mut h] = head.rect;
            let mut covered = w * h;
            let mut end = first + 1;
            while let Some(next) = self.uploads.get(end) {
                let [x, y, nw, nh] = next.rect;
                let (width, height, area) = (w + nw, h.max(nh), covered + nw * nh);
                if next.shelf != head.shelf || head.shelf == NO_SHELF || y != y0 || x != x0 + w
                    || width * height > area * MERGE_AREA_FACTOR { break; }
                (w, h, covered) = (width, height, area);
                end += 1;
            }
            if end == first + 1 {
                submit(head.rect, &self.staging[head.offset..head.offset + w * h * 4]);
            } else {
                merged.clear();
                merged.resize(w * h * 4, 0);
                for member in &self.uploads[first..end] {
                    let [x, _, mw, mh] = member.rect;
                    for row in 0..mh {
                        let src = member.offset + row * mw * 4;
                        let dst = (row * w + x - x0) * 4;
                        merged[dst..dst + mw * 4].copy_from_slice(&self.staging[src..src + mw * 4]);
                    }
                }
                submit([x0, y0, w, h], &merged);
            }
            stats.calls += 1;
            stats.bytes += w * h * 4;
            first = end;
        }
        self.uploads.clear();
        self.staging.clear();
        self.staging.shrink_to(STAGING_RETAIN);
        merged.clear();
        merged.shrink_to(STAGING_RETAIN);
        self.merged = merged;
        stats
    }
    pub fn reset_for_zoom(&mut self) { self.size = INITIAL_ATLAS_SIZE; self.clear(); }
    pub fn begin_draw(&mut self, bitmap_limit: usize) {
        self.new_bitmaps = 0;
        self.bitmap_limit = bitmap_limit;
        self.color_ready.clear();
        self.queue_ready = false;
        self.queue_full = false;
        #[cfg(target_os = "android")]
        { self.raster_time = std::time::Duration::ZERO; }
    }
    fn bitmap_available(&self) -> bool {
        #[cfg(target_os = "android")]
        let slow = self.raster_time >= RASTER_BUDGET;
        #[cfg(not(target_os = "android"))]
        let slow = false;
        !slow && self.new_bitmaps < self.bitmap_limit
    }
    fn admit(&mut self) -> bool {
        if !self.bitmap_available() {
            self.deferred.budget = true;
            return false;
        }
        self.new_bitmaps += 1;
        true
    }
    pub fn glyph(&mut self, fonts: &Fonts, face: usize, id: u16, size: f32) -> Result<Option<Glyph>, String> {
        let key = (face, id, size.to_bits());
        if let Some(glyph) = self.glyphs.get(&key) { return Ok(Some(*glyph)); }
        if !self.admit() { return Ok(None); }
        #[cfg(target_os = "android")]
        let start = std::time::Instant::now();
        let mut scaler = self.scale.builder(fonts.font(face)).size(size).hint(true).build();
        let image = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
            .format(swash::zeno::Format::Alpha).render(&mut scaler, id);
        let glyph = match image {
            Some(image) => self.insert(image.placement.width as usize, image.placement.height as usize,
                image.placement.left as f32, image.placement.top as f32, image.content == Content::Color, false, &image.data)?,
            None => EMPTY_GLYPH,
        };
        #[cfg(target_os = "android")]
        { self.raster_time += start.elapsed(); }
        self.glyphs.insert(key, glyph);
        Ok(Some(glyph))
    }
    #[cfg(target_os = "android")]
    pub fn set_color_wake(&mut self, wake: crate::color_font::Wake) { self.colors.set_wake(wake); }
    #[cfg(target_os = "android")]
    pub fn drain_colors(&mut self) -> Result<(), String> {
        self.queue_ready = self.colors.take_queue_wake();
        // The per-renderer in-flight limit and bitmap limit both cap how
        // many completed bitmaps a draw can receive.
        for _ in 0..self.bitmap_limit {
            let Some((epoch, id, key, image)) = self.colors.next() else { break; };
            self.queue_ready = true;
            if !self.colors.is_active(epoch) { continue; }
            let glyph = match image {
                Ok(image) => Some(self.insert(image.width, image.height, image.left, image.top, true, false, &image.pixels)?),
                Err(_) => None,
            };
            // Inserting at the size cap can evict the atlas and expire the job.
            if self.colors.is_active(epoch) { self.colors.finish(key, glyph); }
            self.new_bitmaps += 1;
            self.color_ready.push(id);
        }
        self.color_ready.sort_unstable();
        Ok(())
    }
    #[cfg(target_os = "android")]
    pub fn color_grapheme(&mut self, fonts: &Fonts, face: usize, text: &str, size: f32) -> crate::color_font::Lookup {
        let result = self.colors.lookup(fonts, face, text, size);
        use crate::color_font::Lookup;
        match result {
            Lookup::Busy => { self.deferred.queue = true; self.queue_full = true; }
            Lookup::Pending(id) => self.deferred.jobs.push(id),
            _ => {}
        }
        result
    }
    pub fn mask(&mut self, c: char, rect: [f32; 4]) -> Result<Option<Glyph>, String> {
        let [x, y, w, h] = rect;
        let w = w as usize;
        let h = h as usize;
        let phase = if matches!(c, '\u{2591}'..='\u{2593}') { (x as usize & 1) as u8 | (((y as usize & 1) as u8) << 1) } else { 0 };
        let key = (c, w, h, phase);
        if let Some(glyph) = self.masks.get(&key) { return Ok(Some(*glyph)); }
        if !self.admit() { return Ok(None); }
        #[cfg(target_os = "android")]
        let start = std::time::Instant::now();
        let glyph = if c == '\u{2800}' { EMPTY_GLYPH } else {
            let pixels = crate::procedural::mask(c, w, h, phase);
            self.insert(w, h, 0.0, 0.0, false, true, &pixels)?
        };
        #[cfg(target_os = "android")]
        { self.raster_time += start.elapsed(); }
        self.masks.insert(key, glyph);
        Ok(Some(glyph))
    }
    fn insert(&mut self, width: usize, height: usize, left: f32, top: f32, colored: bool, extend_edges: bool, pixels: &[u8]) -> Result<Glyph, String> {
        if width == 0 || height == 0 { return Ok(EMPTY_GLYPH); }
        let (w, h) = (width + 2, height + 2);
        if w > MAX_ATLAS_SIZE || h >= MAX_ATLAS_SIZE { return Err("glyph exceeds atlas dimensions".into()); }
        let ([x, y], shelf) = loop {
            if let Some(found) = self.shelves.iter_mut().enumerate().find_map(|(i, shelf)| shelf.place(w, h).map(|p| (p, i))) { break found; }
            if self.size == MAX_ATLAS_SIZE {
                self.clear();
            } else {
                let old = self.size;
                self.size *= 2;
                self.shelves.push(Shelf::new(old, 0, self.size, old));
                self.shelves.push(Shelf::new(0, old, self.size, self.size));
            }
        };
        // Upload a one-texel gutter as well. With no CPU mirror the area
        // outside an upload is undefined and must never be sampled.
        let offset = self.staging.len();
        self.staging.resize(offset + w * h * 4, 0);
        let data = &mut self.staging[offset..];
        for row in 0..h {
            if !extend_edges && (row == 0 || row == h - 1) { continue; }
            let sy = row.saturating_sub(1).min(height - 1);
            for col in 0..w {
                if !extend_edges && (col == 0 || col == w - 1) { continue; }
                let sx = col.saturating_sub(1).min(width - 1);
                let src = sy * width + sx;
                let dst = (row * w + col) * 4;
                let rgba = if colored { pixels[src * 4..src * 4 + 4].try_into().unwrap() }
                    else { [255, 255, 255, pixels[src]] };
                data[dst..dst + 4].copy_from_slice(&rgba);
            }
        }
        self.uploads.push(Upload { rect: [x, y, w, h], offset, shelf });
        Ok(Glyph { uv: [(x + 1) as f32, (y + 1) as f32, (x + 1 + width) as f32, (y + 1 + height) as f32],
            width: width as f32, height: height as f32, left, top, color: colored })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagged_palette_is_not_argb() {
        assert_eq!(color(0x02ff8000, true), [1.0, 128.0 / 255.0, 0.0, 1.0]);
        assert_eq!(color(0x01000010, true), [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(color(0x010000ff, true), [238.0 / 255.0, 238.0 / 255.0, 238.0 / 255.0, 1.0]);
        assert_eq!(color(2, true), color(0x01000001, true));
        assert_ne!(color(0, true), color(0, false));
    }

    #[test]
    fn wide_continuation_is_not_drawn_twice() {
        let cell = |symbol: &str, span, skip| CellData {
            symbol: symbol.into(), span, skip, ..CellData::default()
        };
        for symbol in ["界", "한", "😀", "👨‍👩‍👧", "🇰🇷", "❤️"] {
            let row = [cell(symbol, 2, false), cell("", 0, true), cell("A", 1, false)];
            assert_eq!(cell_span(&row, 0), 2, "{symbol:?}");
            assert!(row[1].skip);
            assert_eq!(cell_span(&row, 2), 1);
        }
        assert_eq!(cell_span(&[cell("e\u{301}", 1, false), cell(" ", 1, false)], 0), 1);
        assert_eq!(cell_span(&[cell("한", 2, false)], 0), 1);
    }

    #[test]
    fn half_pixel_cell_width_matches_android_ties_even() {
        assert_eq!(cell_metrics(45.0)[0], 22.0);
        assert_eq!(cell_metrics(81.0)[0], 40.0);
        assert_eq!(cell_metrics(31.5), [16.0, 37.0, 0.0, 0.0]);
    }

    #[test]
    fn symbol_quads_preserve_aspect_and_powerline_extra_joins_cell_edges() {
        for size in [12.0, 18.0] {
            let [cw, ch, ..] = cell_metrics(size);
            let cell = [cw * 3.0, ch * 2.0, cw, ch];
            for ink in [[size, size], [size * 0.8, size * 1.2]] {
                // This rectangle is consumed verbatim by the GLES quad writer.
                let [x, y, width, height] = symbol_rect(cell, ink, false);
                assert!((width / height - ink[0] / ink[1]).abs() < 0.00001);
                assert!(width <= cw && height <= ch);
                assert!((x + width * 0.5 - (cell[0] + cw * 0.5)).abs() < 0.00001);
                assert!((y + height * 0.5 - (cell[1] + ch * 0.5)).abs() < 0.00001);
            }
            assert_eq!(symbol_rect(cell, [size, size], true), cell);
        }
    }

    #[test]
    fn procedural_atlas_gutter_preserves_cell_edges_and_shade_phase() {
        let mut atlas = Atlas::new();
        let left = atlas.mask('▒', [0.0, 0.0, 15.0, 17.0]).unwrap().unwrap();
        let right = atlas.mask('▒', [15.0, 0.0, 15.0, 17.0]).unwrap().unwrap();
        assert_ne!(left.uv, right.uv);
        let first = atlas.pixels(&atlas.uploads[1]);
        let second = atlas.pixels(&atlas.uploads[2]);
        let alpha = |data: &[u8], x: usize, y: usize| -> u8 { data[(y * 17 + x) * 4 + 3] };
        assert_ne!(alpha(first, 15, 3), alpha(second, 1, 3));
        assert_eq!(alpha(first, 15, 3), alpha(first, 16, 3));
        assert_eq!(alpha(second, 0, 3), alpha(second, 1, 3));
    }

    #[test]
    fn atlas_growth_keeps_old_coordinates_and_uploads_only_new_ink() {
        let mut atlas = Atlas::new();
        let generation = atlas.generation;
        let ink = vec![255; 64 * 64];
        let first = atlas.insert(64, 64, 0.0, 64.0, false, false, &ink).unwrap();
        atlas.glyphs.insert((0, 1, 0), first);
        let mut occupied = vec![atlas.uploads[0].rect, atlas.uploads[1].rect];
        let mut count = 0;
        for expected in [INITIAL_ATLAS_SIZE * 2, MAX_ATLAS_SIZE] {
            while atlas.size < expected {
                atlas.upload_batches(|_, _| {});
                atlas.insert(64, 64, 0.0, 64.0, false, false, &ink).unwrap();
                assert_eq!(atlas.uploads.len(), 1);
                assert_eq!(atlas.pixels(&atlas.uploads[0]).len(), 66 * 66 * 4);
                let [x, y, w, h] = atlas.uploads[0].rect;
                assert!(occupied.iter().all(|&[ox, oy, ow, oh]| x >= ox + ow || x + w <= ox || y >= oy + oh || y + h <= oy));
                occupied.push([x, y, w, h]);
                count += 1;
                assert!(count < 4096);
            }
            assert_eq!(atlas.generation, generation);
            assert_eq!(atlas.glyphs[&(0, 1, 0)].uv, first.uv);
        }
        atlas.reset_for_zoom();
        assert_eq!(atlas.size, INITIAL_ATLAS_SIZE);
        assert!(atlas.glyphs.is_empty());
        assert_eq!(atlas.uploads[0].rect, [0, 0, 1, 1]);
    }

    fn ink(width: usize, height: usize, seed: usize) -> Vec<u8> {
        (0..width * height).map(|i| (seed * 31 + i * 7) as u8 | 1).collect()
    }

    #[test]
    fn merged_uploads_write_the_same_texels_as_per_glyph_uploads() {
        const SIDE: usize = 2048;
        let mut atlas = Atlas::new();
        let mut state = 12345usize;
        let mut next = |n: usize| { state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (state >> 33) % n };
        let mut mirror = vec![0xAB_u8; SIDE * SIDE * 4];
        let mut expected: Vec<([usize; 4], Vec<u8>)> = Vec::new();
        let (mut calls, mut glyph_uploads, mut merged_bytes, mut glyph_bytes) = (0, 0, 0, 0);
        for round in 0..8 {
            for n in 0..250 {
                let (w, h) = (6 + next(20), 8 + next(32));
                let (colored, edges) = (n % 5 == 0, n % 7 == 0);
                let src = ink(w, h, round * 250 + n);
                let rgba: Vec<u8> = if colored { src.iter().flat_map(|&v| [v, v ^ 0x55, v ^ 0xaa, 255]).collect() } else { src };
                atlas.insert(w, h, 0.0, 0.0, colored, edges, &rgba).unwrap();
            }
            assert!(atlas.size <= SIDE);
            // The reference is the per-glyph upload of the pre-merge bytes.
            let pending: Vec<_> = atlas.uploads.iter().map(|u| (u.rect, atlas.pixels(u).to_vec())).collect();
            glyph_uploads += pending.len();
            glyph_bytes += pending.iter().map(|(_, p)| p.len()).sum::<usize>();
            expected.extend(pending);
            let stats = atlas.upload_batches(|[x, y, w, h], pixels| {
                assert_eq!(pixels.len(), w * h * 4);
                for row in 0..h {
                    let dst = ((y + row) * SIDE + x) * 4;
                    mirror[dst..dst + w * 4].copy_from_slice(&pixels[row * w * 4..(row + 1) * w * 4]);
                }
            });
            calls += stats.calls;
            merged_bytes += stats.bytes;
            assert!(atlas.uploads.is_empty());
            // Earlier rounds must survive padding written by later batches.
            for ([x, y, w, h], pixels) in &expected {
                for row in 0..*h {
                    let at = ((y + row) * SIDE + x) * 4;
                    assert_eq!(&mirror[at..at + w * 4], &pixels[row * w * 4..(row + 1) * w * 4], "rect {x},{y},{w},{h}");
                }
            }
        }
        assert_eq!(atlas.generation, 1);
        assert!(calls * 3 < glyph_uploads, "{calls} calls for {glyph_uploads} glyph uploads");
        assert!(merged_bytes <= glyph_bytes * MERGE_AREA_FACTOR, "{merged_bytes} bytes vs {glyph_bytes}");
    }

    #[test]
    fn uploads_merge_only_adjacent_rectangles_of_the_same_row() {
        let mut atlas = Atlas::new();
        let a = ink(10, 10, 1);
        atlas.insert(10, 10, 0.0, 0.0, false, false, &a).unwrap();
        atlas.insert(10, 10, 0.0, 0.0, false, false, &a).unwrap();
        let tall = ink(10, 400, 2);
        atlas.insert(10, 400, 0.0, 0.0, false, false, &tall).unwrap();
        let mut rects = Vec::new();
        let stats = atlas.upload_batches(|rect, pixels| { assert_eq!(pixels.len(), rect[2] * rect[3] * 4); rects.push(rect); });
        // Two equal glyphs merge, a tall glyph stays alone because padding
        // would exceed the area limit, and the white texel is never merged.
        assert_eq!(rects, [[0, 1, 24, 12], [24, 1, 12, 402], [0, 0, 1, 1]]);
        assert_eq!(stats.calls, 3);
        assert_eq!(stats.bytes, (1 + 24 * 12 + 12 * 402) * 4);
    }

    #[test]
    fn staging_capacity_is_reused_but_trimmed_after_a_large_burst() {
        let mut atlas = Atlas::new();
        let small = ink(8, 8, 3);
        atlas.insert(8, 8, 0.0, 0.0, false, false, &small).unwrap();
        atlas.upload_batches(|_, _| {});
        let capacity = atlas.staging.capacity();
        assert!(capacity > 0);
        atlas.insert(8, 8, 0.0, 0.0, false, false, &small).unwrap();
        assert_eq!(atlas.staging.capacity(), capacity);
        atlas.upload_batches(|_, _| {});
        let big = ink(1000, 1000, 4);
        atlas.insert(1000, 1000, 0.0, 0.0, false, false, &big).unwrap();
        assert!(atlas.staging.capacity() > STAGING_RETAIN);
        atlas.upload_batches(|_, _| {});
        assert!(atlas.staging.capacity() <= STAGING_RETAIN);
        assert!(atlas.uploads.is_empty() && atlas.staging.is_empty());
    }

    #[test]
    fn clearing_the_atlas_restarts_staging_with_the_white_texel() {
        let mut atlas = Atlas::new();
        atlas.insert(8, 8, 0.0, 0.0, false, false, &ink(8, 8, 5)).unwrap();
        atlas.reset_for_zoom();
        assert_eq!(atlas.uploads.len(), 1);
        assert_eq!(atlas.uploads[0].rect, [0, 0, 1, 1]);
        assert_eq!(atlas.pixels(&atlas.uploads[0]), [255; 4]);
        assert_eq!(atlas.staging.len(), 4);
    }
}
