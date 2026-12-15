//! Downloads the pinned speech model once, resuming partial files, and checks every byte.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::manifest::{
    FILES, ModelFile, Resume, mark_ready, part_path, resume, total_bytes, url, verified,
};

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        // A stalled connection fails instead of hanging; the next try resumes.
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// Fills `dir` with the verified model; `progress(done, total)` reports bytes as they arrive.
pub fn download(dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("Couldn't create {}: {err}", dir.display()))?;
    if !std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return Err("Can't use this speech model folder.".into());
    }
    let agent = agent();
    let total = total_bytes();
    let mut finished = 0;
    for file in &FILES {
        let target = dir.join(file.name);
        if verified(&target, file) {
            finished += file.size;
            progress(finished, total);
            continue;
        }
        fetch(&agent, dir, file, &|got| progress(finished + got, total))?;
        finished += file.size;
    }
    mark_ready(dir).map_err(|err| format!("Couldn't save the speech model: {err}"))
}

fn fetch(
    agent: &ureq::Agent,
    dir: &Path,
    file: &ModelFile,
    progress: &dyn Fn(u64),
) -> Result<(), String> {
    let part = part_path(dir, file);
    let have = match std::fs::symlink_metadata(&part) {
        Ok(meta) if meta.is_file() => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        _ => return Err("Can't use this partial speech model file.".into()),
    };
    let start = match resume(have, file.size) {
        Resume::From(at) => at,
        Resume::Complete => file.size,
        Resume::Restart => 0,
    };
    if start < file.size {
        let mut request = agent.get(url(file));
        if start > 0 {
            request = request.header("Range", format!("bytes={start}-"));
        }
        let mut response = request
            .call()
            .map_err(|err| format!("Couldn't download the speech model: {err}"))?;
        // A server that ignores the range sends the whole file again.
        let range = response
            .headers()
            .get("Content-Range")
            .and_then(|v| v.to_str().ok());
        let start =
            super::manifest::response_offset(response.status().as_u16(), range, start, file.size)
                .ok_or("Unexpected speech model download range.")?;
        let mut out = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(start == 0)
            .append(start > 0)
            .open(&part)
            .map_err(|err| format!("Couldn't save the speech model: {err}"))?;
        let mut body = response.body_mut().as_reader();
        let mut buffer = vec![0; 1 << 20];
        let mut got = start;
        loop {
            let read = body
                .read(&mut buffer)
                .map_err(|err| format!("The speech model download stopped: {err}"))?;
            if read == 0 {
                break;
            }
            got += read as u64;
            if got > file.size {
                break;
            }
            out.write_all(&buffer[..read])
                .map_err(|err| format!("Couldn't save the speech model: {err}"))?;
            progress(got);
        }
        out.flush()
            .map_err(|err| format!("Couldn't save the speech model: {err}"))?;
    }
    let size = std::fs::metadata(&part).map_or(0, |meta| meta.len());
    if size < file.size {
        return Err("Speech model download interrupted.".into());
    }
    if !verified(&part, file) {
        let _ = std::fs::remove_file(&part);
        return Err("Model download damaged. Hold Ctrl+Win to retry.".to_string());
    }
    std::fs::rename(&part, dir.join(file.name))
        .map_err(|err| format!("Couldn't save the speech model: {err}"))
}
