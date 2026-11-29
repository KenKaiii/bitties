//! ⌥⇧⌘M: the front browser tab as Markdown (the selection if there is one), for pasting
//! into an agent or notes. A DOM walker in the page writes it, so no HTML parser is needed.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::fmt::Write;

pub const HOTKEY: &str = "⌥⇧⌘M";
const MAX_BYTES: usize = 200 * 1024;

// Headings, paragraphs, links (made absolute), bold, italic, code, lists, quotes, simple tables
// and images; scripts, styles, navigation, footers and hidden elements are left out.
const PAGE_SCRIPT: &str = r##"(() => {
  const SKIP = new Set(["SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE", "NAV", "FOOTER", "ASIDE", "SVG", "CANVAS", "IFRAME", "BUTTON", "FORM", "INPUT", "SELECT", "TEXTAREA", "DIALOG"]);
  const BLOCK = new Set(["P", "DIV", "SECTION", "ARTICLE", "MAIN", "HEADER", "H1", "H2", "H3", "H4", "H5", "H6", "UL", "OL", "LI", "PRE", "BLOCKQUOTE", "TABLE", "FIGURE", "FIGCAPTION", "DL", "DT", "DD", "HR", "DETAILS", "SUMMARY"]);
  const abs = (u) => { try { return new URL(u, location.href).href; } catch (e) { return u; } };
  const hidden = (el) => {
    if (el.hidden || el.getAttribute("aria-hidden") === "true") return true;
    if (!el.isConnected) return false;
    const cs = getComputedStyle(el);
    return cs.display === "none" || cs.visibility === "hidden";
  };
  const skipped = (n) => n.nodeType === 1 && (SKIP.has(n.tagName.toUpperCase()) || hidden(n));
  const inline = (n) => {
    if (n.nodeType === 3) return n.nodeValue.replace(/\s+/g, " ");
    if (n.nodeType !== 1 || skipped(n)) return "";
    const kids = () => Array.from(n.childNodes).map(inline).join("");
    const wrap = (mark) => { const k = kids().trim(); return k ? mark + k + mark : ""; };
    switch (n.tagName) {
      case "BR": return "\n";
      case "STRONG": case "B": return wrap("**");
      case "EM": case "I": return wrap("*");
      case "CODE": case "KBD": case "SAMP": {
        const t = n.textContent;
        if (!t) return "";
        const tick = t.includes("`") ? "``" : "`";
        return tick + t + tick;
      }
      case "A": {
        const k = kids().trim();
        const href = n.getAttribute("href");
        if (!k || !href || /^\s*javascript:/i.test(href)) return k;
        return "[" + k + "](" + abs(href) + ")";
      }
      case "IMG": {
        const src = n.getAttribute("src");
        return src ? "![" + (n.getAttribute("alt") || "").replace(/[\[\]\n]/g, "") + "](" + abs(src) + ")" : "";
      }
      default: return kids();
    }
  };
  const table = (el) => {
    const rows = Array.from(el.rows || []).map((r) => Array.from(r.cells).map((c) => inline(c).trim().replace(/\s*\n\s*/g, " ").replace(/\|/g, "\\|")));
    if (!rows.length) return "";
    const width = Math.max(...rows.map((r) => r.length));
    const line = (r) => "| " + Array.from({ length: width }, (_, i) => r[i] || "").join(" | ") + " |";
    return [line(rows[0]), "|" + " --- |".repeat(width), ...rows.slice(1).map(line)].join("\n");
  };
  const block = (el) => {
    const tag = el.tagName;
    if (/^H[1-6]$/.test(tag)) { const t = inline(el).trim(); return t ? "#".repeat(+tag[1]) + " " + t : ""; }
    if (tag === "PRE") {
      const code = el.textContent.replace(/\n+$/, "");
      const lang = ((el.querySelector("code") || el).className.match(/language-([\w+#-]+)/) || [])[1] || "";
      const fence = code.includes("```") ? "~~~" : "```";
      return code ? fence + lang + "\n" + code + "\n" + fence : "";
    }
    if (tag === "UL" || tag === "OL") {
      let n = Number(el.getAttribute("start")) || 1;
      return Array.from(el.children).filter((li) => li.tagName === "LI" && !skipped(li)).map((li) => {
        const mark = tag === "OL" ? (n++) + ". " : "- ";
        return mark + blocks(li).replace(/\n\n+/g, "\n").replace(/\n/g, "\n" + " ".repeat(mark.length));
      }).join("\n");
    }
    if (tag === "BLOCKQUOTE") return blocks(el).split("\n").map((l) => (l ? "> " + l : ">")).join("\n");
    if (tag === "HR") return "---";
    if (tag === "TABLE") return table(el);
    return blocks(el);
  };
  const blocks = (node) => {
    const parts = [];
    let run = "";
    const flush = () => { const t = run.replace(/[ \t]*\n[ \t]*/g, "\n").trim(); if (t) parts.push(t); run = ""; };
    for (const child of node.childNodes) {
      if (skipped(child)) continue;
      if (child.nodeType === 1 && BLOCK.has(child.tagName)) { flush(); const b = block(child); if (b) parts.push(b); }
      else run += inline(child);
    }
    flush();
    return parts.join("\n\n");
  };
  const sel = getSelection();
  const picked = sel && !sel.isCollapsed && sel.rangeCount && sel.toString().trim();
  const root = picked ? sel.getRangeAt(0).cloneContents() : document.querySelector("main, article, [role=main]") || document.body;
  return JSON.stringify({ title: document.title, url: location.href, host: location.host, markdown: blocks(root).slice(0, 220000), selection: !!picked });
})()"##;

#[derive(Debug, Default, serde::Deserialize, PartialEq)]
#[serde(default)]
struct Page {
    title: String,
    url: String,
    host: String,
    markdown: String,
}

/// What goes on the clipboard, and the host for the status line.
#[derive(Debug, PartialEq)]
pub struct Copied {
    pub host: String,
    pub markdown: String,
}

fn parse_page(stdout: &str) -> Result<Page, String> {
    crate::webstyle::page_json(stdout)
        .and_then(|value| serde_json::from_value(value).ok())
        .ok_or_else(|| "The page didn't send back its text.".to_string())
}

// At most `max` bytes, cut on a character boundary.
fn clip(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

// `# Title`, the address, then the page; no NULs or stray control characters, 200 KB at most.
fn build(page: &Page) -> Result<Copied, String> {
    let body: String = page
        .markdown
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    let body = body.trim();
    if body.is_empty() {
        return Err("That page has no text to copy.".to_string());
    }
    let title: String = page
        .title
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let url = page.url.trim();
    let web = url.starts_with("https://") || url.starts_with("http://");
    let mut markdown = String::new();
    if !title.is_empty() {
        let _ = write!(markdown, "# {title}\n\n");
    }
    if web && !url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        let _ = write!(markdown, "<{url}>\n\n");
    }
    markdown.push_str(body);
    let cut = clip(&markdown, MAX_BYTES).len() < markdown.len();
    let mut markdown = clip(&markdown, MAX_BYTES).trim_end().to_string();
    if cut {
        markdown.push_str("\n\n…");
    }
    markdown.push('\n');
    Ok(Copied {
        host: crate::webstyle::safe_host(&page.host),
        markdown,
    })
}

/// Reads the front browser tab as Markdown; errors are ready to show.
#[cfg(target_os = "macos")]
pub fn read_front_page() -> Result<Copied, String> {
    let stdout = crate::webstyle::run_in_front_tab(PAGE_SCRIPT, HOTKEY)?;
    build(&parse_page(&stdout)?)
}

#[cfg(not(target_os = "macos"))]
pub fn read_front_page() -> Result<Copied, String> {
    Err("Copying a page as Markdown is only supported on macOS for now.".to_string())
}

#[cfg(test)]
mod tests {
    use super::{MAX_BYTES, build, clip, parse_page};

    const SAMPLE: &str = r###"{"title":"Docs\n home","url":"https://docs.example.com/a?b=1","host":"docs.example.com","markdown":"## Intro\n\nHello **world**.\u0000\r\n\n- [one](https://docs.example.com/one)","selection":false}"###;

    #[test]
    fn starts_with_title_and_address() {
        let copied = build(&parse_page(SAMPLE).unwrap()).unwrap();
        assert_eq!(copied.host, "docs.example.com");
        assert_eq!(
            copied.markdown,
            "# Docs home\n\n<https://docs.example.com/a?b=1>\n\n## Intro\n\nHello **world**.\n\n- [one](https://docs.example.com/one)\n"
        );
    }

    #[test]
    fn arc_doubly_quoted_json_is_decoded() {
        let quoted = serde_json::to_string(SAMPLE).unwrap();
        assert_eq!(parse_page(&quoted).unwrap(), parse_page(SAMPLE).unwrap());
        assert!(parse_page("missing value").is_err());
    }

    #[test]
    fn long_pages_are_cut_at_200_kb_on_a_character() {
        let page =
            parse_page(&serde_json::json!({ "markdown": "é".repeat(MAX_BYTES) }).to_string())
                .unwrap();
        let copied = build(&page).unwrap();
        assert!(copied.markdown.len() <= MAX_BYTES + 8);
        assert!(copied.markdown.ends_with("é\n\n…\n"));
        assert_eq!(clip("aé", 2), "a");
    }

    #[test]
    fn empty_pages_and_odd_addresses() {
        let empty = parse_page(r#"{"title":"x","markdown":" \n "}"#).unwrap();
        assert_eq!(build(&empty).unwrap_err(), "That page has no text to copy.");
        let local = parse_page(r#"{"url":"javascript:alert(1)","markdown":"hi"}"#).unwrap();
        assert_eq!(build(&local).unwrap().markdown, "hi\n");
    }
}
