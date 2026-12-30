//! The Clean tab's state and operations. The page only ever refers to
//! suggestions by the opaque id the last scan gave it; the processes behind
//! an id are kept here and re-checked before acting. Rewritten from Butters'
//! `app.rs`: same flow, with Bitties' bridge instead of Tauri commands.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::clean::actions::{self, Guard, Outcome, ProcTarget};
use crate::clean::alerts::{self, AlertState, Level};
use crate::clean::deepclean;
use crate::clean::docker_activity::Activity;
use crate::clean::engine::assess::{self, Context, Verdict, fmt_bytes, fmt_duration};
use crate::clean::engine::model::{Group, Kind, ProcInfo};
use crate::clean::log::Log;
use crate::clean::platform;
use crate::clean::sampler::{self, Sampler, Stats};
use crate::clean::services;
use crate::clean::settings::Settings;
use crate::clean::trends::{Culprit, Trends};

const MB: u64 = 1024 * 1024;
const GB_U: u64 = 1024 * MB;

/// Remembers which apps the user had in front, and when.
#[derive(Debug)]
pub struct FrontTracker {
    self_pid: u32,
    pub last_front: Option<u32>,
    recent: HashMap<u32, Instant>,
}

impl Default for FrontTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FrontTracker {
    pub fn new() -> Self {
        FrontTracker {
            self_pid: std::process::id(),
            last_front: None,
            recent: HashMap::new(),
        }
    }

    pub fn poll(&mut self) {
        if let Some(pid) = platform::frontmost_pid()
            && pid != self.self_pid
        {
            self.last_front = Some(pid);
            self.recent.insert(pid, Instant::now());
        }
        self.recent.retain(|_, t| t.elapsed().as_secs() < 6 * 3600);
    }

    fn recent_secs(&self) -> HashMap<u32, u64> {
        self.recent
            .iter()
            .map(|(pid, t)| (*pid, t.elapsed().as_secs()))
            .collect()
    }
}

#[derive(Debug, Clone)]
enum Target {
    Procs {
        key: String,
        target: ProcTarget,
        runtime: Option<services::Docker>,
    },
    Container {
        key: String,
        docker: services::Docker,
        container: Box<services::Container>,
    },
    Model {
        key: String,
        name: String,
        memory: u64,
    },
    DockerDisk {
        key: String,
        docker: services::Docker,
        which: DiskWhich,
    },
    Deep {
        item: Box<deepclean::Item>,
    },
}

#[derive(Debug, Clone)]
enum DiskWhich {
    BuildCache(Vec<String>),
    DanglingImages(Vec<String>),
    OldImages(Vec<services::OldImage>),
}

impl Target {
    fn key(&self) -> &str {
        match self {
            Target::Procs { key, .. }
            | Target::Container { key, .. }
            | Target::Model { key, .. }
            | Target::DockerDisk { key, .. } => key,
            Target::Deep { item } => &item.key,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Target::Procs { .. } => "process group",
            Target::Container { .. } => "container",
            Target::Model { .. } => "model",
            Target::DockerDisk { .. } => "Docker disk item",
            Target::Deep { .. } => "old files",
        }
    }
}

/// Something the page or the OS should hear about without asking.
pub enum Event {
    /// A macOS notification (alerts and leaks; never more than one a minute).
    Notify(String),
    /// Deep clean moved on: the whole `DeepStatus`, for the progress bar.
    Deep(Value),
}

type Events = Box<dyn Fn(Event) + Send + Sync>;

pub struct CleanState {
    pub sampler: Mutex<Sampler>,
    pub front: Mutex<FrontTracker>,
    targets: Mutex<HashMap<String, Target>>,
    pub settings: Mutex<Settings>,
    pub settings_path: PathBuf,
    /// Home, resolved, so every path Deep clean checks compares exactly.
    home: Option<PathBuf>,
    pub started: Instant,
    idle_desktop: Mutex<Option<services::Docker>>,
    pub trends: Mutex<Trends>,
    docker_activity: Mutex<Activity>,
    docker_activity_path: PathBuf,
    leak_notified: Mutex<HashSet<(u32, u64)>>,
    /// Ids from the latest scans that the end-of-day sweep may include.
    sweepable: Mutex<Vec<String>>,
    /// The last Docker/Ollama result, so the tab can show it instantly
    /// while a fresh one is fetched.
    services_cache: Mutex<Option<ServicesResult>>,
    pub alerts: Mutex<AlertState>,
    seq: AtomicU64,
    pub log: Log,
    logged_procs: Mutex<HashSet<String>>,
    logged_services: Mutex<HashSet<String>>,
    /// The latest Deep clean look (it only runs when asked).
    deep: Mutex<DeepStatus>,
    /// When Deep clean progress was last pushed to the page.
    deep_pushed: Mutex<Option<Instant>>,
    events: Events,
}

impl CleanState {
    /// Settings, Docker activity and the log live in `data_dir`.
    pub fn new(data_dir: &Path, home: Option<&Path>, events: Events) -> Self {
        let log = Log::open(data_dir);
        let settings_path = Settings::path(data_dir);
        let docker_activity_path = Activity::path(data_dir);
        let settings = Settings::load(&settings_path);
        log.info(format!("Clean started (pid {})", std::process::id()));
        log.info(format!("Settings: {}", settings_line(&settings)));
        CleanState {
            sampler: Mutex::new(Sampler::new()),
            front: Mutex::new(FrontTracker::new()),
            targets: Mutex::new(HashMap::new()),
            settings: Mutex::new(settings),
            settings_path,
            home: home.and_then(deepclean::canonical),
            started: Instant::now(),
            idle_desktop: Mutex::new(None),
            trends: Mutex::new(Trends::default()),
            docker_activity: Mutex::new(Activity::load(&docker_activity_path)),
            docker_activity_path,
            leak_notified: Mutex::new(HashSet::new()),
            sweepable: Mutex::new(Vec::new()),
            services_cache: Mutex::new(None),
            alerts: Mutex::new(AlertState::default()),
            seq: AtomicU64::new(1),
            log,
            logged_procs: Mutex::new(HashSet::new()),
            logged_services: Mutex::new(HashSet::new()),
            deep: Mutex::new(DeepStatus::default()),
            deep_pushed: Mutex::new(None),
            events,
        }
    }

    fn notify(&self, msg: &str) {
        (self.events)(Event::Notify(msg.to_string()));
    }

    /// Pushes Deep clean's state to the page; `throttle` skips pushes closer
    /// than 200 ms apart (a look reports once per project).
    fn push_deep(&self, throttle: bool) {
        {
            let mut last = lock(&self.deep_pushed);
            if throttle && last.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) {
                return;
            }
            *last = Some(Instant::now());
        }
        let status = deep_status(self);
        if let Ok(v) = serde_json::to_value(status) {
            (self.events)(Event::Deep(v));
        }
    }
}

static STATE: OnceLock<CleanState> = OnceLock::new();

/// Sets up Clean once and starts its background watch.
pub fn start(data_dir: &Path, home: Option<&Path>, events: Events) {
    if STATE.set(CleanState::new(data_dir, home, events)).is_ok()
        && let Some(state) = STATE.get()
    {
        spawn_background(state);
    }
}

/// Keep awake's agent mode: true while a Claude Code or Codex session has worked in the last
/// 5 minutes. True before Clean is running, so an agent run is never cut short.
pub fn agents_working() -> bool {
    let Some(state) = STATE.get() else {
        return true;
    };
    let procs = lock(&state.sampler).snapshot(&HashMap::new());
    agents_busy(&procs)
}

fn agents_busy(procs: &[ProcInfo]) -> bool {
    procs.iter().any(|p| {
        p.owned_by_user
            && (p.cpu >= 2.0 || p.idle_secs < 5 * 60)
            && matches!(
                crate::clean::engine::classify::classify_cli(p),
                Some((Kind::AgentSession, _))
            )
    })
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn settings_line(s: &Settings) -> String {
    format!(
        "alerts {}, deep clean ticks after {} days, {} ignored",
        on_off(s.alerts),
        s.deep_clean_days,
        s.ignored.len()
    )
}

fn log_list_changes(log: &Log, logged: &Mutex<HashSet<String>>, suggestions: &[Suggestion]) {
    let mut logged = lock(logged);
    let now: HashSet<String> = suggestions.iter().map(|s| s.key.clone()).collect();
    if *logged != now {
        log.info(format!(
            "Suggestions: {} added, {} removed",
            now.difference(&logged).count(),
            logged.difference(&now).count()
        ));
        *logged = now;
    }
}

fn outcome_entry(outcome: &Outcome) -> (crate::clean::log::Level, &'static str) {
    use crate::clean::log::Level as L;
    match outcome {
        Outcome::Closed { .. } => (L::Info, "Closed"),
        Outcome::Partial { .. } => (L::Warn, "Partly cleaned"),
        Outcome::StillRunning { .. } => (L::Warn, "Still running after asking"),
        Outcome::NeedsForce { .. } => (L::Warn, "Needs force close"),
        Outcome::Refused { .. } => (L::Warn, "Refused to close"),
        Outcome::Failed { .. } => (L::Error, "Failed to close"),
    }
}

/// Recovers from a poisoned lock instead of crashing the app.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Suggestion {
    id: String,
    /// Stable identity across scans, for the tab's selection and animations.
    key: String,
    kind: Kind,
    title: String,
    detail: Option<String>,
    reason: String,
    note: Option<String>,
    memory: u64,
    cpu: f32,
    ports: Vec<u16>,
    recommended: bool,
    /// Whether a polite close is possible (otherwise only "Force close").
    polite: bool,
    /// Label for the primary button ("Quit", "Stop", "Unload").
    verb: &'static str,
    /// Disk space it would give back (Docker clean-ups), instead of memory.
    disk: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Protected {
    /// Present only when the user may close it anyway (hover "Close").
    id: Option<String>,

    key: String,
    verb: &'static str,
    title: String,
    kind: Kind,
    memory: u64,
    cpu: f32,
    reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    stats: Stats,
    level: Level,
    suggestions: Vec<Suggestion>,
    protected: Vec<Protected>,
    watched_secs: u64,
    scan_ms: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ServicesResult {
    suggestions: Vec<Suggestion>,
    docker: &'static str,
    docker_context: Option<String>,
    ollama: &'static str,
}

fn scan_context(state: &CleanState, desktop_idle: bool) -> Context {
    let (frontmost, recent) = {
        let f = lock(&state.front);
        (f.last_front, f.recent_secs())
    };
    Context {
        self_pid: std::process::id(),
        frontmost_pid: frontmost,
        recent_pids: recent,
        ignored: lock(&state.settings).ignored.iter().cloned().collect(),
        watched_secs: state.started.elapsed().as_secs(),
        running_containers: desktop_idle.then_some(0),
        containers_all_idle: None,
    }
}

fn do_scan(state: &CleanState) -> ScanResult {
    let t0 = Instant::now();
    let ports = sampler::listening_ports();
    let (mut procs, stats) = {
        let mut s = lock(&state.sampler);
        let procs = s.snapshot(&ports);
        (procs, s.stats())
    };
    {
        let t = lock(&state.trends);
        for p in procs.iter_mut() {
            p.growth = t.growth_of(p.pid, p.start_time).map(|g| (g.bytes, g.secs));
        }
    }
    let desktop = lock(&state.idle_desktop).clone();
    let ctx = scan_context(state, desktop.is_some());
    let assessed = assess::assess(&procs, &ctx);
    let start_of: HashMap<u32, u64> = procs.iter().map(|p| (p.pid, p.start_time)).collect();
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);

    let only = e2e_only_pid();
    let mut protected_groups: Vec<(Group, assess::Protection)> = Vec::new();
    let mut picked: Vec<(Group, String, bool, Option<String>)> = Vec::new();
    let mut protected = Vec::new();
    for a in assessed {
        let g = a.group;
        if g.kind == Kind::ContainerRuntime
            && matches!(a.verdict, Verdict::Suggest { .. })
            && (desktop.is_none()
                || !matches!(
                    g.title.to_ascii_lowercase().as_str(),
                    "docker" | "docker desktop"
                ))
        {
            continue;
        }
        match a.verdict {
            Verdict::Suggest {
                reason,
                recommended,
                note,
            } => {
                if only.is_some_and(|pid| !g.members.contains(&pid)) {
                    continue;
                }
                // Identical leftovers (same tool, all orphaned) become one card.
                let same = picked.iter_mut().find(|(p, r, _, _)| {
                    g.orphaned
                        && p.orphaned
                        && p.kind == g.kind
                        && base_title(&p.title) == g.title
                        && *r == reason
                });
                match same {
                    Some((p, _, _, _)) => merge_into(p, g),
                    None => picked.push((g, reason, recommended, note)),
                }
            }
            Verdict::Protected(p) => {
                if g.memory >= 150 * MB || g.cpu >= 10.0 {
                    protected_groups.push((g, p));
                }
            }
            Verdict::Quiet => {}
        }
    }

    let mut suggestions = Vec::new();
    let mut targets: HashMap<String, Target> = HashMap::new();
    for (i, (g, reason, recommended, note)) in picked.into_iter().enumerate() {
        let id = format!("p{seq}-{i}");
        let members: Vec<(u32, u64)> = g
            .members
            .iter()
            .filter_map(|m| start_of.get(m).map(|s| (*m, *s)))
            .collect();
        let polite = platform::can_ask_politely(g.app_pid, &g.members);
        let detail = match (&g.detail, g.ports.is_empty()) {
            (Some(d), false) => Some(format!("{d} · {}", ports_text(&g.ports))),
            (None, false) => Some(ports_text(&g.ports)),
            (d, true) => d.clone(),
        };
        suggestions.push(Suggestion {
            id: id.clone(),
            key: format!("{}#{}", g.key, g.root),
            kind: g.kind,
            title: g.title.clone(),
            detail,
            reason,
            note,
            memory: g.memory,
            cpu: g.cpu,
            ports: g.ports.clone(),
            recommended,
            polite,
            verb: if g.app_pid.is_some() { "Quit" } else { "Stop" },
            disk: 0,
        });
        targets.insert(
            id,
            Target::Procs {
                key: g.key.clone(),
                runtime: desktop.clone().filter(|_| g.kind == Kind::ContainerRuntime),
                target: ProcTarget {
                    members,
                    app_pid: g.app_pid,
                },
            },
        );
    }
    protected_groups.sort_by_key(|(g, _)| std::cmp::Reverse(g.memory));
    protected_groups.truncate(12);
    for (i, (g, p)) in protected_groups.into_iter().enumerate() {
        let id =
            (g.kind != Kind::ContainerRuntime && p.user_closable()).then(|| format!("x{seq}-{i}"));
        if let Some(id) = &id {
            let members: Vec<(u32, u64)> = g
                .members
                .iter()
                .filter_map(|m| start_of.get(m).map(|s| (*m, *s)))
                .collect();
            targets.insert(
                id.clone(),
                Target::Procs {
                    key: g.key.clone(),
                    runtime: None,
                    target: ProcTarget {
                        members,
                        app_pid: g.app_pid,
                    },
                },
            );
        }
        protected.push(Protected {
            id,
            key: format!("{}#{}", g.key, g.root),
            verb: if g.app_pid.is_some() { "Quit" } else { "Stop" },
            title: g.title,
            kind: g.kind,
            memory: g.memory,
            cpu: g.cpu,
            reason: p.text(),
        });
    }
    suggestions.sort_by(|a, b| {
        b.recommended
            .cmp(&a.recommended)
            .then(weight(b).total_cmp(&weight(a)))
    });

    {
        let mut sw = lock(&state.sweepable);
        sw.retain(|id| !id.starts_with('p'));
        sw.extend(
            suggestions
                .iter()
                .filter(|s| sweepable(s))
                .map(|s| s.id.clone()),
        );
    }
    log_list_changes(&state.log, &state.logged_procs, &suggestions);
    // Keep the latest service targets; replace process ones.
    {
        let mut t = lock(&state.targets);
        t.retain(|_, v| !matches!(v, Target::Procs { .. }));
        t.extend(targets);
    }
    ScanResult {
        level: alerts::level(&stats),
        stats,
        suggestions,
        protected,
        watched_secs: ctx.watched_secs,
        scan_ms: t0.elapsed().as_millis() as u64,
    }
}

fn base_title(t: &str) -> &str {
    match t.rsplit_once(" ×") {
        Some((b, n)) if n.parse::<usize>().is_ok() => b,
        _ => t,
    }
}

/// Folds another leftover copy into `into`, counting copies in the title.
fn merge_into(into: &mut Group, other: Group) {
    let copies = into
        .title
        .rsplit_once(" ×")
        .and_then(|(_, n)| n.parse::<usize>().ok())
        .unwrap_or(1)
        + 1;
    let base = into
        .title
        .rsplit_once(" ×")
        .map(|(b, _)| b.to_string())
        .unwrap_or_else(|| into.title.clone());
    into.title = format!("{base} ×{copies}");
    if into.detail != other.detail {
        into.detail = Some(format!("{copies} folders"));
    }
    into.members.extend(other.members);
    into.memory += other.memory;
    into.cpu += other.cpu;
    for p in other.ports {
        if !into.ports.contains(&p) {
            into.ports.push(p);
        }
    }
    into.ports.sort_unstable();
}

/// Whether the end-of-day sweep may include this suggestion.
fn sweepable(s: &Suggestion) -> bool {
    if s.note.is_some() || !s.polite {
        return false;
    }
    match s.kind {
        Kind::DevServer | Kind::AgentSession | Kind::McpServer | Kind::Watcher => {
            s.recommended || s.reason == "Terminal closed" || s.reason == "Session ended"
        }
        Kind::OllamaModel => true,
        _ => false,
    }
}

fn weight(s: &Suggestion) -> f64 {
    s.memory as f64 / MB as f64 + s.cpu as f64 * 20.0
}

fn ports_text(ports: &[u16]) -> String {
    let shown: Vec<String> = ports.iter().take(3).map(|p| format!(":{p}")).collect();
    let more = ports.len().saturating_sub(3);
    if more > 0 {
        format!("{} +{more}", shown.join(" "))
    } else {
        shown.join(" ")
    }
}

/// Debug builds only: `BITTIES_CLEAN_ONLY_PID` limits suggestions to the one
/// throwaway process a test started, so a test can never close the
/// developer's real work. Compiled out of release builds entirely.
fn e2e_only_pid() -> Option<u32> {
    #[cfg(debug_assertions)]
    {
        std::env::var("BITTIES_CLEAN_ONLY_PID")
            .ok()
            .and_then(|v| v.parse().ok())
    }
    #[cfg(not(debug_assertions))]
    {
        None
    }
}

fn observe_docker(
    state: &CleanState,
    docker: Option<&services::Docker>,
    containers: Option<&[services::Container]>,
) {
    // Never infer that the desktop app can quit from a different runtime or missing stats.
    *lock(&state.idle_desktop) = docker
        .filter(|engine| engine.desktop && containers.is_some_and(<[_]>::is_empty))
        .cloned();
    if let Some(cs) = containers {
        let mut act = lock(&state.docker_activity);
        act.observe(cs, now_secs());
        let _ = act.save(&state.docker_activity_path);
    }
}

const DAY: u64 = 24 * 60 * 60;

fn do_scan_services(state: &CleanState) -> ServicesResult {
    let ollama = std::thread::spawn(services::ollama_models);
    let engine = services::Docker::current().filter(|_| e2e_only_pid().is_none());
    let (containers, disk) = std::thread::scope(|scope| {
        let disk = scope.spawn(|| engine.as_ref().and_then(services::docker_disk));
        let containers = engine.as_ref().and_then(services::docker_containers);
        (containers, disk.join().ok().flatten())
    });
    let models = ollama
        .join()
        .ok()
        .flatten()
        .filter(|_| e2e_only_pid().is_none());
    let ignored: Vec<String> = lock(&state.settings).ignored.clone();
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let mut suggestions = Vec::new();
    let mut targets = HashMap::new();

    observe_docker(state, engine.as_ref(), containers.as_deref());
    let now = now_secs();
    if let Some(docker) = &engine {
        for (i, c) in containers.iter().flatten().enumerate() {
            let key = format!("docker:{}", c.name);
            let idle = lock(&state.docker_activity).idle(&c.id, now);
            // Stopping a container is always an explicit choice, never a sweep default.
            let Some(idle) = idle.filter(|i| i.secs >= 60 * 60) else {
                continue;
            };
            if c.auto_remove || c.cpu >= 1.0 || ignored.contains(&key) {
                continue;
            }
            let id = format!("d{seq}-{i}");
            let detail = match &c.project {
                Some(p) => format!("{} · {p}", c.image),
                None => c.image.clone(),
            };
            suggestions.push(Suggestion {
                id: id.clone(),
                key: key.clone(),
                kind: Kind::DockerContainer,
                title: format!("Container: {}", c.name),
                detail: Some(detail),
                reason: format!(
                    "No activity {}{}",
                    fmt_duration(idle.secs),
                    if idle.lower_bound { "+" } else { "" }
                ),
                note: None,
                memory: c.memory,
                cpu: c.cpu,
                ports: Vec::new(),
                recommended: false,
                polite: true,
                verb: "Stop",
                disk: 0,
            });
            targets.insert(
                id,
                Target::Container {
                    key,
                    docker: docker.clone(),
                    container: Box::new(c.clone()),
                },
            );
        }
        // Disk Docker can give back without touching anything you use.
        if let Some(d) = disk {
            let cache_reason = match d.build_cache_idle {
                Some(secs) if secs >= DAY => {
                    format!("Unused {}, rebuilds if needed", fmt_duration(secs))
                }
                _ => "Rebuilds when needed".to_string(),
            };
            let old_count = d.old_images.len();
            let old_bytes: u64 = d.old_images.iter().map(|i| i.size).sum();
            let old_detail = d
                .old_images
                .iter()
                .map(|i| {
                    i.reference
                        .rsplit('/')
                        .next()
                        .unwrap_or(&i.reference)
                        .to_string()
                })
                .collect::<Vec<_>>()
                .join(", ");
            let items = [
                (
                    DiskWhich::BuildCache(d.cache_ids),
                    "docker:build-cache",
                    "Docker build cache".to_string(),
                    cache_reason,
                    None,
                    d.build_cache,
                    GB_U,
                ),
                (
                    DiskWhich::DanglingImages(d.dangling_ids),
                    "docker:dangling",
                    "Untagged Docker images".to_string(),
                    "Left over from rebuilds".to_string(),
                    None,
                    d.dangling_images,
                    500 * MB,
                ),
                (
                    DiskWhich::OldImages(d.old_images),
                    "docker:old-images",
                    format!("Old image versions ×{old_count}"),
                    "Newer version kept, none in use".to_string(),
                    Some(old_detail),
                    old_bytes,
                    GB_U,
                ),
            ];
            for (i, (which, key, title, reason, detail, bytes, min)) in
                items.into_iter().enumerate()
            {
                if bytes < min || ignored.iter().any(|k| k == key) {
                    continue;
                }
                let id = format!("k{seq}-{i}");
                suggestions.push(Suggestion {
                    id: id.clone(),
                    key: key.to_string(),
                    kind: Kind::DockerDisk,
                    title,
                    detail,
                    reason,
                    note: None,
                    memory: 0,
                    cpu: 0.0,
                    ports: Vec::new(),
                    recommended: false,
                    polite: true,
                    verb: "Clear",
                    disk: bytes,
                });
                targets.insert(
                    id,
                    Target::DockerDisk {
                        key: key.to_string(),
                        docker: docker.clone(),
                        which,
                    },
                );
            }
        }
    }
    for (i, m) in models.iter().flatten().enumerate() {
        let key = format!("ollama:{}", m.name);
        if ignored.contains(&key) {
            continue;
        }
        let (reason, recommended) = match m.expires_in {
            Some(s) if s <= 5 * 60 => (
                format!("Unloads in {}", fmt_duration(s.max(60) as u64)),
                false,
            ),
            Some(s) => (format!("Kept {} more", fmt_duration(s as u64)), s > 30 * 60),
            None => ("Loaded".to_string(), false),
        };
        let id = format!("o{seq}-{i}");
        suggestions.push(Suggestion {
            id: id.clone(),
            key: key.clone(),
            kind: Kind::OllamaModel,
            title: format!("Ollama model: {}", m.name),
            detail: None,
            reason,
            note: None,
            memory: m.size,
            cpu: 0.0,
            ports: Vec::new(),
            recommended,
            polite: true,
            verb: "Unload",
            disk: 0,
        });
        targets.insert(
            id,
            Target::Model {
                key,
                name: m.name.clone(),
                memory: m.size,
            },
        );
    }
    {
        let mut t = lock(&state.targets);
        t.retain(|_, v| matches!(v, Target::Procs { .. } | Target::Deep { .. }));
        t.extend(targets);
    }
    {
        let mut sw = lock(&state.sweepable);
        sw.retain(|id| id.starts_with('p'));
        sw.extend(
            suggestions
                .iter()
                .filter(|s| sweepable(s))
                .map(|s| s.id.clone()),
        );
    }
    log_list_changes(&state.log, &state.logged_services, &suggestions);
    let result = ServicesResult {
        suggestions,
        docker_context: engine.map(|e| e.context),
        docker: if containers.is_some() {
            "running"
        } else {
            "off"
        },
        ollama: if models.is_some() { "running" } else { "off" },
    };
    let previous = lock(&state.services_cache).replace(result.clone());
    for (name, was, now) in [
        ("Docker", previous.as_ref().map(|p| p.docker), result.docker),
        ("Ollama", previous.as_ref().map(|p| p.ollama), result.ollama),
    ] {
        if was != Some(now) {
            state.log.info(format!("{name} is {now}"));
        }
    }
    result
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FanResult {
    culprits: Vec<Culprit>,
    /// Minutes of history behind the numbers (up to 30).
    minutes: usize,
}

/// Who worked the CPU hardest over the last half hour.
fn fan_culprits(state: &CleanState) -> FanResult {
    let (culprits, minutes) = lock(&state.trends).culprits(6);
    FanResult { culprits, minutes }
}

/// One Deep clean row, shaped like a suggestion so the tab's rows fit.
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DeepRow {
    id: String,
    key: String,
    kind: Kind,
    title: String,
    detail: Option<String>,
    reason: String,
    note: Option<String>,
    memory: u64,
    cpu: f32,
    ports: Vec<u16>,
    recommended: bool,
    polite: bool,
    verb: &'static str,
    disk: u64,
    group: deepclean::Group,
    /// Which tab it shows in.
    category: deepclean::Category,
    /// The size is a ceiling (pnpm keeps what projects use).
    up_to: bool,
    /// "delete", "simulator" or "trash": what cleaning does to it.
    removal: &'static str,
}

impl DeepRow {
    fn new(id: String, item: &deepclean::Item) -> DeepRow {
        DeepRow {
            id,
            key: item.key.clone(),
            kind: Kind::DeepClean,
            title: item.title.clone(),
            detail: item.detail.clone(),
            reason: item.reason.clone(),
            note: item.note.clone(),
            memory: 0,
            cpu: 0.0,
            ports: Vec::new(),
            recommended: item.recommended,
            polite: true,
            verb: "Clean",
            disk: item.bytes,
            group: item.group,
            category: item.category(),
            up_to: item.up_to,
            removal: item.removal.label(),
        }
    }
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeepStatus {
    supported: bool,
    scanning: bool,
    /// Unix seconds of the last finished look.
    scanned_at: Option<u64>,
    /// How far the current look has got (while `scanning`).
    progress: Option<deepclean::Progress>,
    rows: Vec<DeepRow>,
    /// A clean in progress. It runs here, not in the page, so it keeps
    /// going when the page reloads.
    cleaning: Option<CleanRun>,
    /// The last clean that finished, until the tab has shown it.
    last_clean: Option<CleanDone>,
    /// Rows that couldn't be cleaned in the last run, and why (by key).
    outcomes: HashMap<String, Outcome>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanRun {
    /// Every key in this run, in order.
    keys: Vec<String>,
    /// Keys handled so far (cleaned or not).
    done: usize,
    /// The one being cleaned now.
    current: Option<String>,
    cleared: u64,
    trashed: u64,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CleanDone {
    /// Deleted outright.
    cleared: u64,
    /// Moved to the Trash: comes back once it's emptied.
    trashed: u64,
    /// How many were cleaned.
    count: usize,
    incomplete: usize,
    /// Keys that were cleaned (the tab drops them if it's watching).
    keys: Vec<String>,
    finished_at: u64,
}

/// A finished look is reused for this long; after that, opening Deep clean
/// looks again (folders change as you work).
const DEEP_FRESH_SECS: u64 = 10 * 60;

/// Whether opening Deep clean should start a new look: on first use, when
/// asked, or once the last look is 10 minutes old. Never while one is
/// already running, and never mid-clean (the rows must keep their ids).
fn should_look(d: &DeepStatus, rescan: bool, now: u64) -> bool {
    let stale = d
        .scanned_at
        .is_none_or(|t| now.saturating_sub(t) >= DEEP_FRESH_SECS);
    !d.scanning && d.cleaning.is_none() && (rescan || stale)
}

/// Deep clean only looks at the real disk in the real app.
fn deep_supported() -> bool {
    deepclean::supported() && e2e_only_pid().is_none()
}

fn deep_status(state: &CleanState) -> DeepStatus {
    let mut status = lock(&state.deep).clone();
    status.supported = deep_supported();
    status
}

/// Deep clean's state; starts a look on first use or when `rescan` is set.
/// The look runs on its own thread (it can take a minute) and pushes its
/// progress to the page. It keeps going if the page reloads.
fn deep_clean(state: &'static CleanState, rescan: bool) -> DeepStatus {
    let supported = deep_supported();
    let start = {
        let mut d = lock(&state.deep);
        let start = supported && should_look(&d, rescan, now_secs());
        if start {
            d.scanning = true;
            // Why rows weren't cleaned stays until you look again yourself
            // or clean again; a look that starts on its own keeps it.
            if rescan {
                d.outcomes.clear();
            }
            d.progress = Some(deepclean::Progress {
                step: "Starting",
                done: 0,
                total: 0,
                found: 0,
                fraction: 0.0,
            });
        }
        start
    };
    if start {
        let spawned = std::thread::Builder::new()
            .name("bitties-deep-clean".into())
            .spawn(move || run_deep_scan(state));
        if spawned.is_err() {
            let mut d = lock(&state.deep);
            d.scanning = false;
            d.progress = None;
        }
    }
    deep_status(state)
}

fn run_deep_scan(state: &CleanState) {
    let t0 = Instant::now();
    let (days, ignored) = {
        let s = lock(&state.settings);
        (u64::from(s.deep_clean_days), s.ignored.clone())
    };
    let items: Vec<deepclean::Item> = match &state.home {
        Some(home) => {
            let report = |p: deepclean::Progress| {
                lock(&state.deep).progress = Some(p);
                state.push_deep(true);
            };
            deepclean::scan(
                home,
                now_secs(),
                days,
                deepclean::MIN_BYTES,
                &deepclean::Procs::current(),
                &report,
            )
        }
        None => Vec::new(),
    }
    .into_iter()
    .filter(|i| !ignored.contains(&i.key))
    .collect();
    let total: u64 = items.iter().map(|i| i.bytes).sum();
    let ticked: u64 = items
        .iter()
        .filter(|i| i.recommended)
        .map(|i| i.bytes)
        .sum();
    state.log.info(format!(
        "Deep clean looked in {:.0} s: {} items, {} in total, {} pre-ticked",
        t0.elapsed().as_secs_f32(),
        items.len(),
        fmt_bytes(total),
        fmt_bytes(ticked)
    ));
    let seq = state.seq.fetch_add(1, Ordering::Relaxed);
    let mut rows = Vec::new();
    let mut targets = HashMap::new();
    for (i, item) in items.into_iter().enumerate() {
        let id = format!("c{seq}-{i}");
        rows.push(DeepRow::new(id.clone(), &item));
        targets.insert(
            id,
            Target::Deep {
                item: Box::new(item),
            },
        );
    }
    {
        let mut t = lock(&state.targets);
        t.retain(|_, v| !matches!(v, Target::Deep { .. }));
        t.extend(targets);
    }
    // Settings may have changed while it looked: drop what's now ignored,
    // and if the cutoff changed, look again next time.
    let (days_now, ignored_now) = {
        let s = lock(&state.settings);
        (u64::from(s.deep_clean_days), s.ignored.clone())
    };
    rows.retain(|r| !ignored_now.contains(&r.key));
    {
        let mut d = lock(&state.deep);
        d.rows = rows;
        d.scanning = false;
        d.progress = None;
        d.scanned_at = (days_now == days).then(now_secs);
    }
    state.push_deep(false);
}

/// Cleans one Deep clean item, checking it again first.
fn clean_deep(state: &CleanState, item: &deepclean::Item) -> Outcome {
    let Some(home) = &state.home else {
        return Outcome::Failed {
            message: "Couldn't find your home folder".into(),
        };
    };
    deep_outcome(deepclean::clean(item, home, &deepclean::Procs::current()))
}

fn deep_outcome(result: Result<deepclean::Cleaned, deepclean::CleanError>) -> Outcome {
    match result {
        Ok(done) => {
            let size = fmt_bytes(done.bytes);
            let mut message = if done.trashed {
                format!("Moved {size} to the Trash")
            } else {
                format!("Cleared {size}")
            };
            if done.failed > 0 {
                message.push_str(&format!(
                    ". {} couldn't be removed. Look again before retrying.",
                    done.failed
                ));
                return Outcome::Partial {
                    message,
                    disk: done.bytes,
                };
            }
            Outcome::Closed {
                message,
                freed: 0,
                disk: done.bytes,
            }
        }
        Err(deepclean::CleanError::Blocked(message)) => Outcome::Refused { message },
        Err(deepclean::CleanError::Failed(message)) => Outcome::Failed { message },
    }
}

/// Starts cleaning these Deep clean rows, one at a time, on a background
/// thread. The tab watches through pushed progress; reloading the page
/// doesn't stop it.
fn deep_clean_run(
    state: &'static CleanState,
    ids: &[String],
    confirmed: &[String],
) -> Result<DeepStatus, String> {
    let picked: Vec<(String, String)> = {
        let targets = lock(&state.targets);
        let permanent = ids.iter().filter(|id| matches!(targets.get(*id), Some(Target::Deep {item}) if matches!(item.removal, deepclean::Removal::Simulator { .. })));
        if !permanent.eq(confirmed) {
            return Err("Confirm permanent simulator deletion first.".into());
        }
        ids.iter()
            .filter_map(|id| match targets.get(id) {
                Some(Target::Deep { item }) => Some((id.clone(), item.key.clone())),
                _ => None,
            })
            .collect()
    };
    if picked.is_empty() || picked.len() != ids.len() {
        return Err("List changed. Look again.".into());
    }
    {
        let mut d = lock(&state.deep);
        if d.scanning || d.cleaning.is_some() {
            return Err("Still busy. Try again in a moment.".into());
        }
        d.outcomes.clear();
        d.last_clean = None;
        d.cleaning = Some(CleanRun {
            keys: picked.iter().map(|(_, k)| k.clone()).collect(),
            ..CleanRun::default()
        });
    }
    state.log.info(format!(
        "Deep clean: cleaning {} item{}",
        picked.len(),
        if picked.len() == 1 { "" } else { "s" }
    ));
    let spawned = std::thread::Builder::new()
        .name("bitties-deep-clean-run".into())
        .spawn(move || run_deep_clean(state, picked));
    if let Err(e) = spawned {
        lock(&state.deep).cleaning = None;
        return Err(format!("Couldn't start: {e}"));
    }
    Ok(deep_clean(state, false))
}

impl CleanDone {
    fn record(
        &mut self,
        key: String,
        removal: deepclean::Removal,
        outcome: Outcome,
        outcomes: &mut HashMap<String, Outcome>,
    ) {
        if let Outcome::Closed { disk, .. } | Outcome::Partial { disk, .. } = &outcome {
            if removal == deepclean::Removal::Trash {
                self.trashed += disk;
            } else {
                self.cleared += disk;
            }
        }
        if matches!(outcome, Outcome::Closed { .. }) {
            self.count += 1;
            self.keys.push(key);
        } else {
            self.incomplete += 1;
            outcomes.insert(key, outcome);
        }
    }
}

fn run_deep_clean(state: &CleanState, picked: Vec<(String, String)>) {
    let mut done = CleanDone::default();
    for (id, key) in picked {
        if let Some(run) = lock(&state.deep).cleaning.as_mut() {
            run.current = Some(key.clone());
        }
        state.push_deep(false);
        let removal = match lock(&state.targets).get(&id) {
            Some(Target::Deep { item }) => item.removal.clone(),
            _ => deepclean::Removal::Delete,
        };
        let outcome = close_now(state, &id, false);
        let mut d = lock(&state.deep);
        done.record(key, removal, outcome, &mut d.outcomes);
        if let Some(run) = d.cleaning.as_mut() {
            run.done += 1;
            run.current = None;
            run.cleared = done.cleared;
            run.trashed = done.trashed;
        }
    }
    done.finished_at = now_secs();
    let summary = format!(
        "{} cleaned up{}",
        fmt_bytes(done.cleared + done.trashed),
        if done.trashed > 0 {
            format!(", {} of it in the Trash", fmt_bytes(done.trashed))
        } else {
            String::new()
        }
    );
    state.log.info(format!(
        "Deep clean finished: {} complete, {} incomplete, {summary}",
        done.count, done.incomplete
    ));
    {
        let mut d = lock(&state.deep);
        d.cleaning = None;
        d.last_clean = Some(done);
    }
    state.push_deep(false);
}

/// Live meters: called every couple of seconds while the tab is open.
fn live_stats(state: &CleanState) -> LiveStats {
    let stats = lock(&state.sampler).quick_stats();
    LiveStats {
        level: alerts::level(&stats),
        stats,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStats {
    stats: Stats,
    level: Level,
}

/// Closes (or cleans) one item from the latest lists and logs it.
/// Blocking: call it off the main thread.
fn close_now(state: &CleanState, id: &str, force: bool) -> Outcome {
    let Some(target) = lock(&state.targets).get(id).cloned() else {
        state
            .log
            .warn("Close asked for an item from an old list; told the tab to refresh");
        return Outcome::Refused {
            message: "List changed. Refresh.".into(),
        };
    };
    let label = target.label();
    state.log.info(format!(
        "Closing \"{label}\"{}",
        if force { " (force)" } else { "" }
    ));
    let outcome = match &target {
        Target::Procs {
            target, runtime, ..
        } => {
            if let Some(docker) = runtime
                && (docker.verify().is_err()
                    || !services::docker_containers(docker).is_some_and(|cs| cs.is_empty()))
            {
                return Outcome::Refused {
                    message: "Can't confirm Docker is empty. Scan again.".into(),
                };
            }
            let frontmost = lock(&state.front).last_front;
            actions::close(target, force, &Guard::current(frontmost))
        }
        Target::Container {
            docker, container, ..
        } => match services::docker_stop(docker, container) {
            Ok(()) => Outcome::Closed {
                message: format!("Stopped {}", container.name),
                freed: container.memory,
                disk: 0,
            },
            Err(e) => Outcome::Failed {
                message: format!("Couldn't stop: {e}"),
            },
        },
        Target::Model { name, memory, .. } => match services::ollama_unload(name) {
            Ok(()) => Outcome::Closed {
                message: format!("Unloaded {name}"),
                freed: *memory,
                disk: 0,
            },
            Err(e) => Outcome::Failed {
                message: format!("Couldn't unload: {e}"),
            },
        },
        Target::Deep { item } => clean_deep(state, item),
        Target::DockerDisk { docker, which, .. } => {
            let r = match which {
                DiskWhich::BuildCache(ids) => services::docker_prune_build_cache(docker, ids),
                DiskWhich::DanglingImages(ids) => services::docker_remove_images(docker, ids, None),
                DiskWhich::OldImages(images) => {
                    let ids = images.iter().map(|img| img.id.clone()).collect::<Vec<_>>();
                    services::docker_remove_images(docker, &ids, Some(images))
                }
            };
            match r {
                Ok(bytes) => Outcome::Closed {
                    message: format!("Cleared {}", fmt_bytes(bytes)),
                    freed: 0,
                    disk: bytes,
                },
                Err(e) => Outcome::Failed {
                    message: format!("Couldn't clear: {e}"),
                },
            }
        }
    };
    let (level, what) = outcome_entry(&outcome);
    state.log.write(level, &format!("{what}: {label}"));
    if let Outcome::Partial { disk, .. } = &outcome
        && let Target::Deep { .. } = &target
        && let Some(row) = lock(&state.deep).rows.iter_mut().find(|row| row.id == id)
    {
        row.disk = row.disk.saturating_sub(*disk);
        row.recommended = false;
    }
    if matches!(outcome, Outcome::Closed { .. }) {
        lock(&state.targets).remove(id);
        if let Target::Deep { item } = &target {
            lock(&state.deep).rows.retain(|r| r.key != item.key);
        }
    }
    outcome
}

/// Close from the Running list. Deep clean items only go through
/// `deep_run`: one clean at a time, tracked, never alongside a look.
fn close_item(
    state: &CleanState,
    id: &str,
    force: bool,
    confirmed_context: Option<&str>,
) -> Outcome {
    let targets = lock(&state.targets);
    if let Some(Target::Container { docker, .. } | Target::DockerDisk { docker, .. }) =
        targets.get(id)
        && confirmed_context != Some(docker.context.as_str())
    {
        return Outcome::Refused {
            message: "Confirm the scanned Docker context first.".into(),
        };
    }
    if matches!(targets.get(id), Some(Target::Deep { .. })) {
        return Outcome::Refused {
            message: "Use Clean in Deep clean".into(),
        };
    }
    drop(targets);
    close_now(state, id, force)
}

fn ignore_item(state: &CleanState, id: &str) -> Result<(), String> {
    let (key, label) = lock(&state.targets)
        .get(id)
        .map(|t| (t.key().to_string(), t.label()))
        .ok_or("List changed. Refresh.")?;
    state.log.info(format!("Ignoring \"{label}\" from now on"));
    lock(&state.deep).rows.retain(|r| r.key != key);
    let mut s = lock(&state.settings);
    if !s.ignored.contains(&key) {
        s.ignored.push(key);
    }
    let cleaned = s.clone().sanitized();
    *s = cleaned;
    s.save(&state.settings_path)
        .map_err(|e| format!("Couldn't save settings: {e}"))
}

/// What the page may change. The ignore list only grows through `ignore`.
#[derive(Deserialize, Default)]
#[serde(default)]
struct SettingsChange {
    alerts: Option<bool>,
    deep_clean_days: Option<u32>,
}

fn set_settings(state: &CleanState, change: &SettingsChange) -> Result<Settings, String> {
    let mut s = lock(&state.settings);
    let mut new = s.clone();
    if let Some(alerts) = change.alerts {
        new.alerts = alerts;
    }
    if let Some(days) = change.deep_clean_days {
        new.deep_clean_days = days;
    }
    let new = new.sanitized();
    if new != *s {
        state
            .log
            .info(format!("Settings changed: {}", settings_line(&new)));
    }
    if new.deep_clean_days != s.deep_clean_days {
        // What's ticked depends on it: look again next time.
        lock(&state.deep).scanned_at = None;
    }
    new.save(&state.settings_path).map_err(|e| {
        state.log.error("Couldn't save settings");
        format!("Couldn't save settings: {e}")
    })?;
    *s = new.clone();
    Ok(new)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Args {
    id: String,
    force: bool,
    docker_context: Option<String>,
    ids: Vec<String>,
    permanent: Vec<String>,
    rescan: bool,
    cached: bool,
}

fn to_value(v: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("Internal error: {e}"))
}

/// Runs one operation the page asked for. Blocking: call it off the main thread.
pub fn handle(op: &str, args: &Value) -> Result<Value, String> {
    let state = STATE.get().ok_or("Clean isn't ready yet")?;
    run_op(state, op, args)
}

fn run_op(state: &'static CleanState, op: &str, args: &Value) -> Result<Value, String> {
    let empty = Value::Object(serde_json::Map::new());
    let args = if args.is_null() { &empty } else { args };
    let parsed =
        || serde_json::from_value::<Args>(args.clone()).map_err(|e| format!("Bad request: {e}"));
    match op {
        "scan" => to_value(do_scan(state)),
        "services" => {
            if parsed()?.cached {
                to_value(lock(&state.services_cache).clone())
            } else {
                to_value(do_scan_services(state))
            }
        }
        "close" => {
            let a = parsed()?;
            to_value(close_item(
                state,
                &a.id,
                a.force,
                a.docker_context.as_deref(),
            ))
        }
        "ignore" => ignore_item(state, &parsed()?.id).map(|()| Value::Null),
        "sweep" => to_value(lock(&state.sweepable).clone()),
        "fan" => to_value(fan_culprits(state)),
        "deep" => to_value(deep_clean(state, parsed()?.rescan)),
        "deep_run" => {
            let a = parsed()?;
            to_value(deep_clean_run(state, &a.ids, &a.permanent)?)
        }
        "deep_seen" => {
            lock(&state.deep).last_clean = None;
            Ok(Value::Null)
        }
        "stats" => to_value(live_stats(state)),
        "settings_get" => to_value(lock(&state.settings).clone()),
        "settings_set" => {
            let change = serde_json::from_value::<SettingsChange>(args.clone())
                .map_err(|e| format!("Bad request: {e}"))?;
            to_value(set_settings(state, &change)?)
        }
        _ => Err(format!("Unknown operation: {op}")),
    }
}

/// Background loop: note which app is in front every few seconds; once a
/// minute sample processes (leak watch, fan history, alerts); every 10
/// minutes look at Docker and Ollama.
fn spawn_background(state: &'static CleanState) {
    let spawned = std::thread::Builder::new()
        .name("bitties-clean-watch".into())
        .spawn(move || {
            let mut tick: u64 = 0;
            let mut last_level: Option<Level> = None;
            lock(&state.sampler).sample();
            loop {
                std::thread::sleep(Duration::from_secs(3));
                lock(&state.front).poll();
                tick += 1;
                if !tick.is_multiple_of(20) {
                    continue;
                }
                let (stats, readings) = {
                    let mut s = lock(&state.sampler);
                    s.sample();
                    (s.stats(), s.readings())
                };
                // Leak watch + fan history, from the same minute sample.
                let new_leaks = {
                    let mut t = lock(&state.trends);
                    t.record(now_secs(), &readings);
                    let mut seen = lock(&state.leak_notified);
                    let leaks = t.leaks();
                    seen.retain(|k| leaks.iter().any(|l| (l.pid, l.start) == *k));
                    leaks
                        .into_iter()
                        .filter(|l| seen.insert((l.pid, l.start)))
                        .collect::<Vec<_>>()
                };
                let alerts_on = lock(&state.settings).alerts;
                for (i, l) in new_leaks.iter().enumerate() {
                    let msg = format!(
                        "{} grew {} in {}",
                        l.label,
                        fmt_bytes(l.growth.bytes),
                        fmt_duration(l.growth.secs.max(60))
                    );
                    // One notification per minute at most; the rest are only logged.
                    let show = i == 0 && alerts_on;
                    state
                        .log
                        .warn(format!("Leak detected{}", alert_suffix(show, alerts_on)));
                    if show {
                        state.notify(&msg);
                    }
                }
                // Docker + Ollama every 10 minutes (and once right after start):
                // activity is measured over time, and the tab can show the
                // result the moment it opens.
                if tick == 20 || tick.is_multiple_of(200) {
                    let _ = do_scan_services(state);
                }
                let level = alerts::level(&stats);
                if last_level != Some(level) {
                    let name = level_name(level);
                    state.log.info(format!(
                        "Machine is {name}: {}, pressure {:?}, thermal {:?}",
                        summary_line(&stats),
                        stats.pressure,
                        stats.thermal
                    ));
                    last_level = Some(level);
                }
                let alert = lock(&state.alerts).check(&stats, Instant::now());
                if let Some((_, msg)) = alert {
                    state
                        .log
                        .warn(format!("Alert{}", alert_suffix(alerts_on, alerts_on)));
                    if alerts_on {
                        state.notify(msg);
                    }
                }
            }
        });
    if let Err(e) = spawned {
        state
            .log
            .error(format!("Couldn't start the background watch: {e}"));
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Smooth => "smooth",
        Level::Busy => "busy",
        Level::Strained => "strained",
    }
}

/// Why an alert was or wasn't shown, for the log.
fn alert_suffix(shown: bool, alerts_on: bool) -> &'static str {
    if shown {
        " (notified)"
    } else if !alerts_on {
        " (not notified: alerts are off)"
    } else {
        " (not notified)"
    }
}

pub fn summary_line(stats: &Stats) -> String {
    format!(
        "Memory {} of {} · CPU {:.0}%",
        fmt_bytes(stats.mem_used),
        fmt_bytes(stats.mem_total),
        stats.cpu
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(name: &str, cpu: f32, idle_secs: u64) -> ProcInfo {
        ProcInfo {
            pid: 7,
            name: name.into(),
            cmd: vec![name.into()],
            owned_by_user: true,
            cpu,
            idle_secs,
            ..Default::default()
        }
    }

    #[test]
    fn keep_awake_follows_busy_agent_sessions() {
        assert!(agents_busy(&[agent("claude", 12.0, 0)]));
        assert!(agents_busy(&[agent("codex", 0.0, 120)]), "worked 2 min ago");
        assert!(!agents_busy(&[agent("claude", 0.5, 600)]), "quiet 10 min");
        assert!(!agents_busy(&[agent("node", 40.0, 0)]), "not an agent");
        let mut someone_elses = agent("claude", 50.0, 0);
        someone_elses.owned_by_user = false;
        assert!(!agents_busy(&[someone_elses]));
        assert!(!agents_busy(&[]));
    }

    fn leftover(root: u32, port: u16, dir: &str) -> Group {
        Group {
            key: format!("dev:server.js:{dir}"),
            kind: Kind::DevServer,
            title: "server.js dev server".into(),
            detail: Some(dir.into()),
            root,
            members: vec![root],
            app_pid: None,
            memory: 30 * MB,
            cpu: 0.0,
            idle_secs: 0,
            idle_is_lower_bound: true,
            orphaned: true,
            ports: vec![port],
            host_app: None,
            host_root: None,
            growth: None,
        }
    }

    #[test]
    fn incomplete_rows_remain_actionable_without_counting_as_cleaned() {
        let mut done = CleanDone::default();
        let mut outcomes = HashMap::new();
        for (key, failed, bytes) in [("partial", 1, 30), ("ok", 0, 20)] {
            let outcome = deep_outcome(Ok(deepclean::Cleaned {
                bytes,
                trashed: true,
                failed,
            }));
            done.record(
                key.into(),
                deepclean::Removal::Trash,
                outcome,
                &mut outcomes,
            );
        }
        done.record(
            "failed".into(),
            deepclean::Removal::Delete,
            deep_outcome(Err(deepclean::CleanError::Blocked("Busy".into()))),
            &mut outcomes,
        );
        assert_eq!(
            (done.count, done.incomplete, done.cleared, done.trashed),
            (1, 2, 0, 50)
        );
        assert_eq!(done.keys, ["ok"]);
        assert!(
            matches!(&outcomes["partial"], Outcome::Partial { message, disk:30 } if message.contains("1 couldn't be removed"))
        );
        assert!(matches!(outcomes["failed"], Outcome::Refused { .. }));
        assert_eq!(serde_json::to_value(&done).unwrap()["incomplete"], 2);
    }

    #[test]
    fn deep_clean_reuses_a_look_for_ten_minutes() {
        let now = 1_000_000;
        let mut d = DeepStatus::default();
        assert!(should_look(&d, false, now), "first use looks");
        d.scanned_at = Some(now - 9 * 60);
        assert!(!should_look(&d, false, now), "9 minutes old: reused");
        assert!(should_look(&d, true, now), "Look again always looks");
        d.scanned_at = Some(now - 10 * 60);
        assert!(should_look(&d, false, now), "10 minutes old: looks again");
        d.scanning = true;
        assert!(!should_look(&d, true, now), "never two looks at once");
        d.scanning = false;
        d.cleaning = Some(CleanRun::default());
        assert!(!should_look(&d, true, now), "never mid-clean");
    }

    #[test]
    fn many_leftovers_merge_into_one_card() {
        let mut into = leftover(1, 3000, "/a");
        for i in 0..15u32 {
            let next = leftover(10 + i, 4000 + i as u16, "/b");
            assert_eq!(base_title(&into.title), next.title);
            merge_into(&mut into, next);
        }
        assert_eq!(into.title, "server.js dev server ×16");
        assert_eq!(into.members.len(), 16);
        assert_eq!(into.memory, 16 * 30 * MB);
        assert_eq!(into.detail.as_deref(), Some("16 folders"));
        assert_eq!(base_title("Vite ×dev"), "Vite ×dev");
    }

    fn test_state(name: &str) -> (CleanState, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("bitties-clean-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (CleanState::new(&dir, None, Box::new(|_| {})), dir)
    }

    #[test]
    fn settings_change_keeps_the_ignore_list() {
        let (state, dir) = test_state("settings");
        lock(&state.settings).ignored.push("docker:redis".into());
        let saved = set_settings(
            &state,
            &SettingsChange {
                alerts: Some(false),
                deep_clean_days: Some(7),
            },
        )
        .unwrap();
        assert!(!saved.alerts);
        assert_eq!(
            saved.deep_clean_days,
            crate::clean::settings::DEFAULT_DEEP_CLEAN_DAYS,
            "odd cutoffs fall back"
        );
        assert_eq!(saved.ignored, vec!["docker:redis".to_string()]);
        assert_eq!(Settings::load(&state.settings_path), saved);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn logs_exclude_target_names_and_error_details() {
        let target = Target::Model {
            key: "private".into(),
            name: "private".into(),
            memory: 0,
        };
        assert_eq!(target.label(), "model");
        let result = Outcome::Failed {
            message: "sensitive path".into(),
        };
        assert_eq!(outcome_entry(&result).1, "Failed to close");
    }

    #[test]
    fn closing_an_unknown_id_is_refused() {
        let (state, dir) = test_state("close");
        assert!(matches!(
            close_item(&state, "p1-0", false, None),
            Outcome::Refused { .. }
        ));
        assert!(ignore_item(&state, "p1-0").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn odd_requests_fail_cleanly() {
        let (state, dir) = test_state("ops");
        let state: &'static CleanState = Box::leak(Box::new(state));
        assert!(run_op(state, "rm -rf", &Value::Null).is_err());
        assert!(run_op(state, "close", &serde_json::json!({"id": 5})).is_err());
        assert_eq!(
            run_op(state, "sweep", &Value::Null).unwrap(),
            serde_json::json!([])
        );
        assert_eq!(
            run_op(state, "services", &serde_json::json!({"cached": true})).unwrap(),
            Value::Null
        );
        assert!(
            run_op(state, "deep_run", &Value::Null).is_err(),
            "nothing picked"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
