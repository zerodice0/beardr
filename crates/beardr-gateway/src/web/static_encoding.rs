//! Precompressed sibling selection for the frontend bundle.
//!
//! The build writes `<asset>.br` and `<asset>.gz` next to compressible files.
//! A request gets one of them only when its `Accept-Encoding` allows it, so an
//! older bundle without siblings keeps serving the original bytes.

use std::path::{Path, PathBuf};

use axum::http::{header, HeaderMap};

/// Extensions the frontend build compresses. Everything else is served as is.
pub(super) fn is_compressible(path: &Path) -> bool {
    path != Path::new("index.html")
        && matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("js" | "mjs" | "css" | "wasm" | "svg" | "json" | "webmanifest")
        )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    pub(super) fn token(self) -> &'static str {
        match self {
            Self::Brotli => "br",
            Self::Gzip => "gzip",
        }
    }

    pub(super) fn sibling(self, path: &Path) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(match self {
            Self::Brotli => ".br",
            Self::Gzip => ".gz",
        });
        PathBuf::from(name)
    }
}

/// Acceptable precompressed encodings in preference order: the higher quality
/// value first, Brotli on a tie. `q=0` refuses an encoding and `*` covers the
/// encodings the header does not name.
pub(super) fn acceptable(headers: &HeaderMap) -> Vec<Encoding> {
    let (mut brotli, mut gzip, mut other) = (None, None, None);
    for value in headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else { continue };
        for item in value.split(',') {
            let mut parts = item.split(';');
            let name = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let mut quality = 1.0_f32;
            for param in parts {
                if let Some((key, number)) = param.split_once('=') {
                    if key.trim().eq_ignore_ascii_case("q") {
                        quality = number.trim().parse().unwrap_or(0.0);
                    }
                }
            }
            let slot = match name.as_str() {
                "br" => &mut brotli,
                "gzip" | "x-gzip" => &mut gzip,
                "*" => &mut other,
                _ => continue,
            };
            // The first mention of an encoding wins if a client repeats it.
            slot.get_or_insert(quality);
        }
    }
    let mut accepted = Vec::new();
    for (encoding, quality) in [
        (Encoding::Brotli, brotli.or(other)),
        (Encoding::Gzip, gzip.or(other)),
    ] {
        if let Some(quality) = quality.filter(|quality| *quality > 0.0) {
            accepted.push((encoding, quality));
        }
    }
    // The sort is stable, so equal quality keeps Brotli first.
    accepted.sort_by(|a, b| b.1.total_cmp(&a.1));
    accepted.into_iter().map(|(encoding, _)| encoding).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(values: &[&str]) -> Vec<Encoding> {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::ACCEPT_ENCODING, value.parse().unwrap());
        }
        acceptable(&headers)
    }

    #[test]
    fn preference_follows_quality_then_brotli() {
        use Encoding::{Brotli, Gzip};
        assert_eq!(pick(&["gzip, br"]), [Brotli, Gzip]);
        assert_eq!(pick(&["gzip;q=0.9, br;q=0.4"]), [Gzip, Brotli]);
        assert_eq!(pick(&["gzip", "br;q=0"]), [Gzip]);
        assert_eq!(pick(&["*;q=0.1, gzip"]), [Gzip, Brotli]);
        assert_eq!(pick(&["x-gzip ; Q = 1"]), [Gzip]);
        assert!(pick(&["identity, deflate, br;q=0, gzip;q=0.000"]).is_empty());
        assert!(pick(&[]).is_empty());
    }

    #[test]
    fn siblings_and_compressible_types() {
        assert_eq!(
            Encoding::Brotli.sibling(Path::new("assets/a-X.js")),
            Path::new("assets/a-X.js.br")
        );
        assert_eq!(
            Encoding::Gzip.sibling(Path::new("a.wasm")),
            Path::new("a.wasm.gz")
        );
        assert!(is_compressible(Path::new("assets/a.wasm")));
        assert!(is_compressible(Path::new("sw.js")));
        assert!(!is_compressible(Path::new("index.html")));
        assert!(!is_compressible(Path::new("a.woff2")));
        assert!(!is_compressible(Path::new("a.js.br")));
    }
}
