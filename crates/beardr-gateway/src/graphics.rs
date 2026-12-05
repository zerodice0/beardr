//! The graphics-only subset of the herdr 0.9.5 gen-1 surface protocol.
//!
//! Negotiate full surfaces, then skip the cell grid instead of allocating a second terminal.
//! Wire layout reference: herdr v0.9.5 src/protocol/{wire,endpoint}.rs.

use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::host::Herdr;

pub const CELL_WIDTH: u32 = 8;
pub const CELL_HEIGHT: u32 = 16;
const MAX_FRAME: usize = 32 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 3 * 1024 * 1024;
const MAX_PLACEMENTS: usize = 4096;
const MAX_DIMENSION: u32 = 4096;

pub async fn connect(herdr: &Herdr, terminal_id: &str) -> Result<(UnixStream, String)> {
    let pane = herdr
        .pane_for_terminal(terminal_id)
        .await?
        .context("missing pane")?;
    let reply = herdr
        .rpc("pane.layout", json!({"pane_id":pane.pane_id}))
        .await?;
    let area = &reply["layout"]["area"];
    let cols = area["width"]
        .as_u64()
        .filter(|n| (1..=500).contains(n))
        .context("invalid layout width")?;
    let rows = area["height"]
        .as_u64()
        .filter(|n| (1..=300).contains(n))
        .context("invalid layout height")?;

    // remote-client-bridge is a stdio proxy for this socket, but may start a
    // server if one isn't running. Connect only to the already-running local session.
    let stem = herdr
        .socket
        .file_stem()
        .and_then(|name| name.to_str())
        .context("invalid API socket name")?;
    let socket = herdr.socket.with_file_name(format!("{stem}-client.sock"));
    let mut stream = crate::host::connect_herdr_socket(&socket).await?;
    let hello = json!({
        "generation":1, "cell_width_px":CELL_WIDTH, "cell_height_px":CELL_HEIGHT,
        "surface_size":{"cols":cols,"rows":rows}, "pixel_mouse":false,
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
    Ok((stream, pane.pane_id))
}

pub async fn frame(stream: &mut UnixStream, buf: &mut Vec<u8>) -> Result<()> {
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
    fn grid(&mut self) -> Result<()> {
        let count = self.count()?;
        ensure!(count <= 500 * 300, "too many herdr cells");
        for _ in 0..count {
            self.bytes()?; // symbol
            self.skip(3)?; // foreground, background and modifiers
            self.flag()?;
            if self.flag()? {
                self.number()?;
            } // hyperlink index
        }
        self.skip(2)?; // grid size
        if self.flag()? {
            self.skip(2)?;
            self.flag()?;
            self.byte()?; // cursor shape
        }
        for _ in 0..self.count()? {
            self.bytes()?;
        } // hyperlinks
        self.bytes()?; // direct graphics (not negotiated)
        Ok(())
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
                2 => width as u64 * height as u64 * 4 <= MAX_IMAGE_BYTES as u64,
                _ => false,
            };
        Ok(image.filter(|_| valid).map(|image| AssetKey {
            id: format!("{image}:{width}:{height}:{format}:{byte_length}:{fingerprint}"),
            width,
            height,
            format,
            byte_length,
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
    assets: Vec<AssetKey>,
    placements: Vec<Placement>,
    retained: Vec<String>,
}

pub struct Scene<'a> {
    meta: Metadata,
    pixels: Vec<&'a [u8]>,
}

impl Scene<'_> {
    pub fn encode(&self, previous: &mut Vec<u8>) -> Result<Option<Vec<u8>>> {
        let meta = serde_json::to_vec(&self.meta)?;
        ensure!(
            meta.len() <= MAX_METADATA_BYTES,
            "too much graphics metadata"
        );
        if meta == *previous && self.pixels.is_empty() {
            return Ok(None);
        }
        // A later frame containing the same scene but no new assets is also a duplicate.
        // (One redundant metadata-only frame after a new asset is harmless.)
        let mut data =
            Vec::with_capacity(4 + meta.len() + self.pixels.iter().map(|p| p.len()).sum::<usize>());
        data.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        data.extend_from_slice(&meta);
        for bytes in &self.pixels {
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
    r.grid()?;
    let mut inner = None;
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
        r.skip(2)?; // pixel dimensions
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
        assets: vec![],
        placements: vec![],
        retained: vec![],
    };
    let mut pixels = Vec::new();
    let mut pixel_bytes = 0;
    for _ in 0..r.count()? {
        let key = r.asset_key(pane)?;
        let bytes = r.bytes()?;
        if let Some(key) = key.filter(|key| key.byte_length == bytes.len() as u64 && meta.visible) {
            if pixel_bytes + bytes.len() <= MAX_IMAGE_BYTES && pixels.len() < MAX_PLACEMENTS {
                pixel_bytes += bytes.len();
                pixels.push(bytes);
                meta.assets.push(key);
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
                || offset_x >= CELL_WIDTH
                || offset_y >= CELL_HEIGHT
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
    Ok(Some(Scene { meta, pixels }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let encoded = scene.encode(&mut Vec::new()).unwrap().unwrap();
        let len = u32::from_le_bytes(encoded[..4].try_into().unwrap()) as usize;
        assert_eq!(&encoded[4 + len..], b"a\0\0\xff");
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
}
