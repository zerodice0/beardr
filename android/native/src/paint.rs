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

pub struct Atlas {
    glyphs: HashMap<(usize, u16, u32), Glyph>,
    color_glyphs: HashMap<(usize, u32), HashMap<String, Glyph>>,
    scale: ScaleContext,
    pub pixels: Vec<u8>,
    pub dirty_rect: Option<[usize; 4]>,
    pub size: usize,
    pub generation: u64,
    x: usize,
    y: usize,
    row_height: usize,
}

impl Atlas {
    pub fn new() -> Self {
        let mut result = Self { glyphs: HashMap::new(), color_glyphs: HashMap::new(), scale: ScaleContext::new(),
            pixels: Vec::new(), dirty_rect: None, size: INITIAL_ATLAS_SIZE, generation: 0,
            x: 2, y: 2, row_height: 0 };
        result.clear();
        result
    }
    fn clear(&mut self) {
        self.glyphs.clear();
        self.color_glyphs.clear();
        self.pixels.resize(self.size * self.size * 4, 0);
        self.pixels.fill(0);
        self.pixels[..4].fill(255);
        self.x = 2; self.y = 2; self.row_height = 0;
        self.generation += 1;
        self.dirty_rect = Some([0, 0, self.size, self.size]);
    }
    pub fn reset_for_zoom(&mut self) { self.size = INITIAL_ATLAS_SIZE; self.clear(); }
    pub fn glyph(&mut self, fonts: &Fonts, face: usize, id: u16, size: f32) -> Result<Glyph, String> {
        let key = (face, id, size.to_bits());
        if let Some(glyph) = self.glyphs.get(&key) { return Ok(*glyph); }
        let mut scaler = self.scale.builder(fonts.font(face)).size(size).hint(true).build();
        let image = Render::new(&[Source::ColorOutline(0), Source::ColorBitmap(StrikeWith::BestFit), Source::Outline])
            .format(swash::zeno::Format::Alpha).render(&mut scaler, id);
        let Some(image) = image else {
            return Ok(Glyph { uv: [0.0; 4], width: 0.0, height: 0.0, left: 0.0, top: 0.0, color: false });
        };
        let glyph = self.insert(image.placement.width as usize, image.placement.height as usize,
            image.placement.left as f32, image.placement.top as f32, image.content == Content::Color, &image.data)?;
        self.glyphs.insert(key, glyph);
        Ok(glyph)
    }
    #[cfg(target_os = "android")]
    pub fn color_grapheme(&mut self, fonts: &Fonts, face: usize, text: &str, size: f32) -> Result<Glyph, String> {
        let key = (face, size.to_bits());
        if let Some(glyph) = self.color_glyphs.get(&key).and_then(|cache| cache.get(text)) { return Ok(*glyph); }
        let (path, index) = fonts.color_source(face).ok_or("missing color font source")?;
        let image = crate::color_font::rasterize(path, index, text, size)?;
        let glyph = self.insert(image.width, image.height, image.left, image.top, true, &image.pixels)?;
        self.color_glyphs.entry(key).or_default().insert(text.to_owned(), glyph);
        Ok(glyph)
    }
    fn insert(&mut self, width: usize, height: usize, left: f32, top: f32, colored: bool, pixels: &[u8]) -> Result<Glyph, String> {
        if width + 4 >= MAX_ATLAS_SIZE || height + 4 >= MAX_ATLAS_SIZE { return Err("glyph exceeds atlas dimensions".into()); }
        if self.x + width + 1 >= self.size { self.x = 2; self.y += self.row_height + 1; self.row_height = 0; }
        if self.y + height + 1 >= self.size {
            // Grow first. At the cap evict the old working set. Renderer restarts
            // vertex generation before upload, so no UV can refer to evicted ink.
            self.size = (self.size * 2).min(MAX_ATLAS_SIZE);
            self.clear();
        }
        for y in 0..height { for x in 0..width {
            let dest = ((self.y + y) * self.size + self.x + x) * 4;
            let source = y * width + x;
            if colored {
                self.pixels[dest..dest + 4].copy_from_slice(&pixels[source * 4..source * 4 + 4]);
            } else {
                self.pixels[dest..dest + 3].fill(255);
                self.pixels[dest + 3] = pixels[source];
            }
        }}
        let glyph = Glyph {
            uv: [self.x as f32 / self.size as f32, self.y as f32 / self.size as f32,
                (self.x + width) as f32 / self.size as f32, (self.y + height) as f32 / self.size as f32],
            width: width as f32, height: height as f32,
            left, top, color: colored,
        };
        self.dirty_rect = Some(match self.dirty_rect {
            Some([left, top, right, bottom]) => [left.min(self.x), top.min(self.y), right.max(self.x + width), bottom.max(self.y + height)],
            None => [self.x, self.y, self.x + width, self.y + height],
        });
        self.x += width + 1; self.row_height = self.row_height.max(height);
        Ok(glyph)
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
    fn atlas_tracks_small_uploads_and_invalidates_uvs_when_growing() {
        let mut atlas = Atlas::new();
        atlas.dirty_rect = None;
        let ink = [255; 64 * 64];
        atlas.insert(64, 64, 0.0, 64.0, false, &ink).unwrap();
        assert_eq!(atlas.dirty_rect, Some([2, 2, 66, 66]));
        let generation = atlas.generation;
        for _ in 0..256 {
            atlas.insert(64, 64, 0.0, 64.0, false, &ink).unwrap();
            if atlas.generation != generation { break; }
        }
        assert!(atlas.generation > generation);
        assert_eq!(atlas.size, INITIAL_ATLAS_SIZE * 2);
        assert_eq!(atlas.dirty_rect, Some([0, 0, atlas.size, atlas.size]));
        atlas.reset_for_zoom();
        assert_eq!(atlas.size, INITIAL_ATLAS_SIZE);
    }

}
