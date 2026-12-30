use electrobun::{Core, Rect, WebviewCallbacks, WebviewOptions, WindowCallbacks, WindowOptions};
use std::collections::VecDeque;
use std::ffi::c_char;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

mod clean;
mod convert;
mod dictation;
// Windows' keyboard hook uses it; the Swift helper has its own copy of the same rule.
#[cfg_attr(not(windows), allow(dead_code))]
mod handsfree;
mod keys;
mod links;
mod mixer;
mod pagemd;
mod prefs;
mod screenshot;
mod setup;
mod shrink;
// Only Windows dictation uses it; macOS tidies with Apple Intelligence.
#[cfg_attr(not(windows), allow(dead_code))]
mod tidy_rules;
mod utilities;
mod webstyle;
#[cfg(windows)]
mod win;
// The Windows helper's platform-neutral parts, so their tests run on the Mac too.
// The drawn pickers' geometry and painter, as `win::draw` and `win::sketch`, so their tests run on the Mac too.
#[cfg(all(test, not(windows)))]
#[allow(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
mod win {
    mod clipboard_privacy;
    pub mod draw;
    pub mod manifest;
    pub mod sketch;
}
#[cfg(all(test, not(windows)))]
#[path = "win/ico.rs"]
#[allow(dead_code)]
mod win_ico;
#[cfg(all(test, not(windows)))]
#[path = "win/resample.rs"]
#[allow(
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
mod win_resample;

use utilities::Toggle;

const SCREENSHOT_SHORTCUT: &str = "CommandOrControl+Shift+4";
const WINDOW_SHORTCUT: &str = "CommandOrControl+Shift+5";

/// One-press capture and clipboard tools, each with its own hotkey.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tool {
    Text,
    Agent,
    Record,
    Colour,
    Style,
    Plain,
    Pin,
    History,
    Markdown,
    Launcher,
}

impl Tool {
    const ALL: [Tool; 10] = [
        Tool::Text,
        Tool::Agent,
        Tool::Record,
        Tool::Colour,
        Tool::Style,
        Tool::Plain,
        Tool::Pin,
        Tool::History,
        Tool::Markdown,
        Tool::Launcher,
    ];

    // Electrobun follows Electron's accelerator names, where ⌥ is `Alt`.
    fn accelerator(self) -> &'static str {
        match self {
            Tool::Text => "CommandOrControl+Shift+2",
            Tool::Agent => "CommandOrControl+Alt+Shift+4",
            Tool::Record => "CommandOrControl+Alt+Shift+5",
            Tool::Colour => "CommandOrControl+Alt+Shift+C",
            Tool::Style => "CommandOrControl+Alt+Shift+F",
            Tool::Plain => "CommandOrControl+Alt+Shift+V",
            Tool::Pin => "CommandOrControl+Alt+Shift+P",
            Tool::History => "CommandOrControl+Alt+Shift+H",
            Tool::Markdown => "CommandOrControl+Alt+Shift+M",
            Tool::Launcher => "Alt+Space",
        }
    }

    /// Page ids and the helper's `<id>-shortcut` events.
    fn id(self) -> &'static str {
        match self {
            Tool::Text => "text",
            Tool::Agent => "agent",
            Tool::Record => "record",
            Tool::Colour => "colour",
            Tool::Style => "style",
            Tool::Plain => "plain",
            Tool::Pin => "pin",
            Tool::History => "history",
            Tool::Markdown => "markdown",
            Tool::Launcher => "launcher",
        }
    }

    fn from_id(id: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|tool| tool.id() == id)
    }

    fn from_accelerator(accelerator: &str) -> Option<Tool> {
        Tool::ALL
            .into_iter()
            .find(|tool| tool.accelerator() == accelerator)
    }

    // The style kit and Markdown copy read browser pages through Apple Events, and the launcher
    // panel is Swift, so they're macOS-only.
    fn available(self) -> bool {
        cfg!(not(windows)) || !matches!(self, Tool::Style | Tool::Markdown | Tool::Launcher)
    }

    fn from_helper_event(kind: &str) -> Option<Tool> {
        Tool::from_id(kind.strip_suffix("-shortcut")?)
    }

    fn index(self) -> usize {
        Tool::ALL.iter().position(|tool| *tool == self).unwrap_or(0)
    }
}

/// Permissions setup may prompt for; anything else from the page is ignored.
const PERM_KINDS: [&str; 4] = ["mic", "accessibility", "input", "screen"];

// The swallowing tap, the global shortcut and the page can each see one press; it runs once.
const TOOL_DEBOUNCE_MS: u64 = 400;
static TOOL_LAST_MS: [AtomicU64; Tool::ALL.len()] = [const { AtomicU64::new(0) }; Tool::ALL.len()];

struct AppState {
    core: &'static Core,
    bundle_paths: electrobun::BundlePaths,
    data_dir: PathBuf,
    home_dir: PathBuf,
}

// Room for the dock and the Clean list without squeezing.
// macOS routes ⌘V/⌘C/⌘X/⌘A/⌘Z to text fields only through Edit menu items; without them paste does nothing.
// This JSON goes straight to the native menu builder, which skips the TypeScript API's defaults:
// an item without `"enabled": true` is disabled, one without a label is blank, and only "divider" separates.
#[cfg_attr(windows, allow(dead_code))]
const APP_MENU: &str = r#"[
  {"label": "Bitties", "enabled": true, "submenu": [
    {"label": "Hide Bitties", "role": "hide", "accelerator": "CommandOrControl+H", "enabled": true},
    {"label": "Hide Others", "role": "hideOthers", "accelerator": "CommandOrControl+Alt+H", "enabled": true},
    {"label": "Show All", "role": "showAll", "enabled": true},
    {"type": "divider"},
    {"label": "Quit Bitties", "role": "quit", "accelerator": "CommandOrControl+Q", "enabled": true}
  ]},
  {"label": "Edit", "enabled": true, "submenu": [
    {"label": "Undo", "role": "undo", "enabled": true},
    {"label": "Redo", "role": "redo", "enabled": true},
    {"type": "divider"},
    {"label": "Cut", "role": "cut", "enabled": true},
    {"label": "Copy", "role": "copy", "enabled": true},
    {"label": "Paste", "role": "paste", "enabled": true},
    {"label": "Select All", "role": "selectAll", "enabled": true}
  ]}
]"#;
const WINDOW_WIDTH: f64 = 440.0;
const WINDOW_HEIGHT: f64 = 640.0;

static APP_STATE: OnceLock<AppState> = OnceLock::new();
static MAIN_WEBVIEW_ID: OnceLock<u32> = OnceLock::new();
static MAIN_WINDOW_ID: OnceLock<u32> = OnceLock::new();
#[cfg(windows)]
static TRAY_ID: OnceLock<u32> = OnceLock::new();
static SCREENSHOT_RUNNING: AtomicBool = AtomicBool::new(false);
// Where the helper's answer to `pick` goes; the screenshot thread waits on the other end.
static PICK_REPLY: Mutex<Option<mpsc::Sender<screenshot::Pick>>> = Mutex::new(None);
// A picker left open this long counts as cancelled, so a lost answer can't block screenshots for good.
const PICK_TIMEOUT: Duration = Duration::from_mins(10);
static STYLE_RUNNING: AtomicBool = AtomicBool::new(false);
static MARKDOWN_RUNNING: AtomicBool = AtomicBool::new(false);
// Latest page style kit and tidy-up problem, replayed when the page (re)loads.
static LAST_STYLE_JS: Mutex<Option<String>> = Mutex::new(None);
static LAST_TIDY_JS: Mutex<Option<String>> = Mutex::new(None);
// Latest dictation status, replayed when the page (re)loads after the helper reported it.
static LAST_DICTATION_JS: Mutex<Option<String>> = Mutex::new(None);
// The speech languages the helper offers, replayed when the page (re)loads.
static LAST_LANGUAGES_JS: Mutex<Option<String>> = Mutex::new(None);
// The file picked for Convert; the page only ever sends back a format id.
static CONVERT_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);
static SETUP: Mutex<setup::Setup> = Mutex::new(setup::Setup {
    version: setup::SETUP_VERSION,
    done: false,
    step: 0,
});
static PREFS: Mutex<prefs::Prefs> = Mutex::new(prefs::Prefs {
    tidy_dictation: false,
    clean_links: false,
    gif_clips: false,
    clipboard_history: false,
    shrink_images: false,
    window_snap: false,
    keep_awake_mode: utilities::KeepAwakeMode::Always,
    dictation_language: String::new(),
});

fn main() {
    if let Err(err) = run() {
        eprintln!("[bitties] {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let core: &'static Core = Box::leak(Box::new(Core::load()?));
    let bundle_paths = electrobun::resolve_bundle_paths()?;
    let app_info = electrobun::resolve_app_info_from_bundle(&bundle_paths)?;
    let paths = electrobun::Paths::resolve(&app_info)?;

    APP_STATE
        .set(AppState {
            core,
            bundle_paths,
            data_dir: PathBuf::from(paths.user_data),
            home_dir: PathBuf::from(paths.home),
        })
        .map_err(|_| "failed to initialize app state".to_string())?;

    // UI is created off the main thread, which is owned by the native event loop below.
    thread::spawn(create_ui);
    core.run_main_thread(&app_info)
}

fn create_ui() {
    // Give the native event loop a moment to start before creating windows.
    thread::sleep(Duration::from_millis(150));
    let Some(state) = APP_STATE.get() else {
        return;
    };

    if let Err(err) = state
        .core
        .configure_webview_runtime_from_executable_dir(&state.bundle_paths, 0)
    {
        eprintln!("[bitties] failed to configure webview runtime: {err}");
        return;
    }

    let mut window_options =
        WindowOptions::new("Bitties", Rect::new(0.0, 0.0, WINDOW_WIDTH, WINDOW_HEIGHT));
    window_options.centered = true;
    // Transparent titlebar: the page's background runs under the traffic lights.
    // Windows keeps its own title bar, with its own minimise and close buttons.
    #[cfg(not(windows))]
    {
        window_options.title_bar_style = "hiddenInset";
        window_options.style.full_size_content_view = true;
    }
    window_options.callbacks = WindowCallbacks {
        close: Some(main_window_closed),
        // The close button hides the window and the app keeps running: the Dock icon brings it
        // back on macOS, the tray icon's Open on Windows.
        #[cfg(any(target_os = "macos", windows))]
        should_close: Some(hide_instead_of_closing),
        ..WindowCallbacks::default()
    };

    let window_id = match state.core.create_window(window_options) {
        Ok(id) => id,
        Err(err) => {
            eprintln!("[bitties] failed to create window: {err}");
            let _ = state.core.stop_event_loop();
            return;
        }
    };

    let _ = MAIN_WINDOW_ID.set(window_id);

    let secret_key = match webview_secret_key() {
        Ok(key) => key,
        Err(err) => {
            eprintln!("[bitties] failed to generate webview secret key: {err}");
            let _ = state.core.close_window(window_id);
            return;
        }
    };

    let mut webview_options = WebviewOptions::new(
        window_id,
        "views://mainview/index.html",
        Rect::new(0.0, 0.0, WINDOW_WIDTH, WINDOW_HEIGHT),
    );
    webview_options.secret_key = &secret_key;
    // Unsandboxed so the full preload runs; it handles dragging the window by its top strip.
    webview_options.sandbox = false;
    webview_options.callbacks = WebviewCallbacks {
        decide_navigation: Some(allow_app_navigation),
        event: Some(electrobun::noop_webview_event),
        event_bridge: Some(webview_event_bridge),
        ..WebviewCallbacks::default()
    };

    match state.core.create_webview(webview_options) {
        Ok(webview_id) => {
            let _ = MAIN_WEBVIEW_ID.set(webview_id);
        }
        Err(err) => {
            eprintln!("[bitties] failed to create webview: {err}");
            let _ = state.core.close_window(window_id);
            return;
        }
    }

    // WebView2 handles Ctrl+C/V itself; only macOS needs Edit menu items for them.
    #[cfg(not(windows))]
    if let Err(err) = state.core.set_application_menu_json(APP_MENU, None) {
        eprintln!("[bitties] failed to set the app menu: {err}");
    }
    // Quit (Cmd+Q, the Dock's Quit) is now the way out, so it must clean up like closing did.
    if let Err(err) = state.core.set_quit_requested_handler(Some(quit_requested)) {
        eprintln!("[bitties] failed to set the quit handler: {err}");
    }
    #[cfg(target_os = "macos")]
    if let Err(err) = state.core.set_app_reopen_handler(Some(dock_icon_clicked)) {
        eprintln!("[bitties] failed to set the Dock reopen handler: {err}");
    }
    #[cfg(windows)]
    match win::tray::create(&state.data_dir, tray_clicked) {
        Ok(tray_id) => {
            let _ = TRAY_ID.set(tray_id);
        }
        Err(err) => eprintln!("[bitties] {err}"),
    }
    load_saved_state(&state.data_dir);
    register_screenshot_shortcut(state.core);
    clean::app::start(
        &state.data_dir,
        Some(&state.home_dir),
        Box::new(on_clean_event),
    );
    if let Err(err) = dictation::start(&state.data_dir, on_dictation_event) {
        eprintln!("[bitties] {err}");
        on_dictation_event(&dictation::Event {
            kind: "error".to_string(),
            text: err,
            pasted: false,
        });
    } else {
        send_helper_state();
    }
}

// Saved switches for the helper, and switch states so the launcher shows them from its first press.
fn send_helper_state() {
    send_prefs_to_helper();
    request_utility_states();
}

fn lock_prefs() -> std::sync::MutexGuard<'static, prefs::Prefs> {
    PREFS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn load_saved_state(data_dir: &Path) {
    let prefs = prefs::Prefs::load(&prefs::Prefs::path(data_dir));
    // Nothing is running yet, so this only picks the mode the switch will use.
    let _ = utilities::set_keep_awake_mode(prefs.keep_awake_mode);
    *lock_prefs() = prefs;
    // A timed Keep awake turns itself off; the page follows.
    utilities::on_keep_awake_end(|| {
        request_utility_states();
    });
    *lock_setup() = setup::Setup::load(&setup::Setup::path(data_dir));
}

fn lock_setup() -> std::sync::MutexGuard<'static, setup::Setup> {
    SETUP.lock().unwrap_or_else(PoisonError::into_inner)
}

fn send_setup() {
    let js = lock_setup().page_js();
    eval_in_ui(&js);
}

// `setup-step` saves where the user is, so a relaunch (Screen Recording) comes back there.
fn save_setup(change: impl FnOnce(setup::Setup) -> setup::Setup) {
    let Some(state) = APP_STATE.get() else {
        return;
    };
    let saved = {
        let mut setup = lock_setup();
        *setup = change(*setup);
        setup.save(&setup::Setup::path(&state.data_dir))
    };
    if let Err(err) = saved {
        warn_save_failed(
            "Setup progress wasn't saved. You may see these steps again next time.",
            &err,
        );
    }
}

fn warn_save_failed(message: &str, err: &std::io::Error) {
    eprintln!("[bitties] {message} {err}");
    if let Some(state) = APP_STATE.get() {
        let _ = state.core.show_message_box(electrobun::MessageBoxOptions {
            box_type: "warning",
            title: "Bitties",
            message,
            detail: "Check available space and folder permissions, then try again.",
            buttons: &["OK"],
            default_id: 0,
            cancel_id: 0,
        });
    }
}

fn send_prefs_to_helper() {
    let commands = lock_prefs().helper_commands();
    for command in commands {
        dictation::send(&command);
    }
}

fn send_prefs() {
    let json = lock_prefs().to_page_json();
    eval_in_ui(&format!("window.bitties?.onPrefs({json});"));
}

// Applies `change` and saves; false when it changed nothing worth saving.
fn save_prefs(change: impl FnOnce(&mut prefs::Prefs) -> bool) -> bool {
    let Some(state) = APP_STATE.get() else {
        return false;
    };
    let result = lock_prefs().change_and_save(&prefs::Prefs::path(&state.data_dir), change);
    result.unwrap_or_else(|err| {
        warn_save_failed(
            "Couldn't save that setting. The previous setting is still in use.",
            &err,
        );
        false
    })
}

// Saves the switch, tells the helper, and echoes the saved state back to the page.
fn set_pref(name: &str, on: bool) {
    if !save_prefs(|prefs| prefs.set(name, on)) {
        send_prefs();
        return;
    }
    dictation::send(&format!("pref {name} {}", if on { "on" } else { "off" }));
    send_prefs();
}

// The helper switches language (downloading Apple's model for it if needed); the page gets the saved id back.
fn set_dictation_language(id: &str) {
    if save_prefs(|prefs| prefs.set_dictation_language(id)) {
        dictation::send(&lock_prefs().language_command());
    }
    send_prefs();
}

// A running Keep awake switches to the new mode straight away.
fn set_keep_awake_mode(mode: utilities::KeepAwakeMode) {
    if save_prefs(|prefs| {
        prefs.keep_awake_mode = mode;
        true
    }) && let Err(err) = utilities::set_keep_awake_mode(mode)
    {
        send_utility_error(Toggle::KeepAwake.id(), &err);
    }
    send_prefs();
    send_utility_states();
}

fn on_dictation_event(event: &dictation::Event) {
    if let Some(tool) = Tool::from_helper_event(&event.kind) {
        run_tool(tool);
        return;
    }
    if event.kind == "launch" {
        launch(&event.text);
        return;
    }
    if event.kind == "tidy-unavailable" {
        let js = format!(
            "window.bitties?.onTidyUnavailable({});",
            electrobun::json_string_literal(&event.text)
        );
        eval_in_ui(&js);
        *LAST_TIDY_JS.lock().unwrap_or_else(PoisonError::into_inner) = Some(js);
        return;
    }
    if matches!(
        event.kind.as_str(),
        "plain-pasted" | "plain-error" | "history-pasted" | "image-shrunk"
    ) {
        eval_in_ui(&clipboard_js(&event.kind, &event.text));
        return;
    }
    if event.kind == "link-copied" {
        clean_copied_link(&event.text);
        return;
    }
    if event.kind == "image-copied" {
        shrink_copied_image(&event.text);
        return;
    }
    if event.kind == "mixer" {
        if let Some(apps) = mixer::parse_list(&event.text) {
            let json = serde_json::to_value(apps).unwrap_or_default();
            eval_in_ui(&format!("window.bitties?.onMixer({json});"));
        }
        return;
    }
    if event.kind == "mixer-error" {
        send_utility_error("mixer", &event.text);
        return;
    }
    if let Some(stage) = event.kind.strip_prefix("convert-") {
        on_convert_event(stage, &event.text);
        return;
    }
    if let Some(status) = capture_status(&event.kind) {
        notify_ui(status, &event.text);
        // Point & Tell ends a dictation too, so the Dictation tab moves on from "Turning speech into text".
        if event.kind == "shot-note" {
            let js = dictation_js(event);
            eval_in_ui(&js);
            *LAST_DICTATION_JS
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(js);
        }
        return;
    }
    if let Some(pick) = screenshot::parse_pick(&event.kind, &event.text) {
        let reply = PICK_REPLY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(reply) = reply {
            let _ = reply.send(pick);
        }
        return;
    }
    if event.kind == "screenshot-shortcut" {
        start_screenshot(screenshot::Mode::Area);
        return;
    }
    if event.kind == "window-shortcut" {
        start_screenshot(screenshot::Mode::Window);
        return;
    }
    if event.kind == "keys" {
        eval_in_ui(&held_keys_js(&event.text));
        return;
    }
    if matches!(event.kind.as_str(), "perms" | "model" | "languages") {
        on_speech_setup_event(&event.kind, &event.text);
        return;
    }
    let js = dictation_js(event);
    eval_in_ui(&js);
    *LAST_DICTATION_JS
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some(js);
}

// Permissions, speech model progress and speech languages, for setup and the Dictation tab.
fn on_speech_setup_event(kind: &str, text: &str) {
    let js = match kind {
        "perms" => perms_js(text),
        "model" => model_js(text),
        _ => languages_js(text),
    };
    let Some(js) = js else {
        return;
    };
    eval_in_ui(&js);
    if kind == "languages" {
        *LAST_LANGUAGES_JS
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(js);
    }
}

// The helper only replaces the link if nothing else was copied since (same changeCount).
fn clean_copied_link(text: &str) {
    let Some((change_count, url)) = links::parse_copied(text) else {
        return;
    };
    if let Some(cleaned) = links::clean(url) {
        dictation::send(&format!("set-link {change_count} {cleaned}"));
        eval_in_ui(&clipboard_js("link-cleaned", &cleaned));
    }
}

// The helper drops the answer if something newer was copied meanwhile (same changeCount).
fn shrink_copied_image(text: &str) {
    let Some(copied) = shrink::parse_copied(text) else {
        return;
    };
    if let Some(plan) = shrink::plan(copied.width, copied.height, copied.has_alpha) {
        dictation::send(&shrink::command(copied.change_count, plan));
    }
}

// Utilities › Convert: a native file dialog, then the page lists what the file can become.
fn pick_file_to_convert() {
    let Some(state) = APP_STATE.get() else {
        return;
    };
    // Windows' dialog doesn't expand "~".
    let start = state.home_dir.to_string_lossy();
    let options = electrobun::OpenFileDialogOptions {
        starting_folder: &start,
        allowed_file_types: "*",
        can_choose_files: true,
        can_choose_directory: false,
        allows_multiple_selection: false,
    };
    let picked = match state.core.open_file_dialog(options) {
        Ok(raw) => convert::first_path(&raw),
        Err(err) => {
            eval_in_ui(&convert_js("error", &err.into()));
            return;
        }
    };
    let Some(path) = picked else {
        return;
    };
    match convert::picked_json(&path, cfg!(windows)) {
        Ok(details) => {
            *CONVERT_FILE.lock().unwrap_or_else(PoisonError::into_inner) = Some(path);
            eval_in_ui(&convert_js("picked", &details));
        }
        Err(err) => eval_in_ui(&convert_js("error", &err.into())),
    }
}

fn start_convert(id: &str) {
    let input = CONVERT_FILE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(input) = input else {
        return;
    };
    let Some(target) = convert::choice(&input, id, cfg!(windows)) else {
        return;
    };
    let command = convert::output_path(&input, target, Path::exists)
        .and_then(|output| convert::command(target, &input, &output));
    match command {
        Some(command) => {
            dictation::send(&command);
            eval_in_ui(&convert_js("progress", &0.into()));
        }
        None => eval_in_ui(&convert_js(
            "error",
            &"Bitties can't save next to that file.".into(),
        )),
    }
}

// `convert-progress <0..1>`, `convert-done <output path>` or `convert-error <message>` from the helper.
fn on_convert_event(stage: &str, text: &str) {
    match stage {
        "progress" => {
            if let Ok(fraction) = text.parse::<f64>() {
                eval_in_ui(&convert_js("progress", &fraction.clamp(0.0, 1.0).into()));
            }
        }
        "done" => {
            if let Some(state) = APP_STATE.get()
                && let Err(err) = state.core.show_item_in_folder(text)
            {
                eprintln!("[bitties] couldn't show the converted file: {err}");
            }
            let name = Path::new(text)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            eval_in_ui(&convert_js("done", &name.into()));
        }
        "error" => eval_in_ui(&convert_js("error", &text.into())),
        _ => {}
    }
}

// `window.bitties.onConvert(stage, detail)`; detail is JSON from Rust, never page input.
fn convert_js(stage: &str, detail: &serde_json::Value) -> String {
    format!(
        "window.bitties?.onConvert({}, {detail});",
        electrobun::json_string_literal(stage)
    )
}

// Clipboard tools report to the Utilities tab: `window.bitties.onClipboard(kind, text)`.
fn clipboard_js(kind: &str, text: &str) -> String {
    format!(
        "window.bitties?.onClipboard({}, {});",
        electrobun::json_string_literal(kind),
        electrobun::json_string_literal(text)
    )
}

// Helper events from the capture tools, as `onScreenshot` statuses for the Capture tab.
fn capture_status(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "text-copied" => "text-copied",
        "text-empty" => "text-empty",
        "colour-copied" => "colour-copied",
        "record-selecting" => "record-selecting",
        "record-cancelled" => "cancelled",
        "recording" => "recording",
        "clip-done" => "clip-done",
        "capture-error" => "error",
        "pin-empty" => "pin-empty",
        "shot-note" => "shot-note",
        _ => return None,
    })
}

fn on_clean_event(event: clean::app::Event) {
    match event {
        clean::app::Event::Notify(body) => {
            let Some(state) = APP_STATE.get() else {
                return;
            };
            let options = electrobun::NotificationOptions {
                title: "Bitties",
                body: &body,
                subtitle: "",
                silent: false,
            };
            if let Err(err) = state.core.show_notification(options) {
                eprintln!("[bitties] failed to show notification: {err}");
            }
        }
        clean::app::Event::Deep(status) => {
            eval_in_ui(&format!("window.bitties?.onCleanProgress({status});"));
        }
    }
}

// Replies to a numbered page request: `window.bitties.<handler>(req, ok, value)`.
fn reply_js(handler: &str, req: u64, result: &Result<serde_json::Value, String>) -> String {
    let (ok, value) = match result {
        Ok(value) => (true, value.clone()),
        Err(err) => (false, serde_json::Value::String(err.clone())),
    };
    format!("window.bitties?.{handler}({req}, {ok}, {value});")
}

fn dictation_js(event: &dictation::Event) -> String {
    format!(
        "window.bitties?.onDictation({}, {}, {});",
        electrobun::json_string_literal(&event.kind),
        electrobun::json_string_literal(&event.text),
        event.pasted
    )
}

// Which of ⇧ ⌘ 4 fn are held right now, space separated, so the page can press its keycaps.
fn held_keys_js(keys: &str) -> String {
    format!(
        "window.bitties?.onKeysHeld({});",
        electrobun::json_string_literal(keys)
    )
}

// The helper's permission rows, re-serialised so only a JSON object ever reaches the page.
fn perms_js(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value
        .is_object()
        .then(|| format!("window.bitties?.onPerms({value});"))
}

// `{"languages":[{"id","name"}],"current","system"}` from the helper, for the language pickers.
fn languages_js(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    value["languages"]
        .is_array()
        .then(|| format!("window.bitties?.onLanguages({value});"))
}

// Speech model download progress, `<done> <total>` bytes.
fn model_js(text: &str) -> Option<String> {
    let (done, total) = text.split_once(' ')?;
    let (done, total): (u64, u64) = (done.parse().ok()?, total.parse().ok()?);
    Some(format!("window.bitties?.onModel({done}, {total});"))
}

// Settings panes the page may open, by name; the page never sends a URL.
fn settings_url(kind: &str) -> Option<&'static str> {
    if cfg!(windows) {
        return match kind {
            "mic" => Some("ms-settings:privacy-microphone"),
            // Keys unlock with Windows Hello; this is where a PIN is set up.
            "hello" => Some("ms-settings:signinoptions"),
            _ => None,
        };
    }
    Some(match kind {
        "mic" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
        "accessibility" => {
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
        }
        "input" => "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent",
        "screen" => "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        "screenshots" | "globe" => {
            "x-apple.systempreferences:com.apple.Keyboard-Settings.extension"
        }
        _ => return None,
    })
}

// The .app around the executable; a bare dev binary has none.
fn app_bundle(exe_dir: &Path) -> Option<PathBuf> {
    exe_dir
        .ancestors()
        .find(|dir| dir.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

fn open_settings(kind: &str) {
    let (Some(state), Some(url)) = (APP_STATE.get(), settings_url(kind)) else {
        return;
    };
    if let Err(err) = state.core.open_external(url) {
        eprintln!("[bitties] could not open Settings: {err}");
    }
    // Lists you add apps to by hand get the drag-me-in panel under System Settings.
    if cfg!(target_os = "macos") && matches!(kind, "accessibility" | "input" | "screen") {
        let app = app_bundle(&state.bundle_paths.exe_dir)
            .map(|app| app.display().to_string())
            .unwrap_or_default();
        dictation::send(&format!("guide {kind} {app}"));
    }
}

// `sh -c <script> sh <pid> <app>`: waits for this process to exit, then opens the app again.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn relaunch_args(pid: u32, app: &Path) -> [String; 5] {
    [
        "-c".to_string(),
        r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open "$2""#
            .to_string(),
        "sh".to_string(),
        pid.to_string(),
        app.display().to_string(),
    ]
}

// Screen Recording only takes effect after a relaunch; setup comes back on the same step.
#[cfg(target_os = "macos")]
fn relaunch() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let Some(state) = APP_STATE.get() else {
        return;
    };
    let Some(app) = app_bundle(&state.bundle_paths.exe_dir) else {
        eprintln!("[bitties] can't reopen: not running from a .app");
        return;
    };
    // Its own process group, so it outlives Bitties; never waited on for the same reason.
    #[allow(clippy::zombie_processes)]
    let spawned = Command::new("/bin/sh")
        .args(relaunch_args(std::process::id(), &app))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    match spawned {
        Ok(_) => shut_down(),
        Err(err) => eprintln!("[bitties] can't reopen: {err}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn relaunch() {}

fn replay_dictation_status() {
    let last = LAST_DICTATION_JS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    if let Some(js) = last {
        eval_in_ui(&js);
    }
}

fn register_screenshot_shortcut(core: &Core) {
    if let Err(err) = core.set_global_shortcut_callback(Some(global_shortcut_pressed)) {
        eprintln!("[bitties] failed to set global shortcut callback: {err}");
        return;
    }
    let tools = Tool::ALL
        .into_iter()
        .filter(|tool| tool.available())
        .map(Tool::accelerator);
    for shortcut in [SCREENSHOT_SHORTCUT, WINDOW_SHORTCUT]
        .into_iter()
        .chain(tools)
    {
        match core.register_global_shortcut(shortcut) {
            Ok(true) => {}
            Ok(false) => eprintln!("[bitties] could not register {shortcut}"),
            Err(err) => eprintln!("[bitties] failed to register {shortcut}: {err}"),
        }
    }
}

extern "C" fn global_shortcut_pressed(accelerator: *const c_char) {
    match electrobun::c_string_to_string(accelerator).as_str() {
        SCREENSHOT_SHORTCUT => start_screenshot(screenshot::Mode::Area),
        WINDOW_SHORTCUT => start_screenshot(screenshot::Mode::Window),
        other => {
            if let Some(tool) = Tool::from_accelerator(other) {
                run_tool(tool);
            }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

// True the first time in a debounce window; later copies of the same press are dropped.
fn first_press(tool: Tool, now: u64) -> bool {
    let last = &TOOL_LAST_MS[tool.index()];
    let previous = last.load(Ordering::Acquire);
    if now.saturating_sub(previous) < TOOL_DEBOUNCE_MS {
        return false;
    }
    last.compare_exchange(previous, now, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn run_tool(tool: Tool) {
    if !tool.available() || !first_press(tool, now_ms()) {
        return;
    }
    match tool {
        Tool::Text => start_screenshot(screenshot::Mode::Text),
        Tool::Agent => start_screenshot(screenshot::Mode::Agent),
        Tool::Record => dictation::send("record-toggle"),
        Tool::Colour => dictation::send("pick-colour"),
        Tool::Style => start_style_kit(),
        Tool::Plain => dictation::send("paste-plain"),
        Tool::Pin => dictation::send("pin"),
        Tool::History => dictation::send("history-show"),
        Tool::Markdown => start_markdown(),
        Tool::Launcher => dictation::send("launcher-show"),
    }
}

/// What a launcher row does when it's picked.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Launch {
    Screenshot(screenshot::Mode),
    Tool(Tool),
    Flip(Toggle),
    Open,
}

fn launch_action(id: &str) -> Option<Launch> {
    match id {
        "area" => Some(Launch::Screenshot(screenshot::Mode::Area)),
        "window" => Some(Launch::Screenshot(screenshot::Mode::Window)),
        "open" => Some(Launch::Open),
        "launcher" => None,
        _ => Tool::from_id(id)
            .map(Launch::Tool)
            .or_else(|| Toggle::from_id(id).map(Launch::Flip)),
    }
}

fn launch(id: &str) {
    match launch_action(id) {
        Some(Launch::Screenshot(mode)) => start_screenshot(mode),
        Some(Launch::Tool(tool)) => run_tool(tool),
        Some(Launch::Flip(toggle)) => {
            thread::spawn(move || {
                let flipped = utilities::is_on(toggle).and_then(|on| utilities::set(toggle, !on));
                if let Err(err) = flipped {
                    send_utility_error(toggle.id(), &err);
                }
                send_utility_states();
            });
        }
        Some(Launch::Open) => {
            #[cfg(any(target_os = "macos", windows))]
            show_main_window();
        }
        None => {}
    }
}

// The webview is unsandboxed, so it may only ever show the app's own bundled pages.
extern "C" fn allow_app_navigation(_webview_id: u32, url: *const c_char) -> u32 {
    u32::from(is_app_url(&electrobun::c_string_to_string(url)))
}

fn is_app_url(url: &str) -> bool {
    url == "views://mainview/index.html"
}

#[derive(Debug, PartialEq, serde::Deserialize)]
struct HostMessage {
    action: String,
    id: Option<String>,
    on: Option<bool>,
    // Screenshot: "window" picks a window; anything else drags an area.
    mode: Option<String>,
    // Clean and Keys requests: operation, request number for the reply, and its arguments.
    op: Option<String>,
    req: Option<u64>,
    // Setup: the step the page moved to.
    step: Option<u32>,
    // Volume mixer: an app's new level, 0 to 1.
    level: Option<f64>,
    #[serde(default)]
    args: serde_json::Value,
}

// Receives `window.__electrobunSendToHost(...)` calls from the webview.
extern "C" fn webview_event_bridge(webview_id: u32, message: *const c_char) {
    if MAIN_WEBVIEW_ID.get() != Some(&webview_id) {
        return;
    }
    let Some(message) = parse_host_message(&electrobun::c_string_to_string(message)) else {
        return;
    };
    match message.action.as_str() {
        "screenshot" => start_screenshot(screenshot_mode(message.mode.as_deref())),
        "dictation-status" => replay_dictation_status(),
        "tool" => {
            if let Some(tool) = message.id.as_deref().and_then(Tool::from_id) {
                run_tool(tool);
            }
        }
        "prefs-get" => {
            send_prefs();
            replay_capture_state();
        }
        "copy-swatch" => {
            if let Some(hex) = message.id.as_deref() {
                copy_swatch(hex);
            }
        }
        "pref-set" => {
            if let (Some(name), Some(on)) = (message.id.as_deref(), message.on) {
                set_pref(name, on);
            }
        }
        "dictation-language" => {
            if let Some(id) = message.id.as_deref() {
                set_dictation_language(id);
            }
        }
        "utilities-refresh" => {
            request_utility_states();
        }
        "keep-awake-mode" => {
            if let Some(mode) = message
                .id
                .as_deref()
                .and_then(utilities::KeepAwakeMode::from_id)
            {
                thread::spawn(move || set_keep_awake_mode(mode));
            }
        }
        "utility-set" => {
            let toggle = message.id.as_deref().and_then(Toggle::from_id);
            if let (Some(toggle), Some(on)) = (toggle, message.on) {
                thread::spawn(move || {
                    if let Err(err) = utilities::set(toggle, on) {
                        send_utility_error(toggle.id(), &err);
                    }
                    send_utility_states();
                });
            }
        }
        "clean" => {
            if let (Some(op), Some(req)) = (message.op, message.req) {
                host_read(
                    "clean",
                    "onClean",
                    clean::app::handle,
                    op,
                    req,
                    message.args,
                );
            }
        }
        "keys" => {
            if let (Some(op), Some(req)) = (message.op, message.req) {
                host_read("keys", "onKeys", keys::handle, op, req, message.args);
            }
        }
        "mixer-list" => dictation::send("mixer-list"),
        "mixer-set" => {
            if let (Some(app), Some(level)) = (message.id.as_deref(), message.level)
                && let Some(command) = mixer::set_command(app, level)
            {
                dictation::send(&command);
            }
        }
        "convert-pick" => {
            thread::spawn(pick_file_to_convert);
        }
        "convert" => {
            if let Some(id) = message.id {
                thread::spawn(move || start_convert(&id));
            }
        }
        "sleep-display" => {
            thread::spawn(|| {
                if let Err(err) = utilities::sleep_display() {
                    send_utility_error("sleep-display", &err);
                }
            });
        }
        _ => handle_setup_message(&message),
    }
}

// First-run setup: progress, permissions, Settings panes and the shortcut fixes.
fn handle_setup_message(message: &HostMessage) {
    match message.action.as_str() {
        "setup-get" => send_setup(),
        "setup-step" => {
            if let Some(step) = message.step {
                save_setup(|setup| setup.at_step(step));
            }
        }
        "setup-done" => save_setup(|_| setup::Setup::finished()),
        "perms" => dictation::send("perms"),
        "perm-request" => {
            if let Some(kind) = message
                .id
                .as_deref()
                .filter(|kind| PERM_KINDS.contains(kind))
            {
                dictation::send(&format!("perm-request {kind}"));
            }
        }
        "perm-open" => {
            if let Some(kind) = message.id.as_deref() {
                open_settings(kind);
            }
        }
        "guide-stop" => dictation::send("guide-stop"),
        "fix-shortcuts" => {
            let id = message.id.as_deref();
            if let Some(id) = id.filter(|id| matches!(*id, "screenshots" | "globe")) {
                dictation::send(&format!("fix {id}"));
            }
        }
        "model-download" => {
            if cfg!(windows) {
                dictation::send("model-download");
            }
        }
        "relaunch" => {
            thread::spawn(relaunch);
        }
        _ => {}
    }
}

/// Reads a `host-message` event-bridge payload: `{ action, id?, on?, op?, req?, args? }`.
fn parse_host_message(raw: &str) -> Option<HostMessage> {
    if electrobun::json_string_field(raw, "eventName")? != "host-message" {
        return None;
    }
    let detail = electrobun::json_string_field(raw, "detail")?;
    serde_json::from_str(&detail).ok()
}

// Home refreshes can arrive faster than the `defaults` reads finish. One reader runs at a time, and
// a request made meanwhile makes it go round once more, rather than piling up a thread per request.
struct Coalesce {
    busy: AtomicBool,
    again: AtomicBool,
}

impl Coalesce {
    /// True when the caller should start the worker.
    fn ask(&self) -> bool {
        self.again.store(true, Ordering::SeqCst);
        !self.busy.swap(true, Ordering::SeqCst)
    }

    fn run(&self, round: impl Fn()) {
        loop {
            while self.again.swap(false, Ordering::SeqCst) {
                round();
            }
            self.busy.store(false, Ordering::SeqCst);
            // A request that landed after the last check starts the next round itself.
            if !self.again.load(Ordering::SeqCst) || self.busy.swap(true, Ordering::SeqCst) {
                return;
            }
        }
    }
}

static UTILITY_STATES: Coalesce = Coalesce {
    busy: AtomicBool::new(false),
    again: AtomicBool::new(false),
};

// Reads the page repeats (Clean's timers, Keys opening) each get one worker, and a repeat still
// waiting shares its reply. So a read stuck behind a prompt or a slow command doesn't pile up threads.
type ReadHandler = fn(&str, &serde_json::Value) -> Result<serde_json::Value, String>;

struct ReadLane {
    source: &'static str,
    op: &'static str,
    reply: &'static str,
    handle: ReadHandler,
    queue: Mutex<VecDeque<(serde_json::Value, Vec<u64>)>>,
    wake: Condvar,
    started: Once,
}

const fn read_lane(
    source: &'static str,
    op: &'static str,
    reply: &'static str,
    handle: ReadHandler,
) -> ReadLane {
    ReadLane {
        source,
        op,
        reply,
        handle,
        queue: Mutex::new(VecDeque::new()),
        wake: Condvar::new(),
        started: Once::new(),
    }
}

static READ_LANES: [ReadLane; 7] = [
    read_lane("clean", "stats", "onClean", clean::app::handle),
    read_lane("clean", "scan", "onClean", clean::app::handle),
    read_lane("clean", "services", "onClean", clean::app::handle),
    read_lane("clean", "deep", "onClean", clean::app::handle),
    read_lane("clean", "sweep", "onClean", clean::app::handle),
    read_lane("clean", "settings_get", "onClean", clean::app::handle),
    read_lane("keys", "list", "onKeys", keys::handle),
];

// Reads the page repeats go through their lane; any other request keeps a thread of its own.
fn host_read(
    source: &'static str,
    reply: &'static str,
    handle: ReadHandler,
    op: String,
    req: u64,
    args: serde_json::Value,
) {
    match read_lane_for(source, &op) {
        Some(lane) => queue_read(lane, args, req),
        None => {
            thread::spawn(move || {
                let result = handle(&op, &args);
                eval_in_ui(&reply_js(reply, req, &result));
            });
        }
    }
}

fn read_lane_for(source: &str, op: &str) -> Option<usize> {
    READ_LANES
        .iter()
        .position(|lane| lane.source == source && lane.op == op)
}

fn queue_read(lane: usize, args: serde_json::Value, req: u64) {
    let state = &READ_LANES[lane];
    state.started.call_once(|| {
        thread::spawn(move || read_lane_worker(lane));
    });
    let mut queue = state.queue.lock().unwrap_or_else(PoisonError::into_inner);
    push_read_request(&mut queue, args, req);
    drop(queue);
    state.wake.notify_one();
}

// A repeat of a request still waiting shares its reply instead of queuing again.
fn push_read_request(
    queue: &mut VecDeque<(serde_json::Value, Vec<u64>)>,
    args: serde_json::Value,
    req: u64,
) {
    match queue.iter_mut().find(|(queued, _)| *queued == args) {
        Some((_, reqs)) => reqs.push(req),
        None => queue.push_back((args, vec![req])),
    }
}

fn read_lane_worker(lane: usize) {
    let state = &READ_LANES[lane];
    loop {
        let (args, reqs) = {
            let mut queue = state.queue.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(job) = queue.pop_front() {
                    break job;
                }
                queue = state
                    .wake
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        let result = (state.handle)(state.op, &args);
        for req in reqs {
            eval_in_ui(&reply_js(state.reply, req, &result));
        }
    }
}

fn request_utility_states() {
    if UTILITY_STATES.ask() {
        thread::spawn(|| UTILITY_STATES.run(send_utility_states));
    }
}

fn send_utility_states() {
    let states: Vec<_> = Toggle::ALL
        .into_iter()
        .map(|toggle| {
            let state = utilities::is_on(toggle).map_err(|err| {
                eprintln!("[bitties] could not read {}: {err}", toggle.id());
            });
            (toggle.id(), state.ok())
        })
        .collect();
    let until = utilities::keep_awake_until().and_then(|until| {
        let ms = until
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis();
        u64::try_from(ms).ok()
    });
    eval_in_ui(&utility_states_js(&states, until));
    for command in launcher_state_commands(&states) {
        dictation::send(&command);
    }
}

// The launcher's rows show "On"/"Off" for switches; unreadable ones show nothing.
fn launcher_state_commands(states: &[(&str, Option<bool>)]) -> Vec<String> {
    states
        .iter()
        .filter_map(|(id, state)| {
            state.map(|on| format!("launcher-state {id} {}", if on { "on" } else { "off" }))
        })
        .collect()
}

fn send_utility_error(id: &str, err: &str) {
    eprintln!("[bitties] {id} failed: {err}");
    eval_in_ui(&format!(
        "window.bitties?.onUtilityError({}, {});",
        electrobun::json_string_literal(id),
        electrobun::json_string_literal(err)
    ));
}

// Switch states, plus when a timed Keep awake ends (ms since the epoch) as `keep-awake-until`.
fn utility_states_js(states: &[(&str, Option<bool>)], keep_awake_until: Option<u64>) -> String {
    let mut fields: Vec<String> = states
        .iter()
        .map(|(id, state)| {
            let value = state.map_or("null", |on| if on { "true" } else { "false" });
            format!("{}:{value}", electrobun::json_string_literal(id))
        })
        .collect();
    let until = keep_awake_until.map_or_else(|| "null".to_string(), |ms| ms.to_string());
    fields.push(format!("\"keep-awake-until\":{until}"));
    format!("window.bitties?.onUtilities({{{}}});", fields.join(","))
}

fn screenshot_mode(mode: Option<&str>) -> screenshot::Mode {
    if mode == Some("window") {
        screenshot::Mode::Window
    } else {
        screenshot::Mode::Area
    }
}

fn start_screenshot(mode: screenshot::Mode) {
    // One press can arrive from several listeners (helper, global shortcut, page); run it once.
    if SCREENSHOT_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    notify_ui("started", "");
    thread::spawn(move || {
        let result = screenshot::capture_to_clipboard(
            mode,
            || {
                // The helper watches the drag or click from here on, so it can scoop the shot into the cursor.
                dictation::send("capture-start");
                dictation::send("sound open");
                dictation::send("nudge-cursor");
            },
            wait_for_pick,
        );
        SCREENSHOT_RUNNING.store(false, Ordering::Release);
        match result {
            Ok(screenshot::Outcome::Saved(path)) => {
                let path = path.display().to_string();
                if mode == screenshot::Mode::Agent {
                    // The helper puts image and path on the clipboard, then shows the pill.
                    dictation::send(&format!("copy-shot-path {path}"));
                    notify_ui("agent-copied", &path);
                } else {
                    dictation::send(&format!("ocr {path}"));
                    notify_ui("reading", "");
                }
            }
            Ok(screenshot::Outcome::Copied) => {
                // The helper owns the overlays by the cursor; it shows the "copied" pill.
                dictation::send("show-copied");
                notify_ui("copied", "");
            }
            Ok(screenshot::Outcome::Cancelled) => {
                dictation::send("sound soft");
                notify_ui("cancelled", "");
            }
            Err(err) => {
                eprintln!("[bitties] screenshot failed: {err}");
                notify_ui("error", &err);
            }
        }
    });
}

// Opens the helper's drawn picker and waits for its answer; macOS's own picker if the helper can't.
fn wait_for_pick(command: &str) -> screenshot::Pick {
    let (reply, answer) = mpsc::channel();
    *PICK_REPLY.lock().unwrap_or_else(PoisonError::into_inner) = Some(reply);
    if !dictation::try_send(command) {
        PICK_REPLY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        return screenshot::Pick::Unavailable;
    }
    answer
        .recv_timeout(PICK_TIMEOUT)
        .unwrap_or(screenshot::Pick::Cancelled)
}

fn start_style_kit() {
    if STYLE_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    notify_ui("style-reading", "");
    thread::spawn(|| {
        let result = webstyle::read_front_page().and_then(|kit| {
            copy_text(&kit.css)?;
            Ok(kit)
        });
        STYLE_RUNNING.store(false, Ordering::Release);
        match result {
            Ok(kit) => {
                dictation::send("show-copied");
                let json = serde_json::to_value(&kit).unwrap_or_default();
                let js = format!("window.bitties?.onStyleKit({json});");
                eval_in_ui(&js);
                *LAST_STYLE_JS.lock().unwrap_or_else(PoisonError::into_inner) = Some(js);
                notify_ui("style-copied", &kit.host);
            }
            Err(err) => {
                dictation::send("sound soft");
                notify_ui("error", &err);
            }
        }
    });
}

fn start_markdown() {
    if MARKDOWN_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    notify_ui("markdown-reading", "");
    thread::spawn(|| {
        let result = pagemd::read_front_page().and_then(|page| {
            copy_text(&page.markdown)?;
            Ok(page)
        });
        MARKDOWN_RUNNING.store(false, Ordering::Release);
        match result {
            Ok(page) => {
                dictation::send("show-copied");
                notify_ui("markdown-copied", &page.host);
            }
            Err(err) => {
                dictation::send("sound soft");
                notify_ui("error", &err);
            }
        }
    });
}

// Plain text to the clipboard; pbcopy reads stdin in the locale's encoding, so UTF-8 is set.
#[cfg(target_os = "macos")]
fn copy_text(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let mut child = Command::new("/usr/bin/pbcopy")
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not copy: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|err| format!("Could not copy: {err}"))?;
    }
    let status = child
        .wait()
        .map_err(|err| format!("Could not copy: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not copy to the clipboard.".to_string())
    }
}

#[cfg(windows)]
fn copy_text(text: &str) -> Result<(), String> {
    win::clipboard::set_text(text)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn copy_text(_text: &str) -> Result<(), String> {
    Err("Copying is only supported on macOS and Windows for now.".to_string())
}

// Swatches in the Capture tab copy their hex; only `#RRGGBB` is accepted from the page.
fn copy_swatch(hex: &str) {
    let valid =
        hex.len() == 7 && hex.starts_with('#') && hex[1..].chars().all(|c| c.is_ascii_hexdigit());
    if !valid {
        return;
    }
    let hex = hex.to_string();
    thread::spawn(move || match copy_text(&hex) {
        Ok(()) => notify_ui("colour-copied", &hex),
        Err(err) => notify_ui("error", &err),
    });
}

fn replay_capture_state() {
    for slot in [&LAST_STYLE_JS, &LAST_TIDY_JS, &LAST_LANGUAGES_JS] {
        let js = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(js) = js {
            eval_in_ui(&js);
        }
    }
}

fn notify_ui(status: &str, message: &str) {
    eval_in_ui(&screenshot_status_js(status, message));
}

fn eval_in_ui(js: &str) {
    let (Some(state), Some(&webview_id)) = (APP_STATE.get(), MAIN_WEBVIEW_ID.get()) else {
        return;
    };
    if let Err(err) = state
        .core
        .evaluate_javascript_with_no_completion(webview_id, js)
    {
        eprintln!("[bitties] failed to update UI: {err}");
    }
}

fn screenshot_status_js(status: &str, message: &str) -> String {
    format!(
        "window.bitties?.onScreenshot({}, {});",
        electrobun::json_string_literal(status),
        electrobun::json_string_literal(message)
    )
}

// Fresh 32-byte key per webview, encoded like Electrobun's TS SDK (`Uint8Array.toString()`).
fn webview_secret_key() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)?;
    Ok(bytes
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(","))
}

#[cfg(any(target_os = "macos", windows))]
extern "C" fn hide_instead_of_closing(window_id: u32) {
    let Some(state) = APP_STATE.get() else {
        return;
    };
    // Without the tray's Quit there would be no way out on Windows, so really close.
    #[cfg(windows)]
    if TRAY_ID.get().is_none() {
        let _ = state.core.close_window(window_id);
        return;
    }
    if let Err(err) = state.core.hide_window(window_id) {
        eprintln!("[bitties] failed to hide the window: {err}");
    }
}

#[cfg(target_os = "macos")]
extern "C" fn dock_icon_clicked() {
    thread::spawn(show_main_window);
}

// Runs inside the tray window's message handler, so the work goes to its own thread.
#[cfg(windows)]
extern "C" fn tray_clicked(_tray_id: u32, action: *const c_char) {
    if action.is_null() {
        return;
    }
    // SAFETY: Electrobun passes a NUL-terminated action string that lives for this call.
    #[allow(unsafe_code)]
    let action = unsafe { std::ffi::CStr::from_ptr(action) }
        .to_string_lossy()
        .into_owned();
    thread::spawn(move || match action.as_str() {
        win::tray::OPEN => show_main_window(),
        win::tray::QUIT => shut_down(),
        _ => {}
    });
}

#[cfg(any(target_os = "macos", windows))]
fn show_main_window() {
    if let (Some(state), Some(&window_id)) = (APP_STATE.get(), MAIN_WINDOW_ID.get()) {
        let _ = state.core.restore_window(window_id);
        let _ = state.core.show_window(window_id, true);
        let _ = state.core.activate_window(window_id);
    }
}

extern "C" fn main_window_closed(_window_id: u32) {
    shut_down();
}

extern "C" fn quit_requested() {
    shut_down();
}

fn shut_down() {
    if let Some(state) = APP_STATE.get() {
        #[cfg(windows)]
        if let Some(&tray_id) = TRAY_ID.get() {
            let _ = state.core.remove_tray(tray_id);
        }
        let _ = state.core.unregister_all_global_shortcuts();
        utilities::end_share_safe();
        utilities::stop_keep_awake();
        dictation::stop();
        let _ = state.core.stop_event_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::Coalesce;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn repeated_read_polls_wait_as_one_request() {
        use super::push_read_request;
        use serde_json::json;
        let mut queue = std::collections::VecDeque::new();
        push_read_request(&mut queue, json!(null), 1);
        push_read_request(&mut queue, json!(null), 2);
        push_read_request(&mut queue, json!({"cached": true}), 3);
        assert_eq!(
            queue.len(),
            2,
            "same args share one entry, different args get their own"
        );
        assert_eq!(queue[0].1, vec![1, 2]);
        assert_eq!(queue[1].1, vec![3]);
    }

    #[test]
    fn requests_made_during_a_read_queue_behind_it_instead_of_starting_more() {
        let c = Coalesce {
            busy: AtomicBool::new(false),
            again: AtomicBool::new(false),
        };
        assert!(c.ask(), "the first request starts a worker");
        assert!(!c.ask(), "a request during the read starts nothing");
        assert!(!c.ask(), "nor does a third");
        let rounds = std::cell::Cell::new(0);
        c.run(|| rounds.set(rounds.get() + 1));
        assert_eq!(rounds.get(), 1, "the queued requests share one more round");
        assert!(c.ask(), "a later request starts a worker again");
    }

    #[test]
    fn app_menu_has_the_edit_roles_text_fields_need() {
        let menu: serde_json::Value = serde_json::from_str(APP_MENU).unwrap();
        let edit = menu
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == "Edit")
            .unwrap();
        let roles: Vec<&str> = edit["submenu"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["role"].as_str())
            .collect();
        for role in ["cut", "copy", "paste", "selectAll", "undo"] {
            assert!(roles.contains(&role), "missing {role}");
        }
    }

    // Closing the window only hides it, so ⌘Q is the way to quit; the native builder adds no
    // shortcut for the quit role by itself.
    #[test]
    fn app_menu_quits_with_command_q() {
        let menu: serde_json::Value = serde_json::from_str(APP_MENU).unwrap();
        let quit = menu[0]["submenu"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["role"] == "quit")
            .unwrap();
        assert_eq!(quit["accelerator"], "CommandOrControl+Q");
    }

    // The native builder disables items without `"enabled": true`, which silently kills ⌘C/⌘V/⌘A.
    #[test]
    fn app_menu_items_are_enabled_labelled_and_use_native_dividers() {
        fn check(items: &[serde_json::Value]) {
            for item in items {
                if item.get("type").is_some() {
                    assert_eq!(item["type"], "divider", "{item}");
                    continue;
                }
                assert_eq!(item["enabled"], true, "{item}");
                assert!(
                    item["label"].as_str().is_some_and(|l| !l.is_empty()),
                    "{item}"
                );
                if let Some(sub) = item["submenu"].as_array() {
                    check(sub);
                }
            }
        }
        let menu: serde_json::Value = serde_json::from_str(APP_MENU).unwrap();
        check(menu.as_array().unwrap());
    }

    #[test]
    fn only_the_browser_page_tools_are_platform_specific() {
        for tool in Tool::ALL {
            assert_eq!(
                tool.available(),
                cfg!(not(windows))
                    || !matches!(tool, Tool::Style | Tool::Markdown | Tool::Launcher),
                "{tool:?}"
            );
        }
    }

    #[test]
    fn every_tool_has_a_distinct_hotkey_and_id() {
        for tool in Tool::ALL {
            assert_eq!(Tool::from_accelerator(tool.accelerator()), Some(tool));
            assert_eq!(Tool::from_id(tool.id()), Some(tool));
            assert_eq!(
                Tool::from_helper_event(&format!("{}-shortcut", tool.id())),
                Some(tool)
            );
        }
        assert_eq!(Tool::from_helper_event("screenshot-shortcut"), None);
        assert_eq!(Tool::from_helper_event("text-copied"), None);
        assert_eq!(Tool::from_accelerator(super::SCREENSHOT_SHORTCUT), None);
        assert_eq!(Tool::from_accelerator("Alt+Space"), Some(Tool::Launcher));
        assert_eq!(
            Tool::from_helper_event("launcher-shortcut"),
            Some(Tool::Launcher)
        );
    }

    #[test]
    fn every_launcher_row_maps_to_an_action() {
        use super::{Launch, Toggle, launch_action};
        let rows = [
            ("area", Launch::Screenshot(screenshot::Mode::Area)),
            ("window", Launch::Screenshot(screenshot::Mode::Window)),
            ("text", Launch::Tool(Tool::Text)),
            ("agent", Launch::Tool(Tool::Agent)),
            ("record", Launch::Tool(Tool::Record)),
            ("colour", Launch::Tool(Tool::Colour)),
            ("style", Launch::Tool(Tool::Style)),
            ("markdown", Launch::Tool(Tool::Markdown)),
            ("plain", Launch::Tool(Tool::Plain)),
            ("history", Launch::Tool(Tool::History)),
            ("pin", Launch::Tool(Tool::Pin)),
            ("keep-awake", Launch::Flip(Toggle::KeepAwake)),
            ("dark-mode", Launch::Flip(Toggle::DarkMode)),
            ("share-safe", Launch::Flip(Toggle::ShareSafe)),
            ("open", Launch::Open),
        ];
        for (id, action) in rows {
            assert_eq!(launch_action(id), Some(action), "{id}");
        }
        assert_eq!(launch_action("launcher"), None, "it doesn't open itself");
        assert_eq!(launch_action("rm -rf"), None);
        assert_eq!(launch_action(""), None);
    }

    #[test]
    fn launcher_hears_readable_switch_states() {
        assert_eq!(
            super::launcher_state_commands(&[
                ("keep-awake", Some(true)),
                ("dark-mode", Some(false)),
                ("share-safe", None),
            ]),
            [
                "launcher-state keep-awake on",
                "launcher-state dark-mode off"
            ]
        );
    }

    #[test]
    fn capture_events_go_to_the_capture_tab() {
        assert_eq!(super::capture_status("text-copied"), Some("text-copied"));
        assert_eq!(super::capture_status("capture-error"), Some("error"));
        assert_eq!(
            super::capture_status("record-selecting"),
            Some("record-selecting")
        );
        assert_eq!(super::capture_status("record-cancelled"), Some("cancelled"));
        assert_eq!(super::capture_status("pin-empty"), Some("pin-empty"));
        assert_eq!(super::capture_status("shot-note"), Some("shot-note"));
        assert_eq!(super::capture_status("done"), None, "dictation stays put");
    }

    #[test]
    fn one_press_seen_twice_runs_once() {
        let start = 1_000_000;
        assert!(first_press(Tool::Colour, start));
        assert!(!first_press(Tool::Colour, start + 50));
        assert!(
            first_press(Tool::Plain, start + 50),
            "tools are independent"
        );
        assert!(first_press(
            Tool::Colour,
            start + super::TOOL_DEBOUNCE_MS + 1
        ));
    }

    use super::{
        APP_MENU, HostMessage, Tool, app_bundle, dictation, dictation_js, first_press,
        held_keys_js, is_app_url, languages_js, model_js, parse_host_message, perms_js,
        relaunch_args, reply_js, screenshot, screenshot_mode, screenshot_status_js, settings_url,
        utility_states_js, webview_secret_key,
    };
    use std::path::Path;

    fn host(detail: &str) -> HostMessage {
        let raw = serde_json::json!({
            "id": "webviewEvent",
            "type": "message",
            "payload": { "id": 1, "eventName": "host-message", "detail": detail },
        });
        parse_host_message(&raw.to_string()).expect("host message")
    }

    #[test]
    fn reads_setup_actions_from_host_messages() {
        let step = host(r#"{"action":"setup-step","step":2}"#);
        assert_eq!(step.action, "setup-step");
        assert_eq!(step.step, Some(2));
        let open = host(r#"{"action":"perm-open","id":"screen"}"#);
        assert_eq!(open.action, "perm-open");
        assert_eq!(open.id.as_deref(), Some("screen"));
        assert_eq!(host(r#"{"action":"relaunch"}"#).action, "relaunch");
    }

    #[test]
    #[cfg(windows)]
    fn windows_settings_panes_come_from_a_fixed_list() {
        assert_eq!(settings_url("mic"), Some("ms-settings:privacy-microphone"));
        assert_eq!(settings_url("hello"), Some("ms-settings:signinoptions"));
        assert_eq!(settings_url("screen"), None);
        assert_eq!(settings_url("https://example.com"), None);
        assert_eq!(settings_url(""), None);
    }

    #[test]
    #[cfg(not(windows))]
    fn settings_panes_come_from_a_fixed_list() {
        for kind in super::PERM_KINDS {
            let url = settings_url(kind).expect(kind);
            assert!(
                url.starts_with("x-apple.systempreferences:com.apple.preference.security?Privacy_"),
                "{url}"
            );
        }
        assert_eq!(
            settings_url("screen"),
            Some("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        );
        assert!(settings_url("globe").is_some());
        assert_eq!(settings_url("https://example.com"), None);
        assert_eq!(settings_url("Privacy_Camera"), None);
        assert_eq!(settings_url("hello"), None);
        assert_eq!(settings_url(""), None);
    }

    #[test]
    fn perms_only_pass_json_objects() {
        assert_eq!(
            perms_js(r#"{"mic":"allowed","input":true}"#).as_deref(),
            Some(r#"window.bitties?.onPerms({"input":true,"mic":"allowed"});"#)
        );
        assert_eq!(perms_js("alert(1)"), None);
        assert_eq!(perms_js("[1]"), None);
        assert_eq!(
            model_js("10 670").as_deref(),
            Some("window.bitties?.onModel(10, 670);")
        );
        assert_eq!(model_js("10"), None);
        assert_eq!(model_js("a b"), None);
    }

    #[test]
    fn languages_only_pass_a_list() {
        assert_eq!(
            languages_js(r#"{"languages":[{"id":"en_AU","name":"English (Australia)"}],"current":"en_AU","system":"en_AU"}"#).as_deref(),
            Some(r#"window.bitties?.onLanguages({"current":"en_AU","languages":[{"id":"en_AU","name":"English (Australia)"}],"system":"en_AU"});"#)
        );
        assert_eq!(languages_js(r#"{"current":"en_AU"}"#), None);
        assert_eq!(languages_js("</script>"), None);
    }

    #[test]
    fn finds_the_app_around_the_binary() {
        assert_eq!(
            app_bundle(Path::new("/Applications/Bitties.app/Contents/MacOS")),
            Some(Path::new("/Applications/Bitties.app").to_path_buf())
        );
        assert_eq!(
            app_bundle(Path::new("/Users/me/bitties/target/debug")),
            None
        );
    }

    #[test]
    fn relaunch_passes_the_app_as_an_argument() {
        let args = relaunch_args(42, Path::new("/Applications/My \"Bitties\".app"));
        assert_eq!(args[0], "-c");
        assert!(
            !args[1].contains("Bitties"),
            "the path never goes in the script"
        );
        assert_eq!(args[3], "42");
        assert_eq!(args[4], "/Applications/My \"Bitties\".app");
    }

    #[test]
    fn secret_key_is_32_random_bytes() {
        let key = webview_secret_key().expect("os randomness");
        let bytes: Vec<u8> = key.split(',').map(|b| b.parse().expect("byte")).collect();
        assert_eq!(bytes.len(), 32);
        assert_ne!(key, webview_secret_key().expect("os randomness"));
    }

    #[test]
    fn reads_action_from_host_message() {
        // Shape produced by Electrobun's preload for `__electrobunSendToHost({ action })`.
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"host-message","detail":"{\"action\":\"screenshot\"}"}}"#;
        assert_eq!(
            parse_host_message(raw),
            Some(HostMessage {
                action: "screenshot".to_string(),
                id: None,
                on: None,
                mode: None,
                op: None,
                req: None,
                step: None,
                level: None,
                args: serde_json::Value::Null,
            })
        );
    }

    #[test]
    fn screenshot_mode_defaults_to_area() {
        assert_eq!(screenshot_mode(Some("window")), screenshot::Mode::Window);
        assert_eq!(screenshot_mode(Some("area")), screenshot::Mode::Area);
        assert_eq!(screenshot_mode(None), screenshot::Mode::Area);
    }

    #[test]
    fn reads_toggle_fields_from_host_message() {
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"host-message","detail":"{\"action\":\"utility-set\",\"id\":\"dark-mode\",\"on\":false}"}}"#;
        assert_eq!(
            parse_host_message(raw),
            Some(HostMessage {
                action: "utility-set".to_string(),
                id: Some("dark-mode".to_string()),
                on: Some(false),
                mode: None,
                op: None,
                req: None,
                step: None,
                level: None,
                args: serde_json::Value::Null,
            })
        );
    }

    #[test]
    fn reads_mixer_level_from_host_message() {
        let message = host(r#"{"action":"mixer-set","id":"com.apple.Music","level":0.25}"#);
        assert_eq!(message.id.as_deref(), Some("com.apple.Music"));
        assert_eq!(message.level, Some(0.25));
    }

    #[test]
    fn reads_pref_switch_from_host_message() {
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"host-message","detail":"{\"action\":\"pref-set\",\"id\":\"clean-links\",\"on\":true}"}}"#;
        let message = parse_host_message(raw).expect("pref request");
        assert_eq!(message.action, "pref-set");
        assert_eq!(message.id.as_deref(), Some("clean-links"));
        assert_eq!(message.on, Some(true));
    }

    #[test]
    fn reads_clean_request_from_host_message() {
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"host-message","detail":"{\"action\":\"clean\",\"op\":\"close\",\"req\":7,\"args\":{\"id\":\"p3-0\",\"force\":false}}"}}"#;
        let message = parse_host_message(raw).expect("clean request");
        assert_eq!(message.action, "clean");
        assert_eq!(message.op.as_deref(), Some("close"));
        assert_eq!(message.req, Some(7));
        assert_eq!(
            message.args,
            serde_json::json!({ "id": "p3-0", "force": false })
        );
    }

    #[test]
    fn clean_replies_become_js_calls() {
        assert_eq!(
            reply_js(
                "onClean",
                3,
                &Ok(serde_json::json!({ "title": "say \"hi\"" }))
            ),
            r#"window.bitties?.onClean(3, true, {"title":"say \"hi\""});"#
        );
        assert_eq!(
            reply_js("onClean", 4, &Err("List changed.".to_string())),
            r#"window.bitties?.onClean(4, false, "List changed.");"#
        );
    }

    #[test]
    fn keys_replies_become_js_calls() {
        assert_eq!(
            reply_js("onKeys", 9, &Ok(serde_json::json!(["GitHub", "OpenAI"]))),
            r#"window.bitties?.onKeys(9, true, ["GitHub","OpenAI"]);"#
        );
        assert_eq!(
            reply_js("onKeys", 10, &Err("Give the key a name.".to_string())),
            r#"window.bitties?.onKeys(10, false, "Give the key a name.");"#
        );
    }

    #[test]
    fn reads_keys_request_from_host_message() {
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"host-message","detail":"{\"action\":\"keys\",\"op\":\"update\",\"req\":2,\"args\":{\"name\":\"a\",\"newName\":\"b\"}}"}}"#;
        let message = parse_host_message(raw).expect("keys request");
        assert_eq!(message.action, "keys");
        assert_eq!(message.op.as_deref(), Some("update"));
        assert_eq!(message.req, Some(2));
        assert_eq!(
            message.args,
            serde_json::json!({ "name": "a", "newName": "b" })
        );
    }

    #[test]
    fn utility_states_become_a_js_object() {
        assert_eq!(
            utility_states_js(&[("keep-awake", Some(true)), ("dark-mode", None)], None),
            r#"window.bitties?.onUtilities({"keep-awake":true,"dark-mode":null,"keep-awake-until":null});"#
        );
        assert_eq!(
            utility_states_js(&[("keep-awake", Some(true))], Some(1_800_000)),
            r#"window.bitties?.onUtilities({"keep-awake":true,"keep-awake-until":1800000});"#
        );
    }

    #[test]
    fn ignores_other_webview_events() {
        let raw = r#"{"id":"webviewEvent","type":"message","payload":{"id":1,"eventName":"dom-ready","detail":"views://mainview/index.html"}}"#;
        assert_eq!(parse_host_message(raw), None);
        assert_eq!(parse_host_message("not json"), None);
    }

    #[test]
    fn convert_js_passes_json_details() {
        assert_eq!(
            super::convert_js("error", &"say \"no\"".into()),
            r#"window.bitties?.onConvert("error", "say \"no\"");"#
        );
        assert_eq!(
            super::convert_js("progress", &0.5.into()),
            "window.bitties?.onConvert(\"progress\", 0.5);"
        );
    }

    #[test]
    fn status_js_escapes_messages() {
        assert_eq!(
            screenshot_status_js("error", "bad \"path\"\n"),
            r#"window.bitties?.onScreenshot("error", "bad \"path\"\n");"#
        );
    }

    #[test]
    fn only_bundled_pages_may_load() {
        assert!(is_app_url("views://mainview/index.html"));
        assert!(!is_app_url("views://other/index.html"));
        assert!(!is_app_url("views://mainview/index.html?setup=1"));
        assert!(!is_app_url("views://mainview/../other/index.html"));
        assert!(!is_app_url("https://example.com"));
        assert!(!is_app_url("file:///etc/passwd"));
        assert!(!is_app_url(""));
    }

    #[test]
    fn held_keys_js_passes_the_key_list() {
        assert_eq!(
            held_keys_js("shift cmd 4"),
            r#"window.bitties?.onKeysHeld("shift cmd 4");"#
        );
    }

    #[test]
    fn dictation_js_escapes_text() {
        let event = dictation::Event {
            kind: "done".to_string(),
            text: "say \"hi\"\n</script>".to_string(),
            pasted: true,
        };
        assert_eq!(
            dictation_js(&event),
            r#"window.bitties?.onDictation("done", "say \"hi\"\n</script>", true);"#
        );
    }
}
