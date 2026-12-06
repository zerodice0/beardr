//! Grapheme fallback and OpenType shaping; system fonts are never redistributed.
use std::{collections::HashMap, ops::Deref, sync::Arc};
#[cfg(target_os = "android")]
use std::sync::OnceLock;
use swash::{CacheKey, FontRef};

#[path = "nerd_ranges.rs"]
mod nerd_ranges;

pub(crate) const SYMBOLS_FACE: usize = 2;
const SYSTEM_FACES_START: usize = SYMBOLS_FACE + 1;

fn is_variation_selector(c: char) -> bool {
    matches!(c, '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

fn is_private_use(c: char) -> bool {
    // Unicode private-use areas, not Nerd set boundaries.
    matches!(c, '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}')
}

fn in_ranges(c: char, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&(c as u32)))
}

#[derive(Debug, PartialEq, Eq)]
enum NerdRouting { Normal, Symbols, Excluded }

fn nerd_routing(text: &str) -> NerdRouting {
    let mut seen = false;
    let mut included_pua = true;
    for c in text.chars().filter(|&c| !is_variation_selector(c)) {
        seen = true;
        if !is_private_use(c) {
            included_pua = false;
            continue;
        }
        // Explicit included mappings win over overlapping Nerd set ranges.
        let included = in_ranges(c, nerd_ranges::INCLUDED);
        if !included && in_ranges(c, nerd_ranges::EXCLUDED) {
            return NerdRouting::Excluded;
        }
        included_pua &= included;
    }
    if seen && included_pua { NerdRouting::Symbols } else { NerdRouting::Normal }
}

// Original D2Coding 1.4.0: 1000 UPEM, ASCII advance 500, Hangul advance 1000,
// hhea ascent 850, descent -230 and line gap 80, split evenly at the baseline.
pub const D2CODING_CELL_WIDTH_FACTOR: f32 = 0.5;
pub const D2CODING_CELL_HEIGHT_FACTOR: f32 = 1.16;
pub const D2CODING_BASELINE_FACTOR: f32 = 0.89;

enum FontData { Bundled(Vec<u8>), System(memmap2::Mmap) }
impl Deref for FontData {
    type Target = [u8];
    fn deref(&self) -> &[u8] { match self { Self::Bundled(b) => b, Self::System(m) => m } }
}

type BundledFonts = [Arc<FontData>; 3];
const BUNDLED_FONT_NAMES: [&str; 3] = ["d2coding_regular.ttf", "d2coding_bold.ttf", "herdr_symbols.ttf"];

fn validate_bundled_fonts(bytes: [Vec<u8>; 3]) -> Result<BundledFonts, String> {
    for (name, bytes) in BUNDLED_FONT_NAMES.iter().zip(&bytes) {
        if FontRef::from_index(bytes, 0).is_none() || rustybuzz::Face::from_slice(bytes, 0).is_none() {
            return Err(format!("invalid bundled font: {name}"));
        }
    }
    Ok(bytes.map(|bytes| Arc::new(FontData::Bundled(bytes))))
}

#[cfg(target_os = "android")]
static BUNDLED_FONTS: OnceLock<BundledFonts> = OnceLock::new();
#[cfg(target_os = "android")]
static FONT_INSTALL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "android")]
pub(crate) fn install_bundled_fonts(load: impl FnOnce() -> Result<[Vec<u8>; 3], String>) -> Result<(), String> {
    let _guard = FONT_INSTALL_LOCK.lock().map_err(|_| "bundled font installation lock poisoned")?;
    if BUNDLED_FONTS.get().is_some() { return Ok(()); }
    let fonts = validate_bundled_fonts(load()?)?;
    BUNDLED_FONTS.set(fonts).map_err(|_| "bundled fonts already installed".to_owned())
}

#[cfg(target_os = "android")]
fn bundled_fonts() -> Result<&'static BundledFonts, String> {
    BUNDLED_FONTS.get().ok_or_else(||
        "bundled fonts are not installed; call NativeBridge.ensureFonts(context) before creating a renderer".to_owned())
}

#[cfg(all(not(target_os = "android"), test))]
fn bundled_fonts() -> Result<&'static BundledFonts, String> {
    static FONTS: std::sync::LazyLock<Result<BundledFonts, String>> = std::sync::LazyLock::new(|| {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../app/src/main/res/font");
        let mut bytes = [Vec::new(), Vec::new(), Vec::new()];
        for (name, bytes) in BUNDLED_FONT_NAMES.iter().zip(&mut bytes) {
            let path = root.join(name);
            *bytes = std::fs::read(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        }
        validate_bundled_fonts(bytes)
    });
    FONTS.as_ref().map_err(Clone::clone)
}

#[cfg(all(not(target_os = "android"), not(test)))]
fn bundled_fonts() -> Result<&'static BundledFonts, String> {
    Err("bundled font initialization requires Android resources or a host test build".to_owned())
}
type RustyFace<'a> = rustybuzz::Face<'a>;
self_cell::self_cell! {
    struct ShapingFace {
        owner: Arc<FontData>,
        #[covariant]
        dependent: RustyFace,
    }
}
struct Face {
    shape: ShapingFace,
    offset: u32,
    key: CacheKey,
    units_per_em: f32,
    plans: HashMap<(rustybuzz::Script, bool), rustybuzz::ShapePlan>,
    color_source: Option<(String, u32)>,
}
impl Face {
    fn new(data: Arc<FontData>, index: u32) -> Option<Self> {
        let font = FontRef::from_index(&data, index as usize)?;
        let (offset, key) = (font.offset, font.key);
        let shape = ShapingFace::try_new(data, |bytes| rustybuzz::Face::from_slice(bytes, index).ok_or(())).ok()?;
        let units_per_em = shape.borrow_dependent().units_per_em() as f32;
        Some(Self { shape, offset, key, units_per_em, plans: HashMap::new(), color_source: None })
    }
    fn font(&self) -> FontRef<'_> { FontRef { data: self.shape.borrow_owner(), offset: self.offset, key: self.key } }
    fn covers(&self, text: &str) -> bool { covers(self.font(), text) }
}
fn covers(font: FontRef<'_>, text: &str) -> bool {
    let map = font.charmap();
    text.chars().all(|c| c == '\u{200d}' || is_variation_selector(c) || map.map(c) != 0)
}

pub struct Fonts {
    faces: Vec<Face>,
    candidates: Vec<(String, u32)>,
    files: HashMap<String, Arc<FontData>>,
    resolved: [HashMap<String, usize>; 2],
    no_ligatures: [rustybuzz::Feature; 3],
}
impl Fonts {
    pub fn new() -> Result<Self, String> {
        let mut faces = Vec::new();
        for bytes in bundled_fonts()? {
            faces.push(Face::new(Arc::clone(bytes), 0).ok_or("invalid installed bundled font")?);
        }
        let mut candidates = Vec::new();
        for config in ["/system/etc/fonts.xml", "/system/etc/font_fallback.xml", "/product/etc/fonts_customization.xml"] {
            if let Ok(xml) = std::fs::read_to_string(config) {
                if let Ok(document) = roxmltree::Document::parse(&xml) {
                    for node in document.descendants().filter(|n| n.has_tag_name("font")) {
                        if let Some(name) = node.text().map(str::trim).filter(|n| !n.is_empty()) {
                            let path = if name.starts_with('/') { name.to_owned() } else {
                                format!("{}/fonts/{name}", if config.starts_with("/product") { "/product" } else { "/system" })
                            };
                            let index = node.attribute("index").and_then(|v| v.parse().ok()).unwrap_or(0);
                            if !candidates.contains(&(path.clone(), index)) { candidates.push((path, index)); }
                        }
                    }
                }
            }
        }
        for root in ["/system/fonts", "/product/fonts", "/system_ext/fonts"] {
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p|
                    p.extension().is_some_and(|e| e == "ttf" || e == "ttc" || e == "otf")).collect();
                paths.sort();
                for path in paths {
                    let entry = (path.to_string_lossy().into_owned(), 0);
                    if !candidates.contains(&entry) { candidates.push(entry); }
                }
            }
        }
        candidates.sort_by_key(|(p, _)| if p.contains("ColorEmoji") { 0 } else if p.contains("CJK") { 1 } else if p.contains("Symbols") { 2 } else { 3 });
        Ok(Self { faces, candidates, resolved: std::array::from_fn(|_| HashMap::new()), files: HashMap::new(),
            no_ligatures: ["calt=0".parse().unwrap(), "liga=0".parse().unwrap(), "dlig=0".parse().unwrap()] })
    }
    pub fn font(&self, id: usize) -> FontRef<'_> { self.faces[id].font() }
    pub fn resolve(&mut self, text: &str, style: u8) -> usize {
        // D2Coding has two upright faces: italic intentionally uses Regular,
        // bold-italic uses Bold. No synthetic slant or duplicate face parsing.
        let primary = (style & 1) as usize;
        let routing = nerd_routing(text);
        if routing == NerdRouting::Symbols && self.faces[SYMBOLS_FACE].covers(text) {
            return SYMBOLS_FACE;
        }
        // An allowlisted but absent icon (e.g. an unmapped official FA glyph)
        // must not fall through to an unrelated D2Coding private-use mapping.
        let excluded = routing != NerdRouting::Normal;
        let emoji_presentation = text.contains('\u{fe0f}');
        if !excluded && !emoji_presentation && self.faces[primary].covers(text) { return primary; }
        if let Some(id) = self.resolved[primary].get(text) { return *id; }
        let other = primary ^ 1;
        let mut found = if !excluded && !emoji_presentation && self.faces[other].covers(text) { Some(other) } else { None };
        if found.is_none() {
            // Excluded Nerd PUA must not use unrelated D2Coding PUA mappings.
            // FE0F requests system emoji, not a bundled monochrome symbol.
            // Covered allowed PUA already returned above, including selectors.
            let start = if excluded || emoji_presentation { SYSTEM_FACES_START } else { SYMBOLS_FACE };
            found = self.faces.iter().enumerate().skip(start)
                .find(|(_, f)| (!emoji_presentation || f.color_source.is_some()) && f.covers(text)).map(|(id, _)| id);
        }
        if found.is_none() {
            for (path, index) in &self.candidates {
                let bytes = self.files.get(path).cloned().or_else(|| {
                    let file = std::fs::File::open(path).ok()?;
                    // Android system/product font files are read-only for this app.
                    // Mapping shares clean pages with the OS instead of copying every
                    // font into the heap when an unsupported icon is encountered.
                    let map = unsafe { memmap2::MmapOptions::new().map(&file).ok()? };
                    let bytes = Arc::new(FontData::System(map));
                    self.files.insert(path.clone(), bytes.clone()); Some(bytes)
                });
                let Some(bytes) = bytes else { continue; };
                let Some(font) = FontRef::from_index(&bytes, *index as usize) else { continue; };
                if !covers(font, text) { continue; }
                let Some(mut face) = Face::new(bytes, *index) else { continue; };
                let parsed = face.shape.borrow_dependent();
                if parsed.raw_face().table(rustybuzz::ttf_parser::Tag::from_bytes(b"COLR")).is_some()
                    || parsed.raw_face().table(rustybuzz::ttf_parser::Tag::from_bytes(b"CBDT")).is_some() {
                    face.color_source = Some((path.clone(), *index));
                }
                found = Some(self.faces.len()); self.faces.push(face); break;
            }
        }
        // The subset has no excluded mappings: shaping them here produces real
        // glyph 0 (.notdef), never D2Coding's unrelated glyph for the same PUA.
        let id = found.unwrap_or(if excluded { SYMBOLS_FACE } else { primary });
        self.resolved[primary].insert(text.to_owned(), id); id
    }
    pub fn color_source(&self, id: usize) -> Option<(&str, u32)> {
        self.faces[id].color_source.as_ref().map(|(path, index)| (path.as_str(), *index))
    }
    pub fn shape(&mut self, id: usize, text: &str, ligatures: bool, mut buffer: rustybuzz::UnicodeBuffer) -> rustybuzz::GlyphBuffer {
        buffer.push_str(text); buffer.guess_segment_properties();
        // The server sends display-order terminal cells; never reorder grid positions.
        buffer.set_direction(rustybuzz::Direction::LeftToRight);
        let features = if ligatures { &[][..] } else { &self.no_ligatures[..] };
        let f = &mut self.faces[id]; let face = f.shape.borrow_dependent();
        let script = buffer.script();
        let plan = f.plans.entry((script, ligatures)).or_insert_with(||
            rustybuzz::ShapePlan::new(face, rustybuzz::Direction::LeftToRight, Some(script), None, features));
        rustybuzz::shape_with_plan(face, plan, buffer)
    }
    pub fn units_per_em(&self, id: usize) -> f32 { self.faces[id].units_per_em }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn upright_styles_and_combining_clusters_shape() {
        let mut fonts = Fonts::new().unwrap();
        for style in 0..4 {
            let face = fonts.resolve("ABC한", style);
            assert_eq!(face, (style & 1) as usize);
            let text = "e\u{301}";
            let face = fonts.resolve(text, style);
            assert!(fonts.faces[face].covers(text));
            let glyphs = fonts.shape(face, text, true, rustybuzz::UnicodeBuffer::new());
            assert!(!glyphs.glyph_infos().is_empty());
            assert!(glyphs.glyph_infos().iter().all(|g| g.glyph_id != 0));
            assert!(glyphs.glyph_infos().iter().all(|g| g.cluster == 0));
        }
    }
    #[test]
    fn original_d2coding_has_one_to_two_cell_advances() {
        let fonts = Fonts::new().unwrap();
        for face in &fonts.faces[..2] {
            let parsed = face.shape.borrow_dependent();
            assert_eq!(parsed.units_per_em(), 1000);
            assert_eq!(parsed.ascender(), 850);
            assert_eq!(parsed.descender(), -230);
            assert_eq!(parsed.line_gap(), 80);
            for c in ' '..='~' {
                let glyph = parsed.glyph_index(c).unwrap();
                assert_eq!(parsed.glyph_hor_advance(glyph), Some(500), "{c:?}");
            }
            for cp in 0xac00..=0xd7a3 {
                let c = char::from_u32(cp).unwrap();
                let glyph = parsed.glyph_index(c).unwrap();
                assert_eq!(parsed.glyph_hor_advance(glyph), Some(1000), "{c:?}");
            }
        }
    }
    #[test]
    fn included_nerd_sets_resolve_to_bundled_symbols_for_every_style() {
        let mut fonts = Fonts::new().unwrap();
        // Included PUA overrides D2Coding; non-PUA symbols use ordinary fallback.
        for text in ["\u{e000}", "\u{e0a0}", "\u{e0a3}", "\u{e0b4}", "\u{e200}",
            "\u{e300}", "\u{e5fa}", "\u{e700}", "\u{ee00}", "\u{f000}", "\u{f400}", "\u{f0001}", "\u{23fb}"] {
            assert!(fonts.faces[2].covers(text), "{text:?}");
            for style in 0..4 {
                assert_eq!(fonts.resolve(text, style), 2, "{text:?}, style {style}");
                assert_eq!(fonts.resolve(text, style), 2, "cached {text:?}, style {style}");
            }
        }
    }
    #[test]
    fn included_nerd_pua_overrides_d2coding_with_variation_selectors() {
        let mut fonts = Fonts::new().unwrap();
        for text in ["\u{e0a0}", "\u{e200}", "\u{e300}", "\u{ee69}"] {
            assert!(fonts.faces[0].covers(text), "{text:?}");
            assert!(fonts.faces[1].covers(text), "{text:?}");
            for selector in ["", "\u{fe0e}", "\u{fe0f}", "\u{e0100}"] {
                let text = format!("{text}{selector}");
                for style in 0..4 {
                    let id = fonts.resolve(&text, style);
                    assert_eq!(id, SYMBOLS_FACE, "{text:?}, style {style}");
                    let glyphs = fonts.shape(id, &text, true, rustybuzz::UnicodeBuffer::new());
                    assert!(glyphs.glyph_infos().iter().any(|g| g.glyph_id != 0));
                }
            }
        }
        for text in ["", "\u{fe0f}", "A", "한", "\u{2630}", "\u{e200}\u{301}", "\u{e200}A"] {
            assert_eq!(nerd_routing(text), NerdRouting::Normal, "{text:?}");
        }
    }
    #[test]
    fn included_non_pua_preserves_d2coding_precedence() {
        let mut fonts = Fonts::new().unwrap();
        let mut shared = false;
        for &(lo, hi) in nerd_ranges::INCLUDED {
            for c in (lo..=hi).filter_map(char::from_u32).filter(|&c| !is_private_use(c)) {
                let mut bytes = [0; 4];
                let text = c.encode_utf8(&mut bytes);
                assert_eq!(nerd_routing(text), NerdRouting::Normal);
                for style in 0..4 {
                    let primary = (style & 1) as usize;
                    if fonts.faces[primary].covers(text) {
                        shared = true;
                        assert_eq!(fonts.resolve(text, style), primary, "{text:?}, style {style}");
                    }
                }
            }
        }
        assert!(shared, "fixture must include a non-PUA mapping shared by D2Coding and Nerd");
    }
    #[test]
    fn emoji_presentation_skips_bundled_symbols_and_reuses_system_face() {
        let mut fonts = Fonts::new().unwrap();
        fonts.candidates.clear();
        // A controlled loaded system face covers both symbols even on non-Android
        // test hosts. The bundled symbols face also covers them, exposing ordering.
        let bytes = Arc::clone(fonts.faces[SYMBOLS_FACE].shape.borrow_owner());
        fonts.faces.push(Face::new(bytes, 0).unwrap());
        let mut emoji = Face::new(Arc::clone(fonts.faces[SYMBOLS_FACE].shape.borrow_owner()), 0).unwrap();
        emoji.color_source = Some(("in-memory-color-emoji".to_owned(), 0));
        fonts.faces.push(emoji);
        for text in ["\u{26a1}\u{fe0f}", "\u{2665}\u{fe0f}"] {
            assert!(fonts.faces[SYMBOLS_FACE].covers(text));
            for style in 0..4 {
                assert_eq!(fonts.resolve(text, style), SYSTEM_FACES_START + 1);
                assert_eq!(fonts.resolve(text, style), SYSTEM_FACES_START + 1, "cached");
            }
        }
        assert_eq!(fonts.resolve("\u{e200}\u{fe0f}", 0), SYMBOLS_FACE);
    }
    #[test]
    fn unmapped_official_font_awesome_destinations_show_notdef() {
        let mut fonts = Fonts::new().unwrap();
        fonts.candidates.clear();
        for text in ["\u{ed8f}", "\u{ee5d}", "\u{f07f}", "\u{f0b6}"] {
            assert!(!fonts.faces[SYMBOLS_FACE].covers(text), "{text:?}");
            for style in 0..4 {
                let id = fonts.resolve(text, style);
                assert_eq!(id, SYMBOLS_FACE);
                let shaped = fonts.shape(id, text, false, rustybuzz::UnicodeBuffer::new());
                assert_eq!(shaped.glyph_infos()[0].glyph_id, 0);
            }
        }
    }
    #[test]
    fn explicit_included_mappings_win_over_overlapping_exclusions() {
        for &(lo, hi) in nerd_ranges::INCLUDED {
            for c in (lo..=hi).filter_map(char::from_u32) {
                let mut bytes = [0; 4];
                let text = c.encode_utf8(&mut bytes);
                let expected = if is_private_use(c) { NerdRouting::Symbols } else { NerdRouting::Normal };
                assert_eq!(nerd_routing(text), expected, "{c:?}");
            }
        }
    }
    #[test]
    fn excluded_nerd_pua_shapes_notdef_instead_of_d2coding_glyphs() {
        let mut fonts = Fonts::new().unwrap();
        fonts.candidates.clear();
        let missing = fonts.faces[SYMBOLS_FACE].shape.borrow_dependent()
            .glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(0)).expect("visible missing-glyph box");
        assert!(missing.x_max > missing.x_min && missing.y_max > missing.y_min);
        for &(lo, hi) in nerd_ranges::EXCLUDED {
            for c in (lo..=hi).filter_map(char::from_u32).filter(|&c| !in_ranges(c, nerd_ranges::INCLUDED)) {
                assert_eq!(fonts.font(SYMBOLS_FACE).charmap().map(c), 0, "{c:?}");
            }
        }
        let excluded: Vec<_> = nerd_ranges::EXCLUDED.iter().flat_map(|&(lo, hi)| lo..=hi)
            .filter_map(char::from_u32).filter(|&c| !in_ranges(c, nerd_ranges::INCLUDED)).collect();
        assert!(excluded.contains(&'\u{ea60}'), "Codicons must remain excluded");
        assert!(excluded.contains(&'\u{f300}'), "Font Logos must remain excluded");
        for c in excluded {
            let text = c.to_string();
            assert_eq!(nerd_routing(&text), NerdRouting::Excluded, "{text:?}");
            for style in 0..4 {
                let id = fonts.resolve(&text, style);
                assert_eq!(id, SYMBOLS_FACE, "{text:?}, style {style}");
                assert_eq!(fonts.resolve(&text, style), id, "cached {text:?}, style {style}");
                let glyphs = fonts.shape(id, &text, true, rustybuzz::UnicodeBuffer::new());
                assert_eq!(glyphs.glyph_infos().len(), 1);
                assert_eq!(glyphs.glyph_infos()[0].glyph_id, 0, "{text:?}, style {style}");
            }
        }
    }
    #[test]
    fn excluded_nerd_pua_reuses_loaded_system_face_and_style_caches() {
        let mut fonts = Fonts::new().unwrap();
        // Give a controlled in-memory system candidate real A/B glyphs at excluded
        // Codicons/Font Logos mappings, independent of D2Coding's PUA coverage.
        let chars = ['\u{ea60}', '\u{f300}'];
        let mut bytes = fonts.faces[0].shape.borrow_owner().to_vec();
        let (cmap_offset, cmap_length, glyphs) = {
            let parsed = rustybuzz::Face::from_slice(&bytes, 0).unwrap();
            let cmap = parsed.raw_face().table(rustybuzz::ttf_parser::Tag::from_bytes(b"cmap")).unwrap();
            (cmap.as_ptr() as usize - bytes.as_ptr() as usize, cmap.len(),
                ['A', 'B'].map(|c| u32::from(parsed.glyph_index(c).unwrap().0)))
        };
        // Replace only the fixture's cmap with a Unicode format-12 table.
        let mut cmap = Vec::new();
        for value in [0_u16, 1, 3, 10] { cmap.extend_from_slice(&value.to_be_bytes()); }
        cmap.extend_from_slice(&12_u32.to_be_bytes());
        for value in [12_u16, 0] { cmap.extend_from_slice(&value.to_be_bytes()); }
        for value in [40_u32, 0, 2] { cmap.extend_from_slice(&value.to_be_bytes()); }
        for (c, glyph) in chars.into_iter().zip(glyphs) {
            for value in [c as u32, c as u32, glyph] { cmap.extend_from_slice(&value.to_be_bytes()); }
        }
        assert!(cmap.len() <= cmap_length);
        bytes[cmap_offset..cmap_offset + cmap_length].fill(0);
        bytes[cmap_offset..cmap_offset + cmap.len()].copy_from_slice(&cmap);
        let source = "in-memory-system-font".to_owned();
        fonts.files.insert(source.clone(), Arc::new(FontData::Bundled(bytes)));
        fonts.candidates = vec![(source, 0)];
        for c in chars {
            let text = c.to_string();
            for style in 0..4 {
                let id = fonts.resolve(&text, style);
                assert_eq!(id, SYSTEM_FACES_START, "{text:?}, style {style}");
                assert_eq!(fonts.resolve(&text, style), id, "cached {text:?}, style {style}");
                assert_eq!(fonts.resolved[(style & 1) as usize].get(&text), Some(&id));
                assert_eq!(fonts.files.len(), 1, "must reuse the same source bytes");
                assert_eq!(fonts.faces.len(), SYSTEM_FACES_START + 1, "must not parse duplicate faces");
                let glyphs = fonts.shape(id, &text, true, rustybuzz::UnicodeBuffer::new());
                assert!(glyphs.glyph_infos().iter().all(|g| g.glyph_id != 0));
            }
        }
    }
    #[test]
    fn renderer_recreation_shares_bundled_font_owners() {
        let first = Fonts::new().unwrap();
        let second = Fonts::new().unwrap();
        for (first, second) in first.faces.iter().zip(&second.faces) {
            assert!(Arc::ptr_eq(first.shape.borrow_owner(), second.shape.borrow_owner()));
        }
    }
    #[test]
    fn invalid_bundled_font_identifies_the_resource() {
        let fonts = bundled_fonts().unwrap();
        for invalid in 0..BUNDLED_FONT_NAMES.len() {
            let bytes = std::array::from_fn(|i| if i == invalid { Vec::new() } else { fonts[i].to_vec() });
            let error = validate_bundled_fonts(bytes).err().expect("invalid font must reject the complete set");
            assert_eq!(error, format!("invalid bundled font: {}", BUNDLED_FONT_NAMES[invalid]));
        }
    }
    #[test]
    fn ligature_feature_toggle_preserves_run_advance() {
        let mut fonts = Fonts::new().unwrap();
        // Standard D2Coding has no programming-ligature substitution promise.
        for face in 0..2 {
            let on = fonts.shape(face, "-> => != ===", true, rustybuzz::UnicodeBuffer::new());
            let off = fonts.shape(face, "-> => != ===", false, rustybuzz::UnicodeBuffer::new());
            let advance = |g: &rustybuzz::GlyphBuffer| g.glyph_positions().iter().map(|p| p.x_advance).sum::<i32>();
            assert_eq!(advance(&on), advance(&off));
        }
    }
}
