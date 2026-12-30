//! Docker containers and Ollama models: things that hold lots of memory but
//! should be stopped through their own tools, not by killing processes.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

#[derive(Debug, Clone, Default)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub cpu: f32,
    pub memory: u64,
    /// Compose project, if it belongs to one.
    pub project: Option<String>,
    /// Unix seconds when it was started.
    pub started_at: Option<u64>,
    /// Network + disk bytes moved since it started (cumulative).
    pub io: u64,
    pub auto_remove: bool,
}

#[derive(Debug, Clone)]
pub struct LoadedModel {
    pub name: String,
    pub size: u64,
    /// Seconds until Ollama unloads it by itself, if known.
    pub expires_in: Option<i64>,
}

/// GUI apps don't inherit the shell's PATH, so look in the usual places.
fn find_docker() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "macos")]
    {
        candidates.extend(
            [
                "/usr/local/bin/docker",
                "/opt/homebrew/bin/docker",
                "/Applications/Docker.app/Contents/Resources/bin/docker",
                "/Applications/OrbStack.app/Contents/MacOS/xbin/docker",
            ]
            .map(PathBuf::from),
        );
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(home).join(".orbstack/bin/docker"));
        }
    }
    #[cfg(windows)]
    {
        if let Ok(pf) = std::env::var("ProgramFiles") {
            candidates.push(PathBuf::from(pf).join("Docker\\Docker\\resources\\bin\\docker.exe"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            candidates.extend(std::env::split_paths(&path).map(|d| d.join("docker.exe")));
        }
    }
    #[cfg(target_os = "linux")]
    candidates.extend(
        [
            "/usr/bin/docker",
            "/usr/local/bin/docker",
            "/snap/bin/docker",
        ]
        .map(PathBuf::from),
    );
    candidates.into_iter().find(|p| p.is_file())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Docker {
    program: PathBuf,
    pub context: String,
    host: String,
    engine: String,
    pub desktop: bool,
}

const DOCKER_CHANGED: &str = "Docker changed or is unavailable. Scan again.";

fn local_endpoint(host: &str) -> bool {
    host.strip_prefix("unix:///").is_some_and(|p| !p.is_empty())
        || host
            .strip_prefix("npipe:////./pipe/")
            .is_some_and(|p| !p.is_empty() && !p.contains(['/', '\\']))
}

impl Docker {
    pub fn current() -> Option<Self> {
        let program = find_docker()?;
        let mut cmd = Command::new(&program);
        cmd.args([
            "context",
            "inspect",
            "--format",
            "{{.Name}}\t{{.Endpoints.docker.Host}}",
        ]);
        let endpoint = run_command(cmd, Duration::from_secs(4)).ok()?;
        let (context, host) = endpoint.trim_end().split_once('\t')?;
        if !local_endpoint(host)
            || context.is_empty()
            || context.len() > 80
            || !context
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return None;
        }
        let mut docker = Self {
            program,
            context: context.into(),
            host: host.into(),
            engine: String::new(),
            desktop: false,
        };
        let details = run(
            &docker,
            &["info", "--format", "{{.ID}}\t{{.OperatingSystem}}"],
            Duration::from_secs(5),
        )
        .ok()?;
        let (engine, os) = details.trim_end().split_once('\t')?;
        if engine.is_empty()
            || !engine
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-:".contains(&b))
        {
            return None;
        }
        docker.engine = engine.into();
        docker.desktop = os == "Docker Desktop";
        Some(docker)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(&self.program);
        // Pin the socket even if the user changes contexts between the check and the action.
        cmd.env_remove("DOCKER_CONTEXT")
            .env_remove("DOCKER_HOST")
            .env_remove("BUILDX_BUILDER")
            .args(["--host", &self.host])
            .args(args);
        cmd
    }

    pub fn verify(&self) -> Result<(), String> {
        self.check_identity(Self::current().as_ref())
    }

    fn check_identity(&self, live: Option<&Self>) -> Result<(), String> {
        if live != Some(self) {
            return Err(DOCKER_CHANGED.into());
        }
        Ok(())
    }
}

fn run(docker: &Docker, args: &[&str], timeout: Duration) -> Result<String, String> {
    run_command(docker.command(args), timeout)
}

/// Runs a prepared command (no stdin, stderr dropped) and returns its
/// output, killing it if it takes longer than `timeout`.
pub(crate) fn run_command(cmd: Command, timeout: Duration) -> Result<String, String> {
    run_command_limited(cmd, timeout, 4 * 1024 * 1024)
}

/// `run_command` with a different cap on how much output is read. Output
/// past the cap is an error, never silently cut short.
pub(crate) fn run_command_limited(
    cmd: Command,
    timeout: Duration,
    max_bytes: u64,
) -> Result<String, String> {
    let (ok, out) = run_command_raw(cmd, timeout, max_bytes)?;
    if !ok {
        return Err("command failed".into());
    }
    String::from_utf8(out).map_err(|_| "unreadable output".to_string())
}

/// Runs a command and returns whether it succeeded plus its raw output.
/// Errors only when it couldn't start, took too long or said too much.
pub(crate) fn run_command_raw(
    mut cmd: Command,
    timeout: Duration,
    max_bytes: u64,
) -> Result<(bool, Vec<u8>), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().ok_or("no output")?;
    // Read on a helper thread so a chatty program can't fill the pipe and stall.
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        // One byte over the cap tells a full read from a cut-off one.
        let read = stdout.take(max_bytes + 1).read_to_end(&mut out);
        read.map(|_| out)
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let out = reader
                    .join()
                    .map_err(|_| "couldn't read output")?
                    .map_err(|e| e.to_string())?;
                if out.len() as u64 > max_bytes {
                    return Err("too much output".into());
                }
                return Ok((status.success(), out));
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("timed out".into());
            }
        }
    }
}

#[derive(Deserialize)]
struct PsLine {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Names")]
    names: String,
    #[serde(rename = "Image")]
    image: String,
    #[serde(rename = "Labels", default)]
    labels: String,
}

#[derive(Deserialize)]
struct StatsLine {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "CPUPerc", default)]
    cpu: String,
    #[serde(rename = "MemUsage", default)]
    mem: String,
    #[serde(rename = "NetIO", default)]
    net: String,
    #[serde(rename = "BlockIO", default)]
    block: String,
}

#[derive(Deserialize)]
struct DfLine {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Reclaimable", default)]
    reclaimable: String,
}

/// One Docker size: "12.5MiB", "1.2kB", "3.4GB", "0B". Docker prints memory in
/// binary units (MiB) and traffic/disk in decimal ones (kB, MB, GB).
pub fn parse_size(s: &str) -> u64 {
    checked_size(s).unwrap_or(0)
}

fn checked_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let idx = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let (num, unit) = s.split_at(idx);
    let n: f64 = num.trim().parse().ok()?;
    let mult = match unit.trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0_f64.powi(3),
        "TiB" => 1024.0_f64.powi(4),
        _ => return None,
    };
    let bytes = n * mult;
    (bytes.is_finite() && bytes >= 0.0 && bytes < u64::MAX as f64).then(|| bytes.round() as u64)
}

/// "12.5MiB / 7.6GiB" -> the first number (memory used).
fn parse_mem(s: &str) -> u64 {
    parse_size(s.split('/').next().unwrap_or(""))
}

/// "1.2kB / 3.4MB" -> both sides added (in + out).
fn parse_pair_sum(s: &str) -> Option<u64> {
    let (a, b) = s.split_once('/')?;
    checked_size(a)?.checked_add(checked_size(b)?)
}

/// "2026-10-12T03:04:05.123456789Z" -> Unix seconds.
fn parse_started(s: &str) -> Option<u64> {
    let secs = parse_rfc3339_secs(s.trim())?;
    (secs > 0).then_some(secs as u64)
}

fn compose_project(labels: &str) -> Option<String> {
    labels
        .split(',')
        .find_map(|kv| kv.strip_prefix("com.docker.compose.project="))
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

/// "Total reclaimed space: 1.234GB" (or buildx's "Total:\t1.2GB") -> bytes.
fn parse_reclaimed(out: &str) -> u64 {
    out.lines()
        .rev()
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix("Total reclaimed space:")
                .or_else(|| l.strip_prefix("Total:"))
                .map(parse_size)
        })
        .unwrap_or(0)
}

pub fn is_container_id(id: &str) -> bool {
    (12..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn measured_containers(rows: Vec<PsLine>, stats: &str, inspected: &str) -> Option<Vec<Container>> {
    let mut samples = std::collections::HashMap::new();
    for line in stats.lines() {
        let sample: StatsLine = serde_json::from_str(line).ok()?;
        if samples.insert(sample.id.clone(), sample).is_some() {
            return None;
        }
    }
    let mut states = std::collections::HashMap::new();
    for line in inspected.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [id, started, auto, "running"] = fields.as_slice() else {
            return None;
        };
        if states
            .insert(*id, (parse_started(started)?, auto.parse::<bool>().ok()?))
            .is_some()
        {
            return None;
        }
    }
    rows.into_iter()
        .map(|row| {
            let sample = samples.remove(&row.id)?;
            let (started, auto_remove) = states.remove(row.id.as_str())?;
            let cpu = sample.cpu.strip_suffix('%')?.trim().parse::<f32>().ok()?;
            if !cpu.is_finite() || cpu < 0.0 || parse_mem(&sample.mem) == 0 {
                return None;
            }
            Some(Container {
                project: compose_project(&row.labels),
                id: row.id,
                name: row.names,
                image: row.image,
                cpu,
                memory: parse_mem(&sample.mem),
                started_at: Some(started),
                auto_remove,
                io: parse_pair_sum(&sample.net)?.checked_add(parse_pair_sum(&sample.block)?)?,
            })
        })
        .collect()
}

pub fn docker_containers(docker: &Docker) -> Option<Vec<Container>> {
    let ps = run(
        docker,
        &["ps", "--no-trunc", "--format", "{{json .}}"],
        Duration::from_secs(4),
    )
    .ok()?;
    let rows = ps
        .lines()
        .map(serde_json::from_str::<PsLine>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if rows
        .iter()
        .any(|row| row.id.len() != 64 || !is_container_id(&row.id))
    {
        return None;
    }
    if rows.is_empty() {
        return Some(Vec::new());
    }
    let stats = run(
        docker,
        &[
            "stats",
            "--no-stream",
            "--no-trunc",
            "--format",
            "{{json .}}",
        ],
        Duration::from_secs(8),
    )
    .ok()?;
    let mut args = vec![
        "container",
        "inspect",
        "--format",
        "{{.Id}} {{.State.StartedAt}} {{.HostConfig.AutoRemove}} {{.State.Status}}",
    ];
    args.extend(rows.iter().map(|row| row.id.as_str()));
    let inspected = run(docker, &args, Duration::from_secs(6)).ok()?;
    measured_containers(rows, &stats, &inspected)
}

/// What Docker could give back on disk.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DockerDisk {
    /// Build cache Docker can rebuild on demand (what `builder prune --all` frees).
    pub build_cache: u64,
    pub cache_ids: Vec<String>,
    /// Seconds since any build cache was last used (None = unknown).
    pub build_cache_idle: Option<u64>,
    /// Untagged ("dangling") images left over from rebuilds.
    pub dangling_images: u64,
    pub dangling_ids: Vec<String>,
    /// Older versions of images you also have newer versions of, unused.
    pub old_images: Vec<OldImage>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OldImage {
    pub id: String,
    pub reference: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct ImageLine {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Repository")]
    repository: String,
    #[serde(rename = "Tag")]
    tag: String,
    #[serde(rename = "Size", default)]
    size: String,
    #[serde(rename = "CreatedAt", default)]
    created_at: String,
    /// Containers (running or stopped) using it; "N/A" on older Docker.
    #[serde(rename = "Containers", default)]
    containers: String,
}

#[derive(Deserialize)]
struct CacheRecord {
    #[serde(rename = "ID")]
    id: String,
    #[serde(rename = "Reclaimable")]
    reclaimable: bool,
    #[serde(rename = "LastUsedAt", default)]
    last_used: Option<String>,
}

/// An image only counts as an old version this long after it was built.
const OLD_IMAGE_MIN_AGE: u64 = 30 * 86_400;

/// "2026-10-18 14:31:25 +0800 +08" (docker images CreatedAt) -> Unix seconds.
fn parse_image_created(s: &str) -> Option<u64> {
    let mut parts = s.split_whitespace();
    let (date, time, off) = (parts.next()?, parts.next()?, parts.next()?);
    let (sign, digits) = off.split_at(1);
    if !matches!(sign, "+" | "-") || digits.len() != 4 {
        return None;
    }
    let rfc = format!("{date}T{time}{sign}{}:{}", &digits[..2], &digits[2..]);
    parse_rfc3339_secs(&rfc)
        .filter(|t| *t > 0)
        .map(|t| t as u64)
}

/// Docker's "2 days ago" / "About an hour ago" -> seconds. None if unknown.
pub fn parse_ago(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    if s.starts_with("less than") {
        return Some(0);
    }
    let s = s.strip_prefix("about ").unwrap_or(&s);
    let mut it = s.split_whitespace();
    let n: u64 = match it.next()? {
        "a" | "an" => 1,
        x => x.parse().ok()?,
    };
    let unit = it.next()?;
    let mult = [
        ("second", 1),
        ("minute", 60),
        ("hour", 3_600),
        ("day", 86_400),
        ("week", 7 * 86_400),
        ("month", 30 * 86_400),
        ("year", 365 * 86_400),
    ]
    .iter()
    .find(|(u, _)| unit.starts_with(u))?
    .1;
    Some(n * mult)
}

/// Picks the old image versions that are safe to suggest: within one
/// repository, every image except the newest, built 30+ days ago, and not
/// used by any container (running or stopped). Pure, so it's testable.
fn pick_old_images(
    lines: &[ImageLine],
    used_ids: &std::collections::HashSet<String>,
    now: u64,
) -> Vec<OldImage> {
    use std::collections::HashMap;
    let mut by_repo: HashMap<&str, Vec<&ImageLine>> = HashMap::new();
    for l in lines {
        if l.repository == "<none>"
            || l.tag == "<none>"
            || !is_image_ref(&format!("{}:{}", l.repository, l.tag))
        {
            continue;
        }
        by_repo.entry(l.repository.as_str()).or_default().push(l);
    }
    let mut out = Vec::new();
    for imgs in by_repo.values() {
        let newest = imgs
            .iter()
            .filter_map(|l| parse_image_created(&l.created_at))
            .max();
        let Some(newest) = newest else { continue };
        // Ids that are the newest of the repo (under any tag) are always kept.
        let keep: std::collections::HashSet<&str> = imgs
            .iter()
            .filter(|l| parse_image_created(&l.created_at) == Some(newest))
            .map(|l| l.id.as_str())
            .collect();
        for l in imgs {
            let Some(created) = parse_image_created(&l.created_at) else {
                continue;
            };
            let in_use =
                used_ids.contains(&l.id) || l.containers.trim().parse::<u32>().is_ok_and(|n| n > 0);
            if keep.contains(l.id.as_str())
                || in_use
                || created >= newest
                || now.saturating_sub(created) < OLD_IMAGE_MIN_AGE
            {
                continue;
            }
            out.push(OldImage {
                id: l.id.clone(),
                reference: format!("{}:{}", l.repository, l.tag),
                size: parse_size(&l.size),
            });
        }
    }
    out.sort_by(|a, b| a.reference.cmp(&b.reference));
    out
}

/// A docker image reference we're willing to pass to `docker rmi`.
pub fn is_image_ref(r: &str) -> bool {
    !r.is_empty()
        && r.len() <= 256
        && !r.starts_with('-')
        && r.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/' | b':' | b'@')
        })
}

fn old_images_now(docker: &Docker, now: u64) -> Option<Vec<OldImage>> {
    let images = run(
        docker,
        &["images", "--no-trunc", "--format", "{{json .}}"],
        Duration::from_secs(10),
    )
    .ok()?;
    let lines = images
        .lines()
        .map(serde_json::from_str::<ImageLine>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    // Image ids used by every container, running or stopped.
    let mut used = std::collections::HashSet::new();
    let ids = run(
        docker,
        &["ps", "-a", "-q", "--no-trunc"],
        Duration::from_secs(6),
    )
    .ok()?;
    let ids: Vec<&str> = ids.lines().map(str::trim).collect();
    if ids.iter().any(|id| !is_container_id(id)) {
        return None;
    }
    if !ids.is_empty() {
        let mut args = vec!["inspect", "--format", "{{.Image}}"];
        args.extend(ids.iter().copied());
        // If we can't tell what's in use, suggest nothing (fail closed).
        let out = run(docker, &args, Duration::from_secs(8)).ok()?;
        if out.lines().count() != ids.len() || !out.lines().all(image_id) {
            return None;
        }
        used.extend(out.lines().map(|l| l.trim().to_string()));
    }
    let mut old = pick_old_images(&lines, &used, now);
    old.retain(|img| image_id(&img.id) && lines.iter().filter(|row| row.id == img.id).count() == 1);
    Some(old)
}

fn image_id(id: &str) -> bool {
    id.strip_prefix("sha256:")
        .is_some_and(|hash| hash.len() == 64 && is_container_id(hash))
}

fn dangling(docker: &Docker) -> Option<(u64, Vec<String>)> {
    let out = run(
        docker,
        &[
            "images",
            "--no-trunc",
            "--filter",
            "dangling=true",
            "--format",
            "{{.ID}} {{.Size}}",
        ],
        Duration::from_secs(8),
    )
    .ok()?;
    let mut ids = Vec::new();
    let mut bytes = 0u64;
    for line in out.lines() {
        let (id, size) = line.split_once(' ')?;
        if !image_id(id) {
            return None;
        }
        ids.push(id.to_string());
        bytes = bytes.checked_add(checked_size(size)?)?;
    }
    ids.sort();
    ids.dedup();
    Some((bytes, ids))
}

fn cache_records(docker: &Docker) -> Option<(Vec<String>, Option<u64>)> {
    let du = run(
        docker,
        &["buildx", "du", "--builder", "default", "--format", "json"],
        Duration::from_secs(10),
    )
    .ok()?;
    let mut records = Vec::new();
    let mut ages = Vec::new();
    for line in du.lines() {
        let record: CacheRecord = serde_json::from_str(line).ok()?;
        if record.reclaimable {
            ages.push(record.last_used.as_deref().and_then(|last| {
                parse_ago(last).or_else(|| {
                    parse_started(last).map(|at| super::app::now_secs().saturating_sub(at))
                })
            }));
            records.push(record.id);
        }
    }
    records.sort();
    let age = ages.into_iter().min().flatten();
    Some((records, age))
}

fn cache_filter(ids: &[String]) -> Option<String> {
    if ids.is_empty()
        || ids.iter().any(|id| {
            id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:".contains(&b))
        })
    {
        return None;
    }
    let filter = format!("id~=^({})$", ids.join("|"));
    (filter.len() < 24_000).then_some(filter)
}

pub fn docker_disk(docker: &Docker) -> Option<DockerDisk> {
    let df = run(
        docker,
        &["system", "df", "--format", "{{json .}}"],
        Duration::from_secs(15),
    )
    .ok()?;
    let mut disk = DockerDisk::default();
    for row in df
        .lines()
        .filter_map(|l| serde_json::from_str::<DfLine>(l).ok())
    {
        if row.kind == "Build Cache"
            && let Some((ids, age)) = cache_records(docker)
            && cache_filter(&ids).is_some()
        {
            disk.build_cache = parse_size(row.reclaimable.split('(').next().unwrap_or(""));
            disk.cache_ids = ids;
            disk.build_cache_idle = age;
        }
    }
    (disk.dangling_images, disk.dangling_ids) = dangling(docker).unwrap_or_default();
    disk.old_images = old_images_now(docker, super::app::now_secs()).unwrap_or_default();
    Some(disk)
}

pub fn docker_prune_build_cache(docker: &Docker, ids: &[String]) -> Result<u64, String> {
    let filter = cache_filter(ids).ok_or(DOCKER_CHANGED)?;
    if !cache_records(docker).is_some_and(|(current, _)| current == ids) {
        return Err(DOCKER_CHANGED.into());
    }
    docker.verify()?;
    let output = run(
        docker,
        &[
            "buildx",
            "prune",
            "--builder",
            "default",
            "--filter",
            &filter,
            "--force",
            "--all",
        ],
        Duration::from_secs(90),
    )?;
    let (left, _) = cache_records(docker).ok_or("Couldn't verify cache cleanup. Scan again.")?;
    if ids.iter().any(|id| left.binary_search(id).is_ok()) {
        return Err("Cache cleanup incomplete. Scan again.".into());
    }
    Ok(parse_reclaimed(&output))
}

fn images_size(docker: &Docker) -> Option<u64> {
    let df = run(
        docker,
        &["system", "df", "--format", "{{json .}}"],
        Duration::from_secs(15),
    )
    .ok()?;
    #[derive(Deserialize)]
    struct Row {
        #[serde(rename = "Type")]
        kind: String,
        #[serde(rename = "Size", default)]
        size: String,
    }
    df.lines()
        .filter_map(|l| serde_json::from_str::<Row>(l).ok())
        .find(|r| r.kind == "Images")
        .map(|r| parse_size(&r.size))
}

pub fn docker_remove_images(
    docker: &Docker,
    ids: &[String],
    old: Option<&[OldImage]>,
) -> Result<u64, String> {
    let before = images_size(docker);
    let current = if let Some(images) = old {
        let fresh = old_images_now(docker, super::app::now_secs()).ok_or(DOCKER_CHANGED)?;
        if fresh != images {
            return Err(DOCKER_CHANGED.into());
        }
        fresh.into_iter().map(|img| img.id).collect::<Vec<_>>()
    } else {
        dangling(docker).ok_or(DOCKER_CHANGED)?.1
    };
    if ids.is_empty() || current != ids || !ids.iter().all(|id| image_id(id)) {
        return Err(DOCKER_CHANGED.into());
    }
    docker.verify()?;
    let mut args = vec!["rmi", "--no-prune", "--"];
    args.extend(ids.iter().map(String::as_str));
    run(docker, &args, Duration::from_secs(60))
        .map_err(|_| "Image cleanup incomplete. Scan again.")?;
    Ok(match (before, images_size(docker)) {
        (Some(b), Some(a)) => b.saturating_sub(a),
        _ => 0,
    })
}

fn still_quiet(previous: &Container, current: &Container) -> bool {
    !previous.auto_remove
        && !current.auto_remove
        && current.id == previous.id
        && current.name == previous.name
        && previous.started_at.is_some()
        && current.started_at == previous.started_at
        && current.cpu < 1.0
        && previous.cpu < 1.0
        && current.io == previous.io
}

pub fn docker_stop(docker: &Docker, previous: &Container) -> Result<(), String> {
    let fresh = docker_containers(docker).ok_or("Can't confirm Docker activity. Scan again.")?;
    if !fresh.iter().any(|c| still_quiet(previous, c)) {
        return Err("Container changed or is active. Scan again.".into());
    }
    docker.verify()?;
    run(docker, &["stop", &previous.id], Duration::from_secs(30)).map(|_| ())
}

#[derive(Deserialize)]
struct PsResponse {
    #[serde(default)]
    models: Vec<PsModel>,
}

#[derive(Deserialize)]
struct PsModel {
    name: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    expires_at: Option<String>,
}

const OLLAMA: &str = "http://127.0.0.1:11434";

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(1500)))
        .max_redirects(0)
        .build()
        .into()
}

/// Models Ollama currently holds in memory. `None` when Ollama isn't running.
pub fn ollama_models() -> Option<Vec<LoadedModel>> {
    let mut resp = agent().get(&format!("{OLLAMA}/api/ps")).call().ok()?;
    let body: PsResponse = resp
        .body_mut()
        .with_config()
        .limit(1024 * 1024)
        .read_json()
        .ok()?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some(
        body.models
            .into_iter()
            .filter(|m| is_model_name(&m.name))
            .map(|m| LoadedModel {
                expires_in: m
                    .expires_at
                    .as_deref()
                    .and_then(parse_rfc3339_secs)
                    .map(|t| t - now),
                name: m.name,
                size: m.size,
            })
            .collect(),
    )
}

/// Ollama's documented way to unload a model right away: keep_alive = 0.
pub fn ollama_unload(name: &str) -> Result<(), String> {
    if !is_model_name(name) {
        return Err("Not a model name".into());
    }
    let body = serde_json::json!({ "model": name, "keep_alive": 0 });
    agent()
        .post(&format!("{OLLAMA}/api/generate"))
        .send_json(&body)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn is_model_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'/'))
}

/// Minimal RFC 3339 -> Unix seconds ("2026-10-19T10:15:30.123+02:00").
pub(crate) fn parse_rfc3339_secs(s: &str) -> Option<i64> {
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>());
    let (y, m, day) = (d.next()?.ok()?, d.next()?.ok()?, d.next()?.ok()?);
    let time_end = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (time, zone) = rest.split_at(time_end);
    let mut t = time.split(':');
    let (hh, mm) = (
        t.next()?.parse::<i64>().ok()?,
        t.next()?.parse::<i64>().ok()?,
    );
    let ss = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    let offset = match zone {
        "" | "Z" => 0,
        z => {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let mut parts = z[1..].split(':');
            let oh = parts.next()?.parse::<i64>().ok()?;
            let om = parts
                .next()
                .and_then(|p| p.parse::<i64>().ok())
                .unwrap_or(0);
            sign * (oh * 3600 + om * 60)
        }
    };
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hh * 3600 + mm * 60 + ss - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_needs_complete_live_stats_and_matching_identity() {
        let rows =
            || vec![serde_json::from_str(r#"{"ID":"abc","Names":"data","Image":"test"}"#).unwrap()];
        let stats = r#"{"ID":"abc","CPUPerc":"0.0%","MemUsage":"5MiB / 1GiB","NetIO":"0B / 1MB","BlockIO":"0B / 0B"}"#;
        let info = "abc 2026-10-12T03:04:05Z false running";
        for bad in [
            String::new(),
            stats.replace("abc", "ab"),
            stats.replace("0.0%", "--"),
            stats.replace("5MiB / 1GiB", "0B / 0B"),
            stats.replace("1MB", "?"),
            stats.replace("0B / 0B", ""),
        ] {
            assert!(measured_containers(rows(), &bad, info).is_none());
        }
        assert!(measured_containers(rows(), stats, "").is_none());
        let original = measured_containers(rows(), stats, info).unwrap().remove(0);
        assert!(still_quiet(&original, &original));
        for changed in [info.replace("false", "true"), info.replace("05Z", "07Z")] {
            assert!(!still_quiet(
                &original,
                &measured_containers(rows(), stats, &changed).unwrap()[0]
            ));
        }
        for changed in [stats.replace("0.0%", "1.0%"), stats.replace("1MB", "2MB")] {
            assert!(!still_quiet(
                &original,
                &measured_containers(rows(), &changed, info).unwrap()[0]
            ));
        }
    }

    #[test]
    fn cleanup_is_pinned_to_a_local_engine_and_specific_objects() {
        for host in [
            "tcp://example:2375",
            "ssh://prod",
            "npipe:////remote/pipe/docker_engine",
            "",
        ] {
            assert!(!local_endpoint(host));
        }
        for host in [
            "unix:///var/run/docker.sock",
            "npipe:////./pipe/docker_engine",
        ] {
            assert!(local_endpoint(host));
            let docker = Docker {
                program: "docker".into(),
                context: "default".into(),
                host: host.into(),
                engine: "local".into(),
                desktop: false,
            };
            assert!(docker.check_identity(Some(&docker)).is_ok());
            assert!(docker.check_identity(None).is_err());
            for changed in [
                Docker {
                    engine: "replaced".into(),
                    ..docker.clone()
                },
                Docker {
                    host: "unix:///other.sock".into(),
                    ..docker.clone()
                },
                Docker {
                    context: "different".into(),
                    ..docker.clone()
                },
            ] {
                assert!(docker.check_identity(Some(&changed)).is_err());
            }
            let cmd = docker.command(&["ps"]);
            assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["--host", host, "ps"]);
        }
        assert!(cache_filter(&[]).is_none());
        assert!(cache_filter(&[".*".into()]).is_none());
        assert_eq!(
            cache_filter(&["ab".into(), "cd".into()]).as_deref(),
            Some("id~=^(ab|cd)$")
        );
        assert!(!image_id("repo:tag"));
        assert!(image_id(&format!("sha256:{}", "a".repeat(64))));
    }

    #[test]
    fn memory_strings() {
        assert_eq!(
            parse_mem("12.5MiB / 7.6GiB"),
            (12.5 * 1024.0 * 1024.0) as u64
        );
        assert_eq!(parse_mem("1GiB / 2GiB"), 1024 * 1024 * 1024);
        assert_eq!(parse_mem("garbage"), 0);
    }

    #[test]
    fn container_ids_are_strict() {
        assert!(is_container_id("4f1c2a3b4c5d"));
        assert!(!is_container_id("4f1c; rm -rf"));
        assert!(!is_container_id("--help"));
        assert!(!is_container_id("abc"));
    }

    #[test]
    fn model_names_are_strict() {
        assert!(is_model_name("llama3.1:8b"));
        assert!(is_model_name("hf.co/org/model:Q4_K_M"));
        assert!(!is_model_name("a b"));
        assert!(!is_model_name(""));
    }

    #[test]
    fn rfc3339() {
        assert_eq!(parse_rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_secs("2026-10-19T00:00:00Z"),
            Some(1_792_368_000)
        );
        assert_eq!(
            parse_rfc3339_secs("2026-10-19T02:00:00.5+02:00"),
            Some(1_792_368_000)
        );
    }

    #[test]
    fn docker_sizes_and_traffic() {
        assert_eq!(parse_size("0B"), 0);
        assert_eq!(parse_size("1.5kB"), 1500);
        assert_eq!(parse_size("2MB"), 2_000_000);
        assert_eq!(parse_size("1GiB"), 1 << 30);
        assert_eq!(
            parse_mem("12.5MiB / 7.6GiB"),
            (12.5 * 1024.0 * 1024.0) as u64
        );
        assert_eq!(parse_pair_sum("1.2kB / 3.4MB"), Some(1200 + 3_400_000));
        assert_eq!(
            parse_reclaimed("Deleted build cache objects:\nabc\n\nTotal reclaimed space: 1.25GB\n"),
            1_250_000_000
        );
        assert_eq!(
            parse_reclaimed("ID\tRECLAIMABLE\nx\ttrue\nTotal:\t300MB"),
            300_000_000
        );
        assert_eq!(parse_reclaimed("Total reclaimed space: 0B"), 0);
        assert_eq!(
            compose_project("com.docker.compose.service=db,com.docker.compose.project=shop"),
            Some("shop".into())
        );
        assert_eq!(compose_project(""), None);
        let started = parse_started("2026-10-12T03:04:05.123456789Z").unwrap();
        assert_eq!(parse_started("0001-01-01T00:00:00Z"), None);
        assert!(started > 1_790_000_000);
    }

    #[test]
    fn docker_json_lines_parse() {
        let stats = r#"{"BlockIO":"4.1MB / 0B","CPUPerc":"0.02%","Container":"abc","ID":"0123456789ab","MemPerc":"0.5%","MemUsage":"38.2MiB / 7.6GiB","Name":"db","NetIO":"1.2kB / 860B","PIDs":"7"}"#;
        let s: StatsLine = serde_json::from_str(stats).unwrap();
        assert_eq!(
            parse_pair_sum(&s.net).unwrap() + parse_pair_sum(&s.block).unwrap(),
            1200 + 860 + 4_100_000
        );
        let df = r#"{"Active":"0","Reclaimable":"12.3GB (100%)","Size":"12.3GB","TotalCount":"40","Type":"Build Cache"}"#;
        let d: DfLine = serde_json::from_str(df).unwrap();
        assert_eq!(
            parse_size(d.reclaimable.split('(').next().unwrap()),
            12_300_000_000
        );
    }

    fn img(
        repo: &str,
        tag: &str,
        id: &str,
        created: &str,
        size: &str,
        containers: &str,
    ) -> ImageLine {
        ImageLine {
            id: id.into(),
            repository: repo.into(),
            tag: tag.into(),
            size: size.into(),
            created_at: created.into(),
            containers: containers.into(),
        }
    }

    #[test]
    fn old_image_versions_are_picked_safely() {
        let now = parse_image_created("2026-10-19 12:00:00 +0000 UTC").unwrap();
        let lines = vec![
            img(
                "supabase/postgres",
                "17.6.1.159",
                "sha256:a",
                "2026-08-10 10:00:00 +0800 +08",
                "1.76GB",
                "0",
            ),
            img(
                "supabase/postgres",
                "17.6.1.127",
                "sha256:b",
                "2026-06-01 10:00:00 +0800 +08",
                "1.75GB",
                "0",
            ),
            img(
                "supabase/postgres",
                "15.8.1.099",
                "sha256:c",
                "2025-06-01 10:00:00 +0800 +08",
                "3.17GB",
                "0",
            ),
            // used by a stopped container: kept
            img(
                "pgvector/pgvector",
                "pg17",
                "sha256:d",
                "2026-01-01 10:00:00 +0000 UTC",
                "600MB",
                "1",
            ),
            img(
                "pgvector/pgvector",
                "pg18",
                "sha256:e",
                "2026-10-01 10:00:00 +0000 UTC",
                "660MB",
                "0",
            ),
            // two working tags, both recent: neither is "old"
            img(
                "drjones-parity",
                "local",
                "sha256:f",
                "2026-10-18 14:31:25 +0800 +08",
                "352MB",
                "0",
            ),
            img(
                "drjones-parity",
                "head",
                "sha256:g",
                "2026-10-17 10:00:00 +0800 +08",
                "352MB",
                "0",
            ),
            // only one version: kept
            img(
                "rustfs/rustfs",
                "latest",
                "sha256:h",
                "2025-01-01 10:00:00 +0000 UTC",
                "371MB",
                "0",
            ),
            // used per inspect even though Containers says N/A
            img(
                "redis",
                "6",
                "sha256:i",
                "2025-01-01 10:00:00 +0000 UTC",
                "100MB",
                "N/A",
            ),
            img(
                "redis",
                "7",
                "sha256:j",
                "2026-09-01 10:00:00 +0000 UTC",
                "120MB",
                "N/A",
            ),
            // dangling: not handled here
            img(
                "<none>",
                "<none>",
                "sha256:k",
                "2025-01-01 10:00:00 +0000 UTC",
                "1GB",
                "0",
            ),
        ];
        let used: std::collections::HashSet<String> = ["sha256:i".to_string()].into();
        let old = pick_old_images(&lines, &used, now);
        let refs: Vec<&str> = old.iter().map(|o| o.reference.as_str()).collect();
        assert_eq!(
            refs,
            vec![
                "supabase/postgres:15.8.1.099",
                "supabase/postgres:17.6.1.127"
            ]
        );
        assert_eq!(
            old.iter().map(|o| o.size).sum::<u64>(),
            3_170_000_000 + 1_750_000_000
        );
    }

    #[test]
    fn image_refs_and_ages() {
        assert!(is_image_ref("public.ecr.aws/supabase/postgres:15.8.1.099"));
        assert!(!is_image_ref("-f"));
        assert!(!is_image_ref("a b"));
        assert!(!is_image_ref("x;rm"));
        assert_eq!(parse_ago("2 days ago"), Some(2 * 86_400));
        assert_eq!(parse_ago("About an hour ago"), Some(3_600));
        assert_eq!(parse_ago("About a minute ago"), Some(60));
        assert_eq!(parse_ago("Less than a second ago"), Some(0));
        assert_eq!(parse_ago("3 weeks ago"), Some(21 * 86_400));
        assert_eq!(parse_ago("someday"), None);
        // +0800 is 8 hours ahead of UTC
        assert_eq!(
            parse_image_created("2026-10-18 14:31:25 +0800 +08"),
            parse_image_created("2026-10-18 06:31:25 +0000 UTC")
        );
    }
}
