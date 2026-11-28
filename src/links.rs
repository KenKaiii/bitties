//! Clean copied links: drop tracking parameters and unwrap Google and Facebook redirects.

const TRACKING: &[&str] = &[
    "fbclid", "gclid", "dclid", "gbraid", "wbraid", "msclkid", "yclid", "mc_cid", "mc_eid",
    "igshid", "igsh", "_hsenc", "_hsmi", "mkt_tok",
];

struct Parts<'a> {
    // Everything before the query: scheme, host and path.
    base: &'a str,
    host: String,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

fn split(url: &str) -> Option<Parts<'_>> {
    let lower = url.get(..8)?.to_ascii_lowercase();
    let rest_at = if lower.starts_with("https://") {
        8
    } else if lower.starts_with("http://") {
        7
    } else {
        return None;
    };
    if url.is_empty() || url.chars().any(char::is_whitespace) {
        return None;
    }
    let (before_fragment, fragment) = match url.split_once('#') {
        Some((head, tail)) => (head, Some(tail)),
        None => (url, None),
    };
    let (base, query) = match before_fragment.split_once('?') {
        Some((head, tail)) => (head, Some(tail)),
        None => (before_fragment, None),
    };
    let after_scheme = base.get(rest_at..)?;
    let (authority, path) = match after_scheme.find('/') {
        Some(at) => (&after_scheme[..at], &after_scheme[at..]),
        None => (after_scheme, ""),
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port);
    if host.is_empty() {
        return None;
    }
    Some(Parts {
        base,
        host: host.to_ascii_lowercase(),
        path,
        query,
        fragment,
    })
}

fn on_site(host: &str, site: &str) -> bool {
    host == site || host.ends_with(&format!(".{site}"))
}

// Parameters only some sites use for tracking; elsewhere they can mean something real.
fn site_tracking(host: &str, name: &str) -> bool {
    match name {
        "si" => ["youtube.com", "youtu.be", "spotify.com"]
            .iter()
            .any(|site| on_site(host, site)),
        "s" | "t" | "ref_src" => ["x.com", "twitter.com"]
            .iter()
            .any(|site| on_site(host, site)),
        _ => false,
    }
}

fn is_tracking(host: &str, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("utm_") || TRACKING.contains(&name.as_str()) || site_tracking(host, &name)
}

fn param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        (key == name).then_some(value)
    })
}

/// Percent-decodes a query value; `None` for broken escapes or text that isn't UTF-8.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = value.get(at + 1..at + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_google(host: &str) -> bool {
    let host = host.strip_prefix("www.").unwrap_or(host);
    host.strip_prefix("google.")
        .is_some_and(|tld| !tld.is_empty() && tld.split('.').all(|part| part.len() <= 3))
}

// google.*/url?q=… and l.facebook.com/l.php?u=… point somewhere else; returns that target.
fn redirect_target(parts: &Parts<'_>) -> Option<String> {
    let query = parts.query?;
    let raw = if is_google(&parts.host) && parts.path == "/url" {
        param(query, "q").or_else(|| param(query, "url"))?
    } else if matches!(parts.host.as_str(), "l.facebook.com" | "lm.facebook.com")
        && parts.path == "/l.php"
    {
        param(query, "u")?
    } else {
        return None;
    };
    let target = percent_decode(raw)?;
    split(&target).is_some().then_some(target)
}

/// The cleaned link, or `None` when it isn't an http(s) link or nothing changed.
pub fn clean(url: &str) -> Option<String> {
    let parts = split(url)?;
    if let Some(target) = redirect_target(&parts) {
        return Some(clean(&target).unwrap_or(target));
    }
    let query = parts.query?;
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(key, _)| key);
            !pair.is_empty() && !is_tracking(&parts.host, name)
        })
        .collect();
    let mut cleaned = parts.base.to_string();
    if !kept.is_empty() {
        cleaned.push('?');
        cleaned.push_str(&kept.join("&"));
    }
    if let Some(fragment) = parts.fragment {
        cleaned.push('#');
        cleaned.push_str(fragment);
    }
    (cleaned != url).then_some(cleaned)
}

/// Reads the helper's `link-copied` text: `<changeCount> <url>`.
pub fn parse_copied(text: &str) -> Option<(i64, &str)> {
    let (count, url) = text.split_once(' ')?;
    Some((count.parse().ok()?, url))
}

#[cfg(test)]
mod tests {
    use super::{clean, parse_copied};

    #[test]
    fn drops_each_tracking_parameter() {
        for name in [
            "utm_source",
            "utm_medium",
            "utm_campaign",
            "utm_content",
            "UTM_Term",
            "fbclid",
            "gclid",
            "dclid",
            "gbraid",
            "wbraid",
            "msclkid",
            "yclid",
            "mc_cid",
            "mc_eid",
            "igshid",
            "igsh",
            "_hsenc",
            "_hsmi",
            "mkt_tok",
        ] {
            assert_eq!(
                clean(&format!("https://example.com/a?{name}=x")).as_deref(),
                Some("https://example.com/a"),
                "{name}"
            );
        }
    }

    #[test]
    fn keeps_other_parameters_in_order_and_the_fragment() {
        assert_eq!(
            clean("https://shop.example/p?id=3&utm_source=x&color=red&fbclid=1#reviews").as_deref(),
            Some("https://shop.example/p?id=3&color=red#reviews")
        );
    }

    #[test]
    fn site_only_parameters_stay_on_other_sites() {
        assert_eq!(
            clean("https://www.youtube.com/watch?v=abc&si=XYZ").as_deref(),
            Some("https://www.youtube.com/watch?v=abc")
        );
        assert_eq!(
            clean("https://youtu.be/abc?si=XYZ").as_deref(),
            Some("https://youtu.be/abc")
        );
        assert_eq!(
            clean("https://open.spotify.com/track/1?si=abc").as_deref(),
            Some("https://open.spotify.com/track/1")
        );
        assert_eq!(
            clean("https://x.com/a/status/1?s=20&t=abc").as_deref(),
            Some("https://x.com/a/status/1")
        );
        assert_eq!(
            clean("https://twitter.com/a?ref_src=twsrc").as_deref(),
            Some("https://twitter.com/a")
        );
        assert_eq!(clean("https://example.com/search?s=shoes&t=2&si=1"), None);
        assert_eq!(clean("https://notyoutube.com/?si=1"), None);
    }

    #[test]
    fn unwraps_google_and_facebook_redirects() {
        assert_eq!(
            clean("https://www.google.com/url?sa=t&q=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1%26utm_source%3Dg&usg=x").as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(
            clean("https://www.google.co.uk/url?url=https://example.org/").as_deref(),
            Some("https://example.org/")
        );
        assert_eq!(
            clean("https://l.facebook.com/l.php?u=https%3A%2F%2Fexample.com%2F%3Ffbclid%3D1&h=AT0")
                .as_deref(),
            Some("https://example.com/")
        );
        // Not a link inside: left alone.
        assert_eq!(clean("https://www.google.com/url?q=hello"), None);
        assert_eq!(clean("https://www.google.com/search?q=rust"), None);
    }

    #[test]
    fn leaves_clean_links_and_non_links_alone() {
        assert_eq!(clean("https://example.com/a?b=1#c"), None);
        assert_eq!(clean("https://example.com"), None);
        assert_eq!(clean("ftp://example.com/?utm_source=x"), None);
        assert_eq!(clean("hello https://example.com/?utm_source=x"), None);
        assert_eq!(clean("not a url"), None);
        assert_eq!(clean(""), None);
        assert_eq!(
            clean("https://user:pw@Example.com:8080/x?gclid=1").as_deref(),
            Some("https://user:pw@Example.com:8080/x")
        );
    }

    #[test]
    fn broken_escapes_do_not_unwrap() {
        assert_eq!(
            clean("https://www.google.com/url?q=https%3A%2F%2Fex%ZZ"),
            None
        );
    }

    #[test]
    fn reads_the_helpers_link_message() {
        assert_eq!(
            parse_copied("42 https://a.b/?x=1"),
            Some((42, "https://a.b/?x=1"))
        );
        assert_eq!(parse_copied("nope https://a.b"), None);
        assert_eq!(parse_copied("42"), None);
    }
}
