//! Convert a file: which formats a picked file can become, and where the copy goes.
//! The helper does the converting; the original is never touched.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
    Audio,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Target {
    pub id: &'static str,
    pub label: &'static str,
    pub ext: &'static str,
    // Worth offering even when the file already has this extension.
    reencodes: bool,
}

const fn target(id: &'static str, label: &'static str, ext: &'static str) -> Target {
    Target {
        id,
        label,
        ext,
        reencodes: false,
    }
}

const fn reencoding(id: &'static str, label: &'static str, ext: &'static str) -> Target {
    Target {
        id,
        label,
        ext,
        reencodes: true,
    }
}

const MAC_IMAGES: &[Target] = &[
    target("png", "PNG", "png"),
    target("jpeg", "JPEG", "jpg"),
    target("heic", "HEIC", "heic"),
    target("tiff", "TIFF", "tiff"),
    target("gif", "GIF", "gif"),
    reencoding("smaller", "Smaller copy", ""),
];
const WINDOWS_IMAGES: &[Target] = &[
    target("png", "PNG", "png"),
    target("jpeg", "JPEG", "jpg"),
    target("bmp", "BMP", "bmp"),
    target("tiff", "TIFF", "tiff"),
    target("gif", "GIF", "gif"),
];
const MAC_VIDEO: &[Target] = &[
    reencoding("mp4", "MP4 (H.264)", "mp4"),
    reencoding("mp4-hevc", "MP4 (HEVC, smaller)", "mp4"),
    target("mov", "MOV", "mov"),
];
const MAC_AUDIO: &[Target] = &[target("m4a", "M4A (AAC)", "m4a")];

fn extension(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    // Spellings of the same format compare equal.
    Some(
        match ext.as_str() {
            "jpeg" => "jpg",
            "tif" => "tiff",
            "heif" => "heic",
            "aif" => "aiff",
            other => other,
        }
        .to_string(),
    )
}

pub fn kind(path: &Path) -> Option<Kind> {
    Some(match extension(path)?.as_str() {
        "png" | "jpg" | "heic" | "tiff" | "gif" | "bmp" | "webp" => Kind::Image,
        "mov" | "mp4" | "m4v" => Kind::Video,
        "m4a" | "mp3" | "wav" | "aiff" | "caf" | "aac" | "flac" => Kind::Audio,
        _ => return None,
    })
}

fn targets(kind: Kind, windows: bool) -> &'static [Target] {
    match (kind, windows) {
        (Kind::Image, false) => MAC_IMAGES,
        (Kind::Image, true) => WINDOWS_IMAGES,
        (Kind::Video, false) => MAC_VIDEO,
        (Kind::Audio, false) => MAC_AUDIO,
        // Video and audio would need ffmpeg on Windows.
        (Kind::Video | Kind::Audio, true) => &[],
    }
}

/// The formats this file can become, leaving out the one it already is.
pub fn choices(path: &Path, windows: bool) -> Vec<&'static Target> {
    let (Some(kind), Some(ext)) = (kind(path), extension(path)) else {
        return Vec::new();
    };
    targets(kind, windows)
        .iter()
        .filter(|target| target.reencodes || target.ext != ext)
        .collect()
}

pub fn choice(path: &Path, id: &str, windows: bool) -> Option<&'static Target> {
    choices(path, windows)
        .into_iter()
        .find(|target| target.id == id)
}

/// What the page shows once a file is picked: `{ name, kind, targets: [{ id, label }] }`.
pub fn picked_json(path: &Path, windows: bool) -> Result<serde_json::Value, String> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some(kind) = kind(path) else {
        return Err(format!("Bitties can't convert {name}."));
    };
    let targets: Vec<_> = choices(path, windows)
        .into_iter()
        .map(|target| serde_json::json!({ "id": target.id, "label": target.label }))
        .collect();
    if targets.is_empty() {
        return Err(if windows {
            "Only images convert on Windows.".to_string()
        } else {
            format!("{name} is already in the only format Bitties offers.")
        });
    }
    Ok(serde_json::json!({ "name": name, "kind": kind, "targets": targets }))
}

/// `name.ext` next to the original, or `name 2.ext`, `name 3.ext`…: never an existing file.
pub fn output_path(
    input: &Path,
    target: &Target,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let dir = input.parent()?;
    let stem = input.file_stem()?.to_str()?;
    let ext = if target.ext.is_empty() {
        input.extension()?.to_str()?
    } else {
        target.ext
    };
    (1..10_000).find_map(|n| {
        let name = if n == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} {n}.{ext}")
        };
        let path = dir.join(name);
        (!exists(&path)).then_some(path)
    })
}

/// The first path of the file dialog's JSON array; `None` when it was cancelled.
pub fn first_path(raw: &str) -> Option<PathBuf> {
    let paths: Vec<String> = serde_json::from_str(raw).ok()?;
    paths
        .into_iter()
        .find(|path| !path.is_empty())
        .map(PathBuf::from)
}

/// `convert <id> <input>\t<output>` for the helper; `None` for paths a one-line command can't carry.
pub fn command(target: &Target, input: &Path, output: &Path) -> Option<String> {
    let (input, output) = (input.to_str()?, output.to_str()?);
    let unsafe_char = |c: char| matches!(c, '\t' | '\n' | '\r');
    if input.contains(unsafe_char) || output.contains(unsafe_char) {
        return None;
    }
    Some(format!("convert {} {input}\t{output}", target.id))
}

/// Reads [`command`]'s arguments back (the Windows helper's side).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn parse_command(args: &str) -> Option<(&str, PathBuf, PathBuf)> {
    let (id, paths) = args.split_once(' ')?;
    let (input, output) = paths.split_once('\t')?;
    (!id.is_empty() && !input.is_empty() && !output.is_empty())
        .then(|| (id, PathBuf::from(input), PathBuf::from(output)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(path: &str, windows: bool) -> Vec<&'static str> {
        choices(Path::new(path), windows)
            .iter()
            .map(|target| target.id)
            .collect()
    }

    #[test]
    fn knows_files_by_extension() {
        assert_eq!(kind(Path::new("/a/Shot.PNG")), Some(Kind::Image));
        assert_eq!(kind(Path::new("/a/b.jpeg")), Some(Kind::Image));
        assert_eq!(kind(Path::new("/a/clip.mov")), Some(Kind::Video));
        assert_eq!(kind(Path::new("/a/song.mp3")), Some(Kind::Audio));
        assert_eq!(kind(Path::new("/a/notes.txt")), None);
        assert_eq!(kind(Path::new("/a/README")), None);
    }

    #[test]
    fn offers_other_formats_for_the_platform() {
        assert_eq!(
            ids("/a/b.png", false),
            ["jpeg", "heic", "tiff", "gif", "smaller"]
        );
        assert_eq!(ids("/a/b.JPEG", true), ["png", "bmp", "tiff", "gif"]);
        assert_eq!(ids("/a/b.mov", false), ["mp4", "mp4-hevc"]);
        assert_eq!(
            ids("/a/b.mp4", false),
            ["mp4", "mp4-hevc", "mov"],
            "re-encoding to the same container is still useful"
        );
        assert_eq!(ids("/a/b.wav", false), ["m4a"]);
        assert_eq!(ids("/a/b.mov", true), [] as [&str; 0]);
        assert!(choice(Path::new("/a/b.png"), "png", false).is_none());
        assert!(choice(Path::new("/a/b.png"), "heic", true).is_none());
        assert_eq!(
            choice(Path::new("/a/b.png"), "jpeg", true).map(|t| t.ext),
            Some("jpg")
        );
    }

    #[test]
    fn picked_files_describe_themselves() {
        assert_eq!(
            picked_json(Path::new("/a/clip.mov"), false).unwrap(),
            serde_json::json!({
                "name": "clip.mov",
                "kind": "video",
                "targets": [
                    { "id": "mp4", "label": "MP4 (H.264)" },
                    { "id": "mp4-hevc", "label": "MP4 (HEVC, smaller)" }
                ]
            })
        );
        assert!(picked_json(Path::new("/a/notes.txt"), false).is_err());
        assert!(picked_json(Path::new("/a/clip.mov"), true).is_err());
        assert_eq!(
            picked_json(Path::new("/a/voice.m4a"), false).unwrap_err(),
            "voice.m4a is already in the only format Bitties offers."
        );
    }

    #[test]
    fn output_never_overwrites() {
        let jpeg = choice(Path::new("/a/b.png"), "jpeg", false).unwrap();
        let taken = |path: &Path| {
            [Path::new("/a/Shot 1.jpg"), Path::new("/a/Shot 1 2.jpg")].contains(&path)
        };
        assert_eq!(
            output_path(Path::new("/a/Shot 1.png"), jpeg, taken),
            Some(PathBuf::from("/a/Shot 1 3.jpg"))
        );
        assert_eq!(
            output_path(Path::new("/a/b.png"), jpeg, |_| false),
            Some(PathBuf::from("/a/b.jpg"))
        );
        let smaller = choice(Path::new("/a/b.png"), "smaller", false).unwrap();
        assert_eq!(
            output_path(Path::new("/a/b.PNG"), smaller, |path| path
                == Path::new("/a/b.PNG")),
            Some(PathBuf::from("/a/b 2.PNG")),
            "a smaller copy keeps the format"
        );
        assert_eq!(output_path(Path::new("/a/b.png"), jpeg, |_| true), None);
    }

    #[test]
    fn reads_the_dialogs_answer() {
        assert_eq!(
            first_path(r#"["/Users/me/a b.png"]"#),
            Some(PathBuf::from("/Users/me/a b.png"))
        );
        assert_eq!(first_path("[]"), None);
        assert_eq!(first_path(""), None);
        assert_eq!(first_path("nope"), None);
    }

    #[test]
    fn commands_carry_paths_with_spaces() {
        let jpeg = choice(Path::new("/a/b.png"), "jpeg", false).unwrap();
        let line = command(
            jpeg,
            Path::new("/a/my shot.png"),
            Path::new("/a/my shot.jpg"),
        )
        .unwrap();
        assert_eq!(line, "convert jpeg /a/my shot.png\t/a/my shot.jpg");
        assert_eq!(
            parse_command(line.strip_prefix("convert ").unwrap()),
            Some((
                "jpeg",
                PathBuf::from("/a/my shot.png"),
                PathBuf::from("/a/my shot.jpg")
            ))
        );
        assert_eq!(
            command(jpeg, Path::new("/a/b\nc.png"), Path::new("/a/b.jpg")),
            None
        );
        assert_eq!(parse_command("jpeg /a/b.png"), None);
    }
}
