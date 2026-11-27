use electrobun::{Core, Rect, WebviewCallbacks, WebviewOptions, WindowCallbacks, WindowOptions};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

struct AppState {
    core: &'static Core,
    bundle_paths: electrobun::BundlePaths,
}

static APP_STATE: OnceLock<AppState> = OnceLock::new();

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

    APP_STATE
        .set(AppState { core, bundle_paths })
        .map_err(|_| "failed to initialize app state".to_string())?;

    // UI is created off the main thread, which is owned by the native event loop below.
    thread::spawn(create_ui);
    println!("Hello Electrobun app started!");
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
        WindowOptions::new("Hello Electrobun!", Rect::new(200.0, 200.0, 800.0, 800.0));
    window_options.callbacks = WindowCallbacks {
        close: Some(main_window_closed),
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
        Rect::new(0.0, 0.0, 800.0, 800.0),
    );
    webview_options.secret_key = &secret_key;
    webview_options.callbacks = WebviewCallbacks {
        decide_navigation: Some(electrobun::allow_all_navigation),
        event: Some(electrobun::noop_webview_event),
        event_bridge: Some(electrobun::noop_webview_post_message),
        ..WebviewCallbacks::default()
    };

    if let Err(err) = state.core.create_webview(webview_options) {
        eprintln!("[bitties] failed to create webview: {err}");
        let _ = state.core.close_window(window_id);
    }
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

extern "C" fn main_window_closed(_window_id: u32) {
    if let Some(state) = APP_STATE.get() {
        let _ = state.core.stop_event_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::webview_secret_key;

    #[test]
    fn secret_key_is_32_random_bytes() {
        let key = webview_secret_key().expect("os randomness");
        let bytes: Vec<u8> = key.split(',').map(|b| b.parse().expect("byte")).collect();
        assert_eq!(bytes.len(), 32);
        assert_ne!(key, webview_secret_key().expect("os randomness"));
    }
}
