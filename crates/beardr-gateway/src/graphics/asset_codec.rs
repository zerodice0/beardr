//! Decides whether a raw RGB/RGBA asset is worth sending as a zlib stream.
//!
//! The wire format is unchanged: an asset is either sent raw or as one RFC 1950 stream.
//! This module only avoids spending CPU (here and in the client's inflater) on assets
//! that would barely shrink.

use anyhow::Result;
use flate2::{Compress, Compression, FlushCompress, Status};

/// An asset is sent compressed only if it saves at least 1/8 of its raw size.
/// A smaller saving costs the client an inflate and the gateway a full pass for
/// roughly the time the saved bytes would take on a fast link.
const MIN_SAVED_DIVISOR: usize = 8;
/// Below this size compressing outright costs about as much as sampling would.
const SAMPLING_MIN_BYTES: usize = 256 * 1024;
const SAMPLE_SEGMENTS: usize = 8;
const SAMPLE_SEGMENT_BYTES: usize = 4096;
/// Skip the full pass only when the sample saves less than 1/20: well under the
/// final threshold, so a sampling error cannot drop an asset that would qualify.
const SAMPLE_MIN_SAVED_DIVISOR: usize = 20;

/// Returns the zlib stream when it is small enough to be worth sending.
pub fn compress(pixels: &[u8], level: u32) -> Result<Option<Vec<u8>>> {
    Ok(compress_counted(pixels, level)?.0)
}

/// Same as [`compress`], also returning how many input bytes went through the deflater.
pub fn compress_counted(pixels: &[u8], level: u32) -> Result<(Option<Vec<u8>>, usize)> {
    let limit = pixels.len() - pixels.len() / MIN_SAVED_DIVISOR;
    let mut codec = Compress::new(Compression::new(level), true);
    let mut fed = 0;
    if pixels.len() >= SAMPLING_MIN_BYTES {
        let (gains, sampled) = sample_gains(&mut codec, pixels)?;
        fed += sampled;
        if !gains {
            return Ok((None, fed));
        }
        codec.reset();
    }
    // A stream that does not finish inside `limit` bytes is not worth sending,
    // so the output buffer's size also ends the pass early.
    let mut output = Vec::with_capacity(limit);
    let status = codec.compress_vec(pixels, &mut output, FlushCompress::Finish)?;
    fed += codec.total_in() as usize;
    let accepted = status == Status::StreamEnd && output.len() <= limit;
    Ok((accepted.then_some(output), fed))
}

/// Compresses evenly spaced segments independently; false when none of them shrinks enough.
fn sample_gains(codec: &mut Compress, pixels: &[u8]) -> Result<(bool, usize)> {
    let (mut input, mut output) = (0, 0);
    let mut scratch = Vec::with_capacity(SAMPLE_SEGMENT_BYTES + 64);
    for index in 0..SAMPLE_SEGMENTS {
        let start = (pixels.len() - SAMPLE_SEGMENT_BYTES) * index / (SAMPLE_SEGMENTS - 1);
        let segment = &pixels[start..start + SAMPLE_SEGMENT_BYTES];
        codec.reset();
        scratch.clear();
        let status = codec.compress_vec(segment, &mut scratch, FlushCompress::Finish)?;
        input += segment.len();
        output += if status == Status::StreamEnd {
            scratch.len().min(segment.len())
        } else {
            segment.len()
        };
    }
    Ok((input - output >= input / SAMPLE_MIN_SAVED_DIVISOR, input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    // Deterministic noise: xorshift, no dependency on the rand crate's stream.
    fn noise(len: usize, mut state: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state >> 32) as u8
            })
            .collect()
    }

    fn inflate(stream: &[u8]) -> Vec<u8> {
        let mut restored = Vec::new();
        flate2::read::ZlibDecoder::new(stream)
            .read_to_end(&mut restored)
            .unwrap();
        restored
    }

    #[test]
    fn incompressible_large_asset_is_skipped_after_the_sample_only() {
        let pixels = noise(4 * 1024 * 1024, 0x9e3779b97f4a7c15);
        let (packed, fed) = compress_counted(&pixels, 3).unwrap();
        assert!(packed.is_none());
        // Before sampling, the whole asset went through the deflater.
        assert_eq!(fed, SAMPLE_SEGMENTS * SAMPLE_SEGMENT_BYTES);
    }

    #[test]
    fn compressible_large_asset_still_round_trips_after_sampling() {
        let pixels: Vec<u8> = (0..1024 * 1024)
            .flat_map(|i| [(i % 251) as u8, 7, 9, 255])
            .collect();
        let (packed, fed) = compress_counted(&pixels, 3).unwrap();
        let packed = packed.expect("a repeating gradient compresses well");
        assert!(packed.len() < pixels.len() / 8);
        assert_eq!(fed, SAMPLE_SEGMENTS * SAMPLE_SEGMENT_BYTES + pixels.len());
        assert_eq!(inflate(&packed), pixels);
    }

    #[test]
    fn mostly_flat_asset_with_a_noisy_region_is_not_mistaken_for_noise() {
        let mut pixels = vec![0u8; 2 * 1024 * 1024];
        let middle = pixels.len() * 3 / 8;
        pixels[middle..middle + 512 * 1024].copy_from_slice(&noise(512 * 1024, 7));
        let packed = compress(&pixels, 3)
            .unwrap()
            .expect("three quarters of the asset is flat");
        assert_eq!(inflate(&packed), pixels);
    }

    #[test]
    fn small_assets_skip_sampling_and_keep_the_minimum_saving() {
        let flat = vec![0x42; 64 * 1024];
        let (packed, fed) = compress_counted(&flat, 3).unwrap();
        assert_eq!(inflate(&packed.unwrap()), flat);
        assert_eq!(fed, flat.len());
        let random = noise(64 * 1024, 11);
        assert!(compress(&random, 3).unwrap().is_none());
    }

    #[test]
    fn savings_below_one_eighth_are_sent_raw() {
        // One byte in sixteen is noise, the rest zero.
        let sparse: Vec<u8> = noise(128 * 1024, 5)
            .into_iter()
            .enumerate()
            .map(|(i, byte)| if i % 16 == 0 { byte } else { 0 })
            .collect();
        let packed = compress(&sparse, 3)
            .unwrap()
            .expect("1/16 noisy bytes compress well");
        assert!(packed.len() <= sparse.len() - sparse.len() / MIN_SAVED_DIVISOR);
        let dense: Vec<u8> = noise(128 * 1024, 5)
            .into_iter()
            .enumerate()
            .map(|(i, byte)| if i % 16 < 15 { byte } else { 0 })
            .collect();
        // 15/16 noise saves under 1/8 at best.
        assert!(compress(&dense, 3).unwrap().is_none());
    }
}
