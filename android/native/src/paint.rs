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

pub struct Upload {
    pub rect: [usize; 4],
    pub pixels: Vec<u8>,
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
            scale: ScaleContext::new(), uploads: Vec::new(), size: INITIAL_ATLAS_SIZE, generation: 0,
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
        self.uploads.push(Upload { rect: [0, 0, 1, 1], pixels: vec![255; 4] });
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
        let [x, y] = loop {
            if let Some(position) = self.shelves.iter_mut().find_map(|shelf| shelf.place(w, h)) { break position; }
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
        let mut data = vec![0; w * h * 4];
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
        self.uploads.push(Upload { rect: [x, y, w, h], pixels: data });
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
        let first = &atlas.uploads[1].pixels;
        let second = &atlas.uploads[2].pixels;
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
                atlas.uploads.clear();
                atlas.insert(64, 64, 0.0, 64.0, false, false, &ink).unwrap();
                assert_eq!(atlas.uploads.len(), 1);
                assert_eq!(atlas.uploads[0].pixels.len(), 66 * 66 * 4);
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
}
