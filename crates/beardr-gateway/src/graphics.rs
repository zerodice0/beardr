//! The graphics-only subset of the herdr 0.9.5 gen-1 surface protocol.
//!
//! Negotiate full surfaces, then skip the cell grid instead of allocating a second terminal.
//! Wire layout reference: herdr v0.9.5 src/protocol/{wire,endpoint}.rs.

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::host::Herdr;

mod asset_codec;

const MAX_FRAME: usize = 32 * 1024 * 1024;
// herdr's transaction limit reserves 2 MiB of its 32 MiB frame for the grid.
const MAX_IMAGE_BYTES: usize = 30 * 1024 * 1024;
const MAX_FRAME_ASSETS: usize = 64;
const MAX_SCENE_DECODED_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_BROWSER_FRAME: usize = 4 + MAX_IMAGE_BYTES + MAX_METADATA_BYTES;
const MAX_COLS: u32 = 1000;
const MAX_ROWS: u32 = 600;
const MAX_METADATA_BYTES: usize = 3 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 4096;
const MAX_DIMENSION: u32 = 4096;
const ZLIB_LEVEL: u32 = 3;
pub const ZLIB_CAPABILITY: &str = "graphics-zlib";

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetCompression {
    Zlib,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Geometry {
    pub cols: u32,
    pub rows: u32,
    pub cell_width: u32,
    pub cell_height: u32,
}

impl Geometry {
    pub fn validate(self) -> Result<Self> {
        ensure!(
            (1..=500).contains(&self.cols)
                && (1..=300).contains(&self.rows)
                && (1..=256).contains(&self.cell_width)
                && (1..=256).contains(&self.cell_height),
            "invalid browser geometry"
        );
        Ok(self)
    }

    pub fn grid(self) -> (u32, u32) {
        (self.cols, self.rows)
    }

    pub fn shrink(self, baseline: Self, visible: Self, browser: Self, axes: (bool, bool)) -> Self {
        fn shrink(surface: u32, floor: u32, visible: u32, needed: u32, enabled: bool) -> u32 {
            if !enabled || visible <= needed {
                return surface;
            }
            (surface * needed).div_ceil(visible).clamp(floor, surface)
        }
        Self {
            cols: shrink(self.cols, baseline.cols, visible.cols, browser.cols, axes.0),
            rows: shrink(self.rows, baseline.rows, visible.rows, browser.rows, axes.1),
            ..self
        }
    }

    pub fn fit(self, visible_cols: u32, visible_rows: u32, browser: Self) -> Self {
        fn grow(surface: u32, visible: u32, needed: u32, limit: u32) -> u32 {
            if visible == 0 || visible >= needed {
                return surface;
            }
            // BSP splits generally keep a fixed fraction of the available cells.
            // Recheck the actual inner rect after each resize (borders and sidebars vary).
            (surface * needed).div_ceil(visible).min(limit)
        }
        Self {
            cols: grow(self.cols, visible_cols, browser.cols, MAX_COLS),
            rows: grow(self.rows, visible_rows, browser.rows, MAX_ROWS),
            ..self
        }
    }
}

pub async fn baseline(herdr: &Herdr, pane: &str, browser: Geometry) -> Result<Geometry> {
    let reply = herdr.rpc("pane.layout", json!({"pane_id":pane})).await?;
    let area = &reply["layout"]["area"];
    let dimension = |key, max| -> Result<u32> {
        Ok(area[key]
            .as_u64()
            .filter(|n| (1..=u64::from(max)).contains(n))
            .context("invalid layout size")? as u32)
    };
    Ok(Geometry {
        cols: dimension("width", MAX_COLS)?,
        rows: dimension("height", MAX_ROWS)?,
        ..browser
    })
}

// remote-client-bridge may start a server if one isn't running. Use the
// sibling socket of the already-running local or SSH-verified session instead.
pub fn client_socket(api: &Path) -> Result<PathBuf> {
    let stem = api
        .file_stem()
        .and_then(|name| name.to_str())
        .context("invalid API socket name")?;
    Ok(api.with_file_name(format!("{stem}-client.sock")))
}

pub fn socket(herdr: &Herdr) -> Result<PathBuf> {
    match &herdr.remote {
        Some(remote) => remote
            .graphics_socket
            .clone()
            .context("no SSH graphics forward"),
        None => client_socket(&herdr.socket),
    }
}

pub async fn connect(socket: &Path, size: Geometry) -> Result<UnixStream> {
    let mut stream = crate::host::connect_herdr_socket(socket).await?;
    let hello = json!({
        "generation":1, "cell_width_px":size.cell_width, "cell_height_px":size.cell_height,
        "surface_size":{"cols":size.cols,"rows":size.rows}, "pixel_mouse":false,
        "direct_graphics":false, "endpoint_keybindings":false, "mouse_capture":false,
        "surface_active":true, "snapshot_codecs":["shell.snapshot.v1"],
        "surface_codecs":["shell.surface.v1"], "input_codecs":["shell.input.semantic.v1"],
        "blob_codecs":["shell.blob.v1"]
    });
    let hello = hello.to_string();
    let mut request = vec![20];
    for text in ["endpoint.hello.v1", &hello] {
        if text.len() < 251 {
            request.push(text.len() as u8);
        } else {
            request.push(251);
            request.extend_from_slice(&(text.len() as u16).to_le_bytes());
        }
        request.extend_from_slice(text.as_bytes());
    }
    stream.write_u32_le(request.len() as u32).await?;
    stream.write_all(&request).await?;
    let mut welcome = Vec::new();
    frame(&mut stream, &mut welcome).await?;
    let mut wire = Reader(&welcome);
    ensure!(
        wire.integer()? == 20 && wire.text()? == "endpoint.welcome.v1",
        "expected gen-1 welcome"
    );
    let welcome: serde_json::Value = serde_json::from_str(wire.text()?)?;
    ensure!(
        welcome["generation"] == 1
            && welcome["error"].is_null()
            && welcome["surface_codec"] == "shell.surface.v1",
        "incompatible herdr graphics endpoint"
    );
    Ok(stream)
}

pub async fn resize(stream: &mut (impl AsyncWrite + Unpin), size: Geometry) -> Result<()> {
    // ClientShellResize in herdr 0.9.5's bincode ClientMessage enum.
    let mut frame = vec![12];
    for value in [size.cell_width, size.cell_height, size.cols, size.rows] {
        if value < 251 {
            frame.push(value as u8);
        } else {
            frame.push(251);
            frame.extend_from_slice(&(value as u16).to_le_bytes());
        }
    }
    frame.push(0); // pixel_mouse
    stream.write_u32_le(frame.len() as u32).await?;
    stream.write_all(&frame).await?;
    Ok(())
}

pub async fn frame(stream: &mut (impl AsyncRead + Unpin), buf: &mut Vec<u8>) -> Result<()> {
    let len = stream.read_u32_le().await? as usize;
    ensure!((1..=MAX_FRAME).contains(&len), "invalid herdr frame length");
    buf.resize(len, 0);
    stream.read_exact(buf).await?;
    Ok(())
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let (field, rest) = self
            .0
            .split_at_checked(count)
            .context("short graphics frame")?;
        self.0 = rest;
        Ok(field)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn number(&mut self) -> Result<u64> {
        Ok(match self.byte()? {
            n @ 0..=250 => u64::from(n),
            251 => u16::from_le_bytes(self.take(2)?.try_into()?).into(),
            252 => u32::from_le_bytes(self.take(4)?.try_into()?).into(),
            253 => u64::from_le_bytes(self.take(8)?.try_into()?),
            _ => bail!("invalid herdr integer"),
        })
    }
    fn integer(&mut self) -> Result<u32> {
        Ok(self.number()?.try_into()?)
    }
    fn bytes(&mut self) -> Result<&'a [u8]> {
        let len = self.number()?.try_into()?;
        self.take(len)
    }
    fn text(&mut self) -> Result<&'a str> {
        Ok(std::str::from_utf8(self.bytes()?)?)
    }
    fn flag(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => bail!("invalid herdr flag"),
        }
    }
    fn skip(&mut self, count: usize) -> Result<()> {
        for _ in 0..count {
            self.number()?;
        }
        Ok(())
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.number()?.try_into()?;
        ensure!(n <= self.0.len(), "invalid herdr vector length");
        Ok(n)
    }
    fn grid(&mut self) -> Result<(u32, u32)> {
        let count = self.count()?;
        ensure!(
            count <= (MAX_COLS * MAX_ROWS) as usize,
            "too many herdr cells"
        );
        for _ in 0..count {
            self.bytes()?; // symbol
            self.skip(3)?; // foreground, background and modifiers
            self.flag()?;
            if self.flag()? {
                self.number()?;
            } // hyperlink index
        }
        let size = (self.integer()?, self.integer()?);
        if self.flag()? {
            self.skip(2)?;
            self.flag()?;
            self.byte()?; // cursor shape
        }
        for _ in 0..self.count()? {
            self.bytes()?;
        } // hyperlinks
        self.bytes()?; // direct graphics (not negotiated)
        Ok(size)
    }
    fn asset_key(&mut self, pane: &str) -> Result<Option<AssetKey>> {
        // Only terminal images for the selected pane may leave the gateway.
        let image = match self.integer()? {
            0 => {
                let target = self.integer()?;
                ensure!(target <= 1, "unknown graphics target");
                let name = self.text()?;
                let id = self.integer()?;
                (target == 0 && name == pane).then_some(id)
            }
            1 => {
                self.bytes()?;
                self.bytes()?;
                None
            }
            _ => bail!("unknown graphics source"),
        };
        let width = self.integer()?;
        let height = self.integer()?;
        let format = self.integer()?;
        let byte_length = self.number()?;
        let fingerprint = self.number()?;
        let valid = (1..=MAX_DIMENSION).contains(&width)
            && (1..=MAX_DIMENSION).contains(&height)
            && byte_length > 0
            && byte_length <= MAX_IMAGE_BYTES as u64
            && match format {
                0 | 1 => {
                    u64::from(width) * u64::from(height) * u64::from(3 + format) == byte_length
                }
                2 => true,
                _ => false,
            };
        Ok(image.filter(|_| valid).map(|image| AssetKey {
            id: format!("{image}:{width}:{height}:{format}:{byte_length}:{fingerprint}"),
            width,
            height,
            format,
            byte_length,
            encoding: None,
        }))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetKey {
    id: String,
    width: u32,
    height: u32,
    format: u32,
    byte_length: u64,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    encoding: Option<AssetEncoding>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetEncoding {
    encoding: AssetCompression,
    decoded_byte_length: u64,
}

impl AssetKey {
    fn decoded_bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Placement {
    id: String,
    col: u32,
    row: u32,
    cols: u32,
    rows: u32,
    source_x: u32,
    source_y: u32,
    source_width: u32,
    source_height: u32,
    offset_x: u32,
    offset_y: u32,
    z: i32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    visible: bool,
    cols: u32,
    rows: u32,
    cell_width: u32,
    cell_height: u32,
    omitted: Vec<String>,
    more: bool,
    assets: Vec<AssetKey>,
    placements: Vec<Placement>,
    retained: Vec<String>,
}

pub struct Scene<'a> {
    meta: Metadata,
    pixels: Vec<&'a [u8]>,
    pub grid: (u32, u32),
}

impl Scene<'_> {
    pub fn pane_geometry(&self) -> Geometry {
        Geometry {
            cols: self.meta.cols,
            rows: self.meta.rows,
            cell_width: self.meta.cell_width,
            cell_height: self.meta.cell_height,
        }
    }

    pub fn encode(
        mut self,
        previous: &mut Vec<u8>,
        compression: Option<AssetCompression>,
    ) -> Result<Vec<Vec<u8>>> {
        let assets = std::mem::take(&mut self.meta.assets);
        let sources = std::mem::take(&mut self.pixels);
        let mut packets = Vec::new();
        let mut batch = Vec::new();
        let mut decoded = 0;
        for (mut asset, pixels) in assets.into_iter().zip(sources) {
            let cost = asset.decoded_bytes();
            if decoded + cost > MAX_IMAGE_BYTES {
                self.meta.more = true;
                packets.push(
                    self.packet(&batch, previous)?
                        .expect("nonempty asset batch"),
                );
                self.meta.assets.clear();
                batch.clear();
                decoded = 0;
            }
            decoded += cost;
            let mut data = Cow::Borrowed(pixels);
            if let Some(codec @ AssetCompression::Zlib) = compression.filter(|_| asset.format < 2) {
                if let Some(compressed) = asset_codec::compress(pixels, ZLIB_LEVEL)? {
                    asset.encoding = Some(AssetEncoding {
                        encoding: codec,
                        decoded_byte_length: asset.byte_length,
                    });
                    asset.byte_length = compressed.len() as u64;
                    data = Cow::Owned(compressed);
                }
            }
            self.meta.assets.push(asset);
            batch.push(data);
        }
        self.meta.more = false;
        if let Some(packet) = self.packet(&batch, previous)? {
            packets.push(packet);
        }
        Ok(packets)
    }

    fn packet(&self, pixels: &[Cow<'_, [u8]>], previous: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
        let meta = serde_json::to_vec(&self.meta)?;
        ensure!(
            meta.len() <= MAX_METADATA_BYTES,
            "too much graphics metadata"
        );
        if meta == *previous && pixels.is_empty() {
            return Ok(None);
        }
        let mut data =
            Vec::with_capacity(4 + meta.len() + pixels.iter().map(|p| p.len()).sum::<usize>());
        data.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        data.extend_from_slice(&meta);
        for bytes in pixels {
            data.extend_from_slice(bytes);
        }
        *previous = meta;
        Ok(Some(data))
    }
}

pub fn scene<'a>(payload: &'a [u8], pane: &str) -> Result<Option<Scene<'a>>> {
    let mut r = Reader(payload);
    match r.integer()? {
        13 => {} // PaneSurface
        20 => {
            let kind = r.text()?;
            ensure!(
                kind != "endpoint.error.v1",
                "herdr rejected the graphics connection"
            );
            return Ok(None);
        }
        _ => return Ok(None),
    }
    r.bytes()?; // boot ID
    r.skip(2)?; // projection and surface revisions
    let grid = r.grid()?;
    let mut inner = None;
    let (mut cell_width, mut cell_height) = (0, 0);
    for _ in 0..r.count()? {
        let current = r.text()?;
        r.skip(5)?; // content revision and outer rect
        let rect = (r.integer()?, r.integer()?, r.integer()?, r.integer()?);
        if current == pane {
            inner = Some(rect);
        }
        if r.flag()? {
            r.skip(4)?;
        } // scrollbar rect
        if r.flag()? {
            r.skip(3)?;
        } // scroll metrics
        r.take(4)?; // pane flags
        let (pixel_width, pixel_height) = (r.integer()?, r.integer()?);
        if current == pane {
            cell_width = pixel_width.checked_div(rect.2).unwrap_or_default();
            cell_height = pixel_height.checked_div(rect.3).unwrap_or_default();
        }
    }
    for _ in 0..r.count()? {
        r.skip(10)?; // direction, position and two rects
        r.bytes()?; // BSP split path (bool per byte)
    }
    if r.flag()? {
        r.bytes()?; // terminal ID
        r.bytes()?; // title
        for _ in 0..2 {
            if r.flag()? {
                r.skip(2)?;
            }
        } // width and height
        r.grid()?;
        r.take(2)?; // mouse flags
        r.skip(2)?;
    }
    let (x, y, pane_cols, pane_rows) = inner.unwrap_or_default();
    let mut meta = Metadata {
        visible: inner.is_some(),
        cols: pane_cols,
        rows: pane_rows,
        cell_width,
        cell_height,
        omitted: vec![],
        more: false,
        assets: vec![],
        placements: vec![],
        retained: vec![],
    };
    let mut pixels = Vec::new();
    let mut wire_bytes = 0;
    let mut decoded_bytes = 0;
    for _ in 0..r.count()? {
        let key = r.asset_key(pane)?;
        let bytes = r.bytes()?;
        if let Some(key) = key.filter(|key| key.byte_length == bytes.len() as u64 && meta.visible) {
            let decoded = key.decoded_bytes();
            if wire_bytes + bytes.len() <= MAX_IMAGE_BYTES
                && decoded <= MAX_IMAGE_BYTES
                && decoded_bytes + decoded <= MAX_SCENE_DECODED_BYTES
                && pixels.len() < MAX_FRAME_ASSETS
            {
                wire_bytes += bytes.len();
                decoded_bytes += decoded;
                pixels.push(bytes);
                meta.assets.push(key);
            } else if meta.omitted.len() < MAX_PLACEMENTS {
                meta.omitted.push(key.id);
            }
        }
    }
    for _ in 0..r.count()? {
        let key = r.asset_key(pane)?;
        r.number()?; // logical placement ID
        let (col, row, cols, rows) = (r.integer()?, r.integer()?, r.integer()?, r.integer()?);
        let (source_x, source_y, source_width, source_height) =
            (r.integer()?, r.integer()?, r.integer()?, r.integer()?);
        let (offset_x, offset_y) = (r.integer()?, r.integer()?);
        let zz = r.integer()?;
        let z = (zz >> 1) as i32 ^ -((zz & 1) as i32);
        r.number()?; // scrollback offset is already reflected in surface coordinates
        if let Some(key) = key.filter(|_| meta.visible && meta.placements.len() < MAX_PLACEMENTS) {
            if col < x
                || row < y
                || cols == 0
                || rows == 0
                || col.saturating_sub(x).saturating_add(cols) > pane_cols
                || row.saturating_sub(y).saturating_add(rows) > pane_rows
                || source_width == 0
                || source_height == 0
                || source_x.saturating_add(source_width) > key.width
                || source_y.saturating_add(source_height) > key.height
                || offset_x >= cell_width
                || offset_y >= cell_height
            {
                continue;
            }
            meta.placements.push(Placement {
                id: key.id,
                col: col - x,
                row: row - y,
                cols,
                rows,
                source_x,
                source_y,
                source_width,
                source_height,
                offset_x,
                offset_y,
                z,
            });
        }
    }
    for _ in 0..r.count()? {
        if let Some(key) = r.asset_key(pane)? {
            if meta.retained.len() < MAX_PLACEMENTS {
                meta.retained.push(key.id);
            }
        }
    }
    ensure!(r.0.is_empty(), "trailing bytes in graphics frame");
    Ok(Some(Scene { meta, pixels, grid }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(cols: u32, rows: u32) -> Geometry {
        Geometry {
            cols,
            rows,
            cell_width: 10,
            cell_height: 17,
        }
    }

    #[test]
    fn fit_only_expands_the_axes_that_need_room_and_caps_the_surface() {
        let surface = geometry(120, 40);
        assert_eq!(surface.fit(58, 38, geometry(58, 38)), surface);
        assert_eq!(surface.fit(58, 38, geometry(80, 60)), geometry(166, 64));
        assert_eq!(surface.fit(0, 38, geometry(80, 38)), surface);
        assert_eq!(surface.fit(2, 2, geometry(500, 300)), geometry(1000, 600));
    }

    #[test]
    fn shrink_uses_the_current_split_and_never_goes_below_baseline() {
        let surface = geometry(160, 78);
        let baseline = geometry(120, 40);
        let pane = geometry(78, 76);
        assert_eq!(
            surface.shrink(baseline, pane, geometry(40, 58), (false, true)),
            geometry(160, 60)
        );
        assert_eq!(
            surface.shrink(baseline, pane, geometry(40, 35), (true, true)),
            baseline
        );
    }

    fn key(pane: u8) -> [u8; 10] {
        // Terminal image, Pane target, one-byte pane ID; image 7, 1×1 RGBA.
        [0, 0, 1, pane, 7, 1, 1, 1, 4, 38]
    }

    fn surface() -> Vec<u8> {
        let mut wire = vec![13, 0, 1, 1, 0, 12, 8, 0, 0, 0]; // empty grid, cursor and links
        wire.extend_from_slice(&[
            1, 1, b'a', 1, 2, 3, 7, 5, 3, 4, 5, 3, 0, 0, 1, 0, 0, 0, 40, 48,
        ]);
        wire.extend_from_slice(&[0, 0, 2]); // no splits/popup; two uploads
        for pane in *b"ab" {
            wire.extend_from_slice(&key(pane));
            wire.extend_from_slice(&[4, pane, 0, 0, 255]);
        }
        wire.push(2);
        for pane in *b"ab" {
            wire.extend_from_slice(&key(pane));
            // logical ID, rect (absolute), source rect, offset, z=-1 (zigzag), scrollback
            wire.extend_from_slice(&[1, 4, 6, 2, 1, 0, 0, 1, 1, 0, 0, 1, 0]);
        }
        wire.extend_from_slice(&[1]);
        wire.extend_from_slice(&key(b'b'));
        wire
    }

    #[test]
    fn scene_is_filtered_and_translated_to_pane_origin() {
        let bytes = surface();
        let scene = scene(&bytes, "a").unwrap().unwrap();
        assert_eq!(scene.meta.assets.len(), 1);
        assert_eq!(scene.meta.placements.len(), 1);
        assert!(scene.meta.retained.is_empty());
        let placement = &scene.meta.placements[0];
        assert_eq!((placement.col, placement.row, placement.z), (1, 2, -1));
        let mut frames = scene.encode(&mut Vec::new(), None).unwrap();
        let encoded = frames.remove(0);
        let len = u32::from_le_bytes(encoded[..4].try_into().unwrap()) as usize;
        assert_eq!(&encoded[4 + len..], b"a\0\0\xff");
    }

    #[test]
    fn zlib_changes_only_opted_in_assets_and_leaves_png_and_expanding_assets_raw() {
        use std::io::Read;
        let pixels = vec![0x42; 64 * 64 * 4];
        let png = vec![0; 64];
        let wire = surface();
        let encode = |compression| {
            let mut scene = scene(&wire, "a").unwrap().unwrap();
            for (id, width, height, format, data) in [
                ("rgb", 64, 64, 0, &pixels[..64 * 64 * 3]),
                ("rgba", 64, 64, 1, pixels.as_slice()),
                ("png", 64, 64, 2, png.as_slice()),
            ] {
                scene.meta.assets.push(AssetKey {
                    id: id.into(),
                    width,
                    height,
                    format,
                    byte_length: data.len() as u64,
                    encoding: None,
                });
                scene.pixels.push(data);
            }
            scene
                .encode(&mut Vec::new(), compression)
                .unwrap()
                .remove(0)
        };
        let raw = encode(None);
        let compressed = encode(Some(AssetCompression::Zlib));
        assert!(compressed.len() < raw.len());
        let unpack = |frame: &[u8]| {
            let metadata_end = 4 + u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
            let meta: serde_json::Value = serde_json::from_slice(&frame[4..metadata_end]).unwrap();
            (meta, metadata_end)
        };
        let (raw_meta, raw_start) = unpack(&raw);
        let (compressed_meta, mut start) = unpack(&compressed);
        let legacy_metadata = std::str::from_utf8(&raw[4..raw_start]).unwrap();
        assert!(legacy_metadata
            .contains(r#"{"id":"rgb","width":64,"height":64,"format":0,"byteLength":12288}"#));
        let raw_assets = raw_meta["assets"].as_array().unwrap();
        let mut restored = Vec::new();
        for (i, asset) in compressed_meta["assets"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let end = start + asset["byteLength"].as_u64().unwrap() as usize;
            if i == 1 || i == 2 {
                assert_eq!(asset["encoding"], "zlib");
                assert_eq!(asset["decodedByteLength"], raw_assets[i]["byteLength"]);
                assert_eq!(asset["id"], raw_assets[i]["id"]);
                flate2::read::ZlibDecoder::new(&compressed[start..end])
                    .read_to_end(&mut restored)
                    .unwrap();
            } else {
                assert_eq!(asset, &raw_assets[i]);
                restored.extend_from_slice(&compressed[start..end]);
            }
            start = end;
        }
        assert_eq!(start, compressed.len());
        assert_eq!(restored, raw[raw_start..]);
    }

    #[test]
    fn rgba_asset_that_barely_shrinks_is_sent_raw_even_when_compression_is_negotiated() {
        let wire = surface();
        // Pseudo-random bytes: zlib cannot make them meaningfully smaller.
        let mut state = 0x2545f4914f6cdd1du64;
        let pixels: Vec<u8> = (0..512 * 1024)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8
            })
            .collect();
        let mut scene = scene(&wire, "a").unwrap().unwrap();
        scene.meta.assets.push(AssetKey {
            id: "noise".into(),
            width: 512,
            height: 256,
            format: 1,
            byte_length: pixels.len() as u64,
            encoding: None,
        });
        scene.pixels.push(&pixels);
        let frame = scene
            .encode(&mut Vec::new(), Some(AssetCompression::Zlib))
            .unwrap()
            .remove(0);
        let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
        let meta: serde_json::Value = serde_json::from_slice(&frame[4..4 + len]).unwrap();
        let asset = meta["assets"].as_array().unwrap().last().unwrap();
        assert_eq!(asset["id"], "noise");
        assert!(asset.get("encoding").is_none() && asset.get("decodedByteLength").is_none());
        assert_eq!(asset["byteLength"], pixels.len());
        assert_eq!(&frame[frame.len() - pixels.len()..], pixels.as_slice());
    }

    #[test]
    fn decoded_scene_budget_splits_large_images_without_dropping_the_second() {
        let bytes = surface();
        let mut scene = scene(&bytes, "a").unwrap().unwrap();
        let pixels = vec![0; 2048 * 2048 * 4];
        for id in 0..2 {
            scene.meta.assets.push(AssetKey {
                id: id.to_string(),
                width: 2048,
                height: 2048,
                format: 1,
                byte_length: pixels.len() as u64,
                encoding: None,
            });
            scene.pixels.push(&pixels);
        }
        let frames = scene
            .encode(&mut Vec::new(), Some(AssetCompression::Zlib))
            .unwrap();
        assert_eq!(frames.len(), 2);
        for (index, frame) in frames.iter().enumerate() {
            let len = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
            let meta: serde_json::Value = serde_json::from_slice(&frame[4..4 + len]).unwrap();
            assert_eq!(meta["more"], index == 0);
            let asset = meta["assets"].as_array().unwrap().last().unwrap();
            assert_eq!(asset["id"], index.to_string());
            assert_eq!(asset["encoding"], "zlib");
            assert_eq!(asset["decodedByteLength"], pixels.len());
        }
    }

    #[tokio::test]
    async fn resize_wire_uses_client_shell_tag_and_unsigned_bincode() {
        let mut frame = Vec::new();
        resize(
            &mut frame,
            Geometry {
                cols: 300,
                rows: 250,
                cell_width: 10,
                cell_height: 17,
            },
        )
        .await
        .unwrap();
        assert_eq!(frame, [8, 0, 0, 0, 12, 10, 17, 251, 44, 1, 250, 0]);
    }

    #[test]
    fn truncated_frame_is_rejected_and_invisible_pane_does_not_draw() {
        let bytes = surface();
        assert!(scene(&bytes[..bytes.len() - 1], "a").is_err());
        let hidden = scene(&bytes, "b").unwrap().unwrap();
        assert!(!hidden.meta.visible);
        assert!(hidden.meta.assets.is_empty());
        assert!(hidden.meta.placements.is_empty());
        assert_eq!(hidden.meta.retained.len(), 1);
    }

    // A full herdr listen queue must delay the hello, not fail the connection.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn connect_waits_for_a_full_listen_queue_and_sends_one_hello() {
        use crate::host::full_queue_fixture::full_backlog_socket;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("herdr-client.sock");
        let (listener, queued) = full_backlog_socket(&path);
        let listener = tokio::net::UnixListener::from_std(listener).unwrap();
        let call = connect(&path, geometry(80, 24));
        tokio::pin!(call);
        assert!(futures_util::poll!(&mut call).is_pending());
        let serve = async {
            for _ in &queued {
                listener.accept().await.unwrap();
            }
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut hello = Vec::new();
            frame(&mut stream, &mut hello).await.unwrap();
            assert_eq!(hello[0], 20);
            let mut wire = Reader(&hello[1..]);
            assert_eq!(wire.text().unwrap(), "endpoint.hello.v1");
            let welcome = json!({"generation":1, "error":null, "surface_codec":"shell.surface.v1"})
                .to_string();
            let mut reply = vec![20, "endpoint.welcome.v1".len() as u8];
            reply.extend_from_slice(b"endpoint.welcome.v1");
            reply.push(welcome.len() as u8);
            reply.extend_from_slice(welcome.as_bytes());
            stream.write_u32_le(reply.len() as u32).await.unwrap();
            stream.write_all(&reply).await.unwrap();
            // Exactly one hello was sent: the next read ends when the client closes.
            let mut rest = Vec::new();
            stream.read_to_end(&mut rest).await.unwrap();
            assert!(rest.is_empty());
        };
        let client = async {
            let stream = call.await;
            drop(stream.unwrap());
        };
        timeout_5s(async { tokio::join!(client, serve) }).await;
    }

    #[cfg(target_os = "linux")]
    async fn timeout_5s(future: impl std::future::Future<Output = ((), ())>) {
        tokio::time::timeout(std::time::Duration::from_secs(5), future)
            .await
            .unwrap();
    }
}
