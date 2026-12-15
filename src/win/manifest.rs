//! The speech model's files, pinned to one Hugging Face commit and checked by SHA-256.

use std::io::Read;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const REPO: &str = "istupakov/parakeet-tdt-0.6b-v3-onnx";
pub const COMMIT: &str = "8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce";
// Written last, so a half-finished download is never mistaken for a ready model.
const MARKER: &str = "verified.txt";

pub struct ModelFile {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

// The names transcribe-rs loads for Parakeet with int8 quantization.
pub const FILES: [ModelFile; 4] = [
    ModelFile {
        name: "encoder-model.int8.onnx",
        size: 652_183_999,
        sha256: "6139d2fa7e1b086097b277c7149725edbab89cc7c7ae64b23c741be4055aff09",
    },
    ModelFile {
        name: "decoder_joint-model.int8.onnx",
        size: 18_202_004,
        sha256: "eea7483ee3d1a30375daedc8ed83e3960c91b098812127a0d99d1c8977667a70",
    },
    ModelFile {
        name: "nemo128.onnx",
        size: 139_764,
        sha256: "a9fde1486ebfcc08f328d75ad4610c67835fea58c73ba57e3209a6f6cf019e9f",
    },
    ModelFile {
        name: "vocab.txt",
        size: 93_939,
        sha256: "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    },
];

pub fn model_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("parakeet-tdt-0.6b-v3-int8")
}

pub fn url(file: &ModelFile) -> String {
    format!(
        "https://huggingface.co/{REPO}/resolve/{COMMIT}/{}",
        file.name
    )
}

pub fn total_bytes() -> u64 {
    FILES.iter().map(|file| file.size).sum()
}

pub fn part_path(dir: &Path, file: &ModelFile) -> PathBuf {
    dir.join(format!("{}.part", file.name))
}

pub fn verified(path: &Path, file: &ModelFile) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == file.size)
        && std::fs::File::open(path)
            .and_then(sha256_hex)
            .is_ok_and(|hash| hash == file.sha256)
}

// Just a cheap hint for startup; the worker verifies all bytes before loading.
pub fn is_ready(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(MARKER)).is_ok_and(|marker| marker.trim() == COMMIT)
        && FILES.iter().all(|file| {
            std::fs::symlink_metadata(dir.join(file.name))
                .is_ok_and(|meta| meta.is_file() && meta.len() == file.size)
        })
}

pub fn mark_ready(dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let nonce = getrandom::u64().map_err(|err| std::io::Error::other(err.to_string()))?;
    let staging = dir.join(format!("verified-{nonce}.tmp"));
    let mut file = std::fs::File::create_new(&staging)?;
    file.write_all(COMMIT.as_bytes())?;
    drop(file);
    std::fs::rename(staging, dir.join(MARKER))
}

/// What to do with a partial download already on disk.
#[derive(Debug, PartialEq, Eq)]
pub enum Resume {
    /// Ask the server for the bytes from here on.
    From(u64),
    /// Already the full size; only the hash check is left.
    Complete,
    /// Bigger than the real file: something else wrote it, so start over.
    Restart,
}

pub fn resume(have: u64, size: u64) -> Resume {
    match have.cmp(&size) {
        std::cmp::Ordering::Less => Resume::From(have),
        std::cmp::Ordering::Equal => Resume::Complete,
        std::cmp::Ordering::Greater => Resume::Restart,
    }
}

pub fn response_offset(status: u16, range: Option<&str>, start: u64, size: u64) -> Option<u64> {
    match status {
        200 => Some(0),
        206 if start < size
            && range == Some(format!("bytes {start}-{}/{size}", size - 1).as_str()) =>
        {
            Some(start)
        }
        _ => None,
    }
}

pub fn sha256_hex(mut reader: impl Read) -> std::io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        use std::fmt::Write;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests {
    use super::{
        FILES, Resume, is_ready, mark_ready, model_dir, resume, sha256_hex, total_bytes, url,
    };

    #[test]
    fn hashes_match_the_standard_vectors() {
        assert_eq!(
            sha256_hex(&b"abc"[..]).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&b""[..]).unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn manifest_is_pinned_and_about_670_mb() {
        let total = total_bytes();
        assert!((660_000_000..680_000_000).contains(&total), "{total}");
        for file in &FILES {
            assert_eq!(file.sha256.len(), 64);
            assert!(url(file).contains("/resolve/8f23f0c03c8761650bdb5b40aaf3e40d2c15f1ce/"));
            assert!(url(file).ends_with(file.name));
        }
    }

    #[test]
    fn equal_size_is_not_a_verified_cache_hit() {
        let file = super::ModelFile {
            name: "tiny",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        let path = std::env::temp_dir().join(format!("model-test-{}", getrandom::u64().unwrap()));
        std::fs::write(&path, b"abc").unwrap();
        assert!(super::verified(&path, &file));
        std::fs::write(&path, b"abd").unwrap();
        assert!(!super::verified(&path, &file));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn partial_files_resume_or_restart() {
        assert_eq!(super::response_offset(200, None, 4, 10), Some(0));
        assert_eq!(
            super::response_offset(206, Some("bytes 4-9/10"), 4, 10),
            Some(4)
        );
        assert_eq!(
            super::response_offset(206, Some("bytes 2-9/10"), 4, 10),
            None
        );
        assert_eq!(super::response_offset(206, None, 4, 10), None);
        assert_eq!(super::response_offset(416, None, 4, 10), None);
        assert_eq!(resume(0, 10), Resume::From(0));
        assert_eq!(resume(4, 10), Resume::From(4));
        assert_eq!(resume(10, 10), Resume::Complete);
        assert_eq!(resume(11, 10), Resume::Restart);
    }

    #[test]
    fn ready_needs_every_file_and_the_marker() {
        let base = std::env::temp_dir().join(format!("bitties-model-test-{}", std::process::id()));
        let dir = model_dir(&base);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_ready(&dir));
        for file in &FILES {
            let handle = std::fs::File::create(dir.join(file.name)).unwrap();
            handle.set_len(file.size).unwrap();
        }
        assert!(!is_ready(&dir), "files alone aren't verified");
        mark_ready(&dir).unwrap();
        assert!(is_ready(&dir));
        std::fs::File::create(dir.join(FILES[2].name)).unwrap();
        assert!(!is_ready(&dir), "a truncated file means not ready");
        let _ = std::fs::remove_dir_all(base);
    }
}
