//! File hashes as written in manifests: `sha1:<40 hex>` or `blake3:<64 hex>`.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use sha1::{Digest, Sha1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algo {
    Sha1,
    Blake3,
}

impl Algo {
    pub fn name(self) -> &'static str {
        match self {
            Algo::Sha1 => "sha1",
            Algo::Blake3 => "blake3",
        }
    }

    fn hex_len(self) -> usize {
        match self {
            Algo::Sha1 => 40,
            Algo::Blake3 => 64,
        }
    }
}

/// Splits `"sha1:abc..."` into the algorithm and lowercase hex; `None` if malformed.
pub fn parse(spec: &str) -> Option<(Algo, String)> {
    let (algo, hex) = spec.split_once(':')?;
    let algo = match algo {
        "sha1" => Algo::Sha1,
        "blake3" => Algo::Blake3,
        _ => return None,
    };
    (hex.len() == algo.hex_len() && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (algo, hex.to_ascii_lowercase()))
}

/// Lowercase hex digest of a file.
pub fn file(algo: Algo, path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    match algo {
        Algo::Sha1 => {
            let mut h = Sha1::new();
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(hex(&h.finalize()))
        }
        Algo::Blake3 => {
            let mut h = blake3::Hasher::new();
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(h.finalize().to_hex().to_string())
        }
    }
}

/// `"<algo>:<hex>"` for a file.
pub fn spec(algo: Algo, path: &Path) -> io::Result<String> {
    Ok(format!("{}:{}", algo.name(), file(algo, path)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_and_parses() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        std::fs::write(&p, "abc").unwrap();
        assert_eq!(
            file(Algo::Sha1, &p).unwrap(),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            file(Algo::Blake3, &p).unwrap(),
            "6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
        assert_eq!(parse(&spec(Algo::Sha1, &p).unwrap()).unwrap().0, Algo::Sha1);
        assert!(parse("md5:abc").is_none());
        assert!(parse("sha1:abc").is_none());
    }
}
