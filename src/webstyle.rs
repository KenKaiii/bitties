//! ⌥⇧⌘F: the fonts and colours of the page in the front browser tab, as CSS variables.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::fmt::Write;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Engine {
    Safari,
    Chromium,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Browser {
    pub bundle_id: &'static str,
    pub name: &'static str,
    pub engine: Engine,
}

const BROWSERS: &[Browser] = &[
    Browser {
        bundle_id: "com.apple.Safari",
        name: "Safari",
        engine: Engine::Safari,
    },
    Browser {
        bundle_id: "com.apple.SafariTechnologyPreview",
        name: "Safari Technology Preview",
        engine: Engine::Safari,
    },
    Browser {
        bundle_id: "com.google.Chrome",
        name: "Chrome",
        engine: Engine::Chromium,
    },
    Browser {
        bundle_id: "com.brave.Browser",
        name: "Brave",
        engine: Engine::Chromium,
    },
    Browser {
        bundle_id: "com.microsoft.edgemac",
        name: "Edge",
        engine: Engine::Chromium,
    },
    Browser {
        bundle_id: "company.thebrowser.Browser",
        name: "Arc",
        engine: Engine::Chromium,
    },
];

pub const NOT_A_BROWSER: &str = "Open a page in Safari, Chrome, Arc, Brave or Edge first.";

pub fn browser_for(bundle_id: &str) -> Option<Browser> {
    BROWSERS
        .iter()
        .copied()
        .find(|browser| browser.bundle_id == bundle_id)
}

// Ranks fonts by amount of text and colours by area, like WhatFont and CSS Peeper; at most 4,000 elements.
const PAGE_SCRIPT: &str = r##"(() => {
  const hex = (c) => {
    const m = /^rgba?\(([^)]+)\)$/.exec(c || "");
    if (!m) return null;
    const p = m[1].split(/[\s,\/]+/).filter(Boolean).map(parseFloat);
    if (p.length < 3 || (p.length > 3 && p[3] < 0.5)) return null;
    return "#" + p.slice(0, 3).map((v) => Math.max(0, Math.min(255, Math.round(v))).toString(16).padStart(2, "0")).join("");
  };
  const loaded = new Set();
  try { document.fonts.forEach((f) => { if (f.status === "loaded") loaded.add(f.family.replace(/["']/g, "").trim()); }); } catch (e) {}
  const fonts = new Map(), backgrounds = new Map(), texts = new Map();
  const bump = (m, k, n) => m.set(k, (m.get(k) || 0) + n);
  const all = document.querySelectorAll("*");
  const count = Math.min(all.length, 4000);
  for (let i = 0; i < count; i++) {
    const el = all[i];
    const cs = getComputedStyle(el);
    if (cs.display === "none" || cs.visibility === "hidden") continue;
    const r = el.getBoundingClientRect();
    const bg = hex(cs.backgroundColor);
    if (bg && r.width > 0 && r.height > 0) bump(backgrounds, bg, r.width * r.height);
    let chars = 0;
    for (const c of el.childNodes) if (c.nodeType === 3) chars += c.textContent.trim().length;
    if (!chars) continue;
    const stack = cs.fontFamily.split(",").map((s) => s.replace(/["']/g, "").trim()).filter(Boolean);
    const family = stack.find((s) => loaded.has(s)) || stack[0] || "";
    const f = fonts.get(family) || { family, chars: 0, weights: new Map(), sizes: new Map() };
    f.chars += chars;
    bump(f.weights, cs.fontWeight, chars);
    bump(f.sizes, cs.fontSize, chars);
    fonts.set(family, f);
    const fg = hex(cs.color);
    if (fg) bump(texts, fg, chars);
  }
  const top = (m, k) => [...m.entries()].sort((a, b) => b[1] - a[1]).slice(0, k);
  return JSON.stringify({
    host: location.host,
    fonts: [...fonts.values()].sort((a, b) => b.chars - a.chars).slice(0, 4).map((f) => ({ family: f.family, weights: top(f.weights, 3).map((e) => e[0]), sizes: top(f.sizes, 3).map((e) => e[0]) })),
    backgrounds: top(backgrounds, 5).map((e) => e[0]),
    texts: top(texts, 4).map((e) => e[0]),
    loaded: [...loaded].slice(0, 20),
  });
})()"##;

/// The `AppleScript` line run inside `on run argv`; the page script is `item 1 of argv`, so nothing is escaped.
pub fn tell_line(browser: Browser) -> String {
    let id = browser.bundle_id;
    match browser.engine {
        Engine::Safari => format!(
            r#"tell application id "{id}" to do JavaScript (item 1 of argv) in current tab of front window"#
        ),
        Engine::Chromium => format!(
            r#"tell application id "{id}" to execute active tab of front window javascript (item 1 of argv)"#
        ),
    }
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Page {
    host: String,
    fonts: Vec<FontUse>,
    backgrounds: Vec<String>,
    texts: Vec<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct FontUse {
    family: String,
    weights: Vec<String>,
    sizes: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct KitFont {
    pub family: String,
    pub weights: Vec<String>,
    pub sizes: Vec<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct KitColour {
    pub hex: String,
    pub role: &'static str,
}

/// What the Capture tab shows; `css` is what goes on the clipboard.
#[derive(Debug, PartialEq, Serialize)]
pub struct Kit {
    pub host: String,
    pub fonts: Vec<KitFont>,
    pub colors: Vec<KitColour>,
    pub css: String,
}

const MAX_COLOURS: usize = 8;

fn parse_page(stdout: &str) -> Result<Page, String> {
    page_json(stdout)
        .and_then(|value| serde_json::from_value(value).ok())
        .ok_or_else(|| "The page didn't send back its styles.".to_string())
}

// Page text ends up inside CSS comments and strings, so anything that could close them is dropped.
fn safe_text(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '\\' | ';' | '*' | '/' | '{' | '}'))
        .take(max)
        .collect::<String>()
        .trim()
        .to_string()
}

fn is_hex(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn is_weight(text: &str) -> bool {
    !text.is_empty() && text.len() <= 4 && text.chars().all(|c| c.is_ascii_digit())
}

fn is_size(text: &str) -> bool {
    text.strip_suffix("px").is_some_and(|number| {
        !number.is_empty()
            && number.len() <= 8
            && number.chars().all(|c| c.is_ascii_digit() || c == '.')
    })
}

/// A page's host, cut down to the characters a host can have.
pub(crate) fn safe_host(host: &str) -> String {
    host.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        .take(253)
        .collect()
}

fn build_kit(page: &Page) -> Kit {
    let host = safe_host(&page.host);
    let fonts: Vec<KitFont> = page
        .fonts
        .iter()
        .filter_map(|font| {
            let family = safe_text(&font.family, 100);
            (!family.is_empty()).then(|| KitFont {
                family,
                weights: font
                    .weights
                    .iter()
                    .filter(|w| is_weight(w))
                    .cloned()
                    .collect(),
                sizes: font.sizes.iter().filter(|s| is_size(s)).cloned().collect(),
            })
        })
        .collect();
    let mut colors: Vec<KitColour> = Vec::new();
    let ranked = page
        .backgrounds
        .iter()
        .map(|hex| (hex, "background"))
        .chain(page.texts.iter().map(|hex| (hex, "text")));
    for (hex, role) in ranked {
        let hex = hex.to_ascii_lowercase();
        if is_hex(&hex) && !colors.iter().any(|c| c.hex == hex) && colors.len() < MAX_COLOURS {
            colors.push(KitColour { hex, role });
        }
    }

    let mut css = format!("/* {} */\n", if host.is_empty() { "page" } else { &host });
    for (index, font) in fonts.iter().enumerate() {
        let _ = writeln!(
            css,
            "--font-{}: \"{}\"; /* {} · {} */",
            index + 1,
            font.family,
            font.weights.join(", "),
            font.sizes.join(", ")
        );
    }
    for (index, colour) in colors.iter().enumerate() {
        let _ = writeln!(
            css,
            "--color-{}: {}; /* {} */",
            index + 1,
            colour.hex,
            colour.role
        );
    }
    Kit {
        host,
        fonts,
        colors,
        css,
    }
}

fn error_code(stderr: &str) -> Option<i64> {
    let trimmed = stderr.trim().trim_end_matches('.');
    let open = trimmed.rfind('(')?;
    trimmed[open + 1..].strip_suffix(')')?.parse().ok()
}

/// The style kit's hotkey, for its error messages.
pub const STYLE_HOTKEY: &str = "⌥⇧⌘F";

/// Turns an osascript failure into the steps that fix it; `hotkey` is the one to press again.
pub fn explain_error(browser: Browser, stderr: &str, hotkey: &str) -> String {
    let code = error_code(stderr);
    let name = browser.name;
    if code == Some(-1743) {
        return format!(
            "Allow Bitties to control {name} in System Settings › Privacy & Security › Automation, then press {hotkey} again."
        );
    }
    let js_off = stderr.contains("Allow JavaScript from Apple Events")
        || match browser.engine {
            Engine::Safari => code == Some(8),
            Engine::Chromium => code == Some(12),
        };
    if js_off {
        return match browser.engine {
            Engine::Safari => format!(
                "In {name}, open Settings › Advanced and tick \"Show features for web developers\". Then choose Develop › Allow JavaScript from Apple Events and press {hotkey} again."
            ),
            Engine::Chromium => format!(
                "In {name}, choose View › Developer › Allow JavaScript from Apple Events, then press {hotkey} again."
            ),
        };
    }
    if matches!(code, Some(-1728 | -1719)) {
        return format!("Open a page in {name} first.");
    }
    let detail = stderr.trim();
    if detail.is_empty() {
        format!("Couldn't read the page in {name}.")
    } else {
        format!("Couldn't read the page in {name}: {detail}")
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn front_bundle_id() -> Option<String> {
    objc2::rc::autoreleasepool(|_| {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some(app.bundleIdentifier()?.to_string())
    })
}

/// Runs `script` in the front browser tab and returns what it printed; errors are ready to show.
#[cfg(target_os = "macos")]
pub(crate) fn run_in_front_tab(script: &str, hotkey: &str) -> Result<String, String> {
    let browser = front_bundle_id()
        .as_deref()
        .and_then(browser_for)
        .ok_or_else(|| NOT_A_BROWSER.to_string())?;
    let output = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            &tell_line(browser),
            "-e",
            "end run",
        ])
        .arg(script)
        .output()
        .map_err(|err| format!("Could not start osascript: {err}"))?;
    if !output.status.success() {
        return Err(explain_error(
            browser,
            &String::from_utf8_lossy(&output.stderr),
            hotkey,
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Osascript's output as JSON; Arc hands it back wrapped in quotes, so a string is decoded again.
pub(crate) fn page_json(stdout: &str) -> Option<serde_json::Value> {
    let mut value: serde_json::Value = serde_json::from_str(stdout.trim()).ok()?;
    if let serde_json::Value::String(inner) = &value {
        value = serde_json::from_str(inner).ok()?;
    }
    Some(value)
}

/// Reads the front browser tab and builds the kit; errors are ready to show.
#[cfg(target_os = "macos")]
pub fn read_front_page() -> Result<Kit, String> {
    let stdout = run_in_front_tab(PAGE_SCRIPT, STYLE_HOTKEY)?;
    let page = parse_page(&stdout)?;
    let kit = build_kit(&page);
    if kit.fonts.is_empty() && kit.colors.is_empty() {
        return Err("That page has no visible text or colours to copy.".to_string());
    }
    Ok(kit)
}

#[cfg(not(target_os = "macos"))]
pub fn read_front_page() -> Result<Kit, String> {
    Err("The page style kit is only supported on macOS for now.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{"host":"example.com","fonts":[{"family":"Inter","weights":["400","600"],"sizes":["16px","14px"]},{"family":"JetBrains Mono","weights":["400"],"sizes":["13px"]}],"backgrounds":["#FFFFFF","#f4f4f5"],"texts":["#18181b","#ffffff"],"loaded":["Inter"]}"##;

    #[test]
    fn formats_the_kit_as_css_variables() {
        let kit = build_kit(&parse_page(SAMPLE).unwrap());
        assert_eq!(
            kit.css,
            "/* example.com */\n\
             --font-1: \"Inter\"; /* 400, 600 · 16px, 14px */\n\
             --font-2: \"JetBrains Mono\"; /* 400 · 13px */\n\
             --color-1: #ffffff; /* background */\n\
             --color-2: #f4f4f5; /* background */\n\
             --color-3: #18181b; /* text */\n"
        );
        assert_eq!(kit.colors.len(), 3, "the repeated white is listed once");
    }

    #[test]
    fn arc_doubly_quoted_json_is_decoded() {
        let quoted = serde_json::to_string(SAMPLE).unwrap();
        assert_eq!(parse_page(&quoted).unwrap(), parse_page(SAMPLE).unwrap());
        assert!(parse_page("missing value").is_err());
    }

    #[test]
    fn page_text_cannot_break_out_of_the_css() {
        let page = parse_page(
            r##"{"host":"evil.com/*x","fonts":[{"family":"A\"; } */ body{","weights":["400;x","700"],"sizes":["12px*/","10px"]}],"backgrounds":["red","#12345g","#abcdef"],"texts":[]}"##,
        )
        .unwrap();
        let kit = build_kit(&page);
        assert_eq!(
            kit.css,
            "/* evil.comx */\n--font-1: \"A   body\"; /* 700 · 10px */\n--color-1: #abcdef; /* background */\n"
        );
    }

    #[test]
    fn each_error_gets_its_fix() {
        let safari = browser_for("com.apple.Safari").unwrap();
        let chrome = browser_for("com.google.Chrome").unwrap();
        assert!(
            explain_error(safari, "execution error: Safari got an error: You must enable the 'Allow JavaScript from Apple Events' option in Safari's Develop menu to use 'do JavaScript'. (8)", STYLE_HOTKEY)
                .contains("Develop › Allow JavaScript from Apple Events")
        );
        assert!(
            explain_error(
                safari,
                "execution error: Safari got an error: something. (8)",
                STYLE_HOTKEY
            )
            .starts_with("In Safari, open Settings › Advanced")
        );
        assert!(
            explain_error(chrome, "execution error: Google Chrome got an error: Executing JavaScript through AppleScript is turned off. (12)", "⌥⇧⌘M")
                .ends_with("Allow JavaScript from Apple Events, then press ⌥⇧⌘M again.")
        );
        assert!(
            explain_error(
                chrome,
                "execution error: Not authorized to send Apple events to Google Chrome. (-1743)",
                STYLE_HOTKEY
            )
            .contains("Privacy & Security › Automation, then press ⌥⇧⌘F again.")
        );
        assert_eq!(
            explain_error(
                chrome,
                "execution error: Can’t get window 1. (-1728)",
                STYLE_HOTKEY
            ),
            "Open a page in Chrome first."
        );
        assert_eq!(
            explain_error(chrome, "boom", STYLE_HOTKEY),
            "Couldn't read the page in Chrome: boom"
        );
    }

    #[test]
    fn browsers_are_picked_by_bundle_id() {
        assert_eq!(
            browser_for("com.apple.Safari").unwrap().engine,
            Engine::Safari
        );
        assert_eq!(
            browser_for("com.apple.SafariTechnologyPreview")
                .unwrap()
                .engine,
            Engine::Safari
        );
        for id in [
            "com.google.Chrome",
            "com.brave.Browser",
            "com.microsoft.edgemac",
            "company.thebrowser.Browser",
        ] {
            assert_eq!(browser_for(id).unwrap().engine, Engine::Chromium, "{id}");
        }
        assert_eq!(browser_for("com.apple.Terminal"), None);
        assert!(
            tell_line(browser_for("com.apple.Safari").unwrap())
                .contains("do JavaScript (item 1 of argv)")
        );
        assert!(
            tell_line(browser_for("company.thebrowser.Browser").unwrap())
                .contains("execute active tab of front window javascript (item 1 of argv)")
        );
    }
}
