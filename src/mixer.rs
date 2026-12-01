//! Volume mixer: the helpers list what's playing sound and set each app's level; this checks
//! both directions and merges an app's sessions (browsers play from several processes) into one row.

use serde::{Deserialize, Serialize};

const MAX_APPS: usize = 64;
const MAX_ID: usize = 200;

#[derive(Deserialize)]
struct Session {
    app: String,
    name: String,
    level: f64,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Row {
    pub app: String,
    pub name: String,
    pub level: f64,
}

/// 0 to 1; anything unreadable counts as full volume, which never silences an app by mistake.
pub fn clamp(level: f64) -> f64 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// App ids are bundle ids, `pid:<n>` or exe names (which may hold spaces); never control characters.
pub fn valid_app_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && !id.chars().any(char::is_control)
}

/// The helper's `mixer` event: `[{ app, name, level }]`, one row per app, sorted by name.
pub fn parse_list(text: &str) -> Option<Vec<Row>> {
    let sessions: Vec<Session> = serde_json::from_str(text).ok()?;
    let mut apps: Vec<Row> = Vec::new();
    for session in sessions {
        if !valid_app_id(&session.app) {
            continue;
        }
        let level = clamp(session.level);
        if let Some(app) = apps.iter_mut().find(|app| app.app == session.app) {
            app.level = app.level.max(level);
            continue;
        }
        let name = session.name.trim();
        apps.push(Row {
            name: if name.is_empty() {
                session.app.clone()
            } else {
                name.chars().take(80).collect()
            },
            app: session.app,
            level,
        });
    }
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps.truncate(MAX_APPS);
    Some(apps)
}

/// `mixer-set <level> <app>`; the id goes last because exe names can hold spaces.
pub fn set_command(app: &str, level: f64) -> Option<String> {
    valid_app_id(app).then(|| format!("mixer-set {:.2} {app}", clamp(level)))
}

/// Reads [`set_command`]'s arguments back (the Windows helper's side).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_set(args: &str) -> Option<(f64, &str)> {
    let (level, app) = args.split_once(' ')?;
    let level: f64 = level.parse().ok()?;
    valid_app_id(app).then_some((clamp(level), app))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_stay_between_silent_and_full() {
        assert!((clamp(0.4) - 0.4).abs() < f64::EPSILON);
        assert!((clamp(-1.0) - 0.0).abs() < f64::EPSILON);
        assert!((clamp(3.0) - 1.0).abs() < f64::EPSILON);
        assert!(
            (clamp(f64::NAN) - 1.0).abs() < f64::EPSILON,
            "never silent by mistake"
        );
    }

    #[test]
    fn merges_an_apps_sessions_into_one_row() {
        let list = parse_list(
            r#"[
                {"app":"chrome.exe","name":"Chrome","level":0.5},
                {"app":"com.spotify.client","name":"Spotify","level":2},
                {"app":"chrome.exe","name":"Chrome","level":0.8},
                {"app":"","name":"Nobody","level":1},
                {"app":"pid:42","name":"  ","level":0.1}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            list,
            [
                Row {
                    app: "chrome.exe".to_string(),
                    name: "Chrome".to_string(),
                    level: 0.8
                },
                Row {
                    app: "pid:42".to_string(),
                    name: "pid:42".to_string(),
                    level: 0.1
                },
                Row {
                    app: "com.spotify.client".to_string(),
                    name: "Spotify".to_string(),
                    level: 1.0
                },
            ]
        );
        assert_eq!(parse_list("nope"), None);
        assert_eq!(parse_list("[]"), Some(Vec::new()));
    }

    #[test]
    fn set_commands_round_trip() {
        let line = set_command("Some App.exe", 0.333).unwrap();
        assert_eq!(line, "mixer-set 0.33 Some App.exe");
        assert_eq!(
            parse_set(line.strip_prefix("mixer-set ").unwrap()),
            Some((0.33, "Some App.exe"))
        );
        assert_eq!(
            set_command("com.apple.Safari", 7.0).as_deref(),
            Some("mixer-set 1.00 com.apple.Safari")
        );
        assert_eq!(set_command("bad\nid", 0.5), None);
        assert_eq!(set_command("", 0.5), None);
        assert_eq!(parse_set("loud chrome.exe"), None);
    }
}
