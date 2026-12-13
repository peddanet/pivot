//! The caption lines under the grid for the selected window: always its app, then its path and
//! name when pivot knows the path, else its full title.
//! Wayland tells pivot only the title and the app id of a window, never its files, so the
//! path is read from the title (editors, terminals, file managers); for an image or video
//! title pivot looks the file up (`procfind`) and passes the found path in.

use std::path::Path;

/// Separators applications put between the parts of a title.
const SEPARATORS: [&str; 4] = [" — ", " – ", " - ", " | "];

/// Caption rows as (label, value), the label column first: `App` and either `Path` and `Name`
/// or `Title`. `app_name` is the display name from the app's .desktop file, `file` the full
/// path of the media file the title names, when pivot found it.
pub fn rows(title: &str, app_id: &str, app_name: Option<&str>, file: Option<&Path>) -> Vec<(&'static str, String)> {
    let title = title.trim();
    let short_id = app_id.rsplit('.').next().unwrap_or(app_id);
    let app = app_name.filter(|n| !n.is_empty()).unwrap_or(short_id).to_string();
    let path_name = match file.and_then(Path::parent) {
        Some(dir) => Some((dir.display().to_string(), parts(title).join(" — "))),
        None => split_path(title),
    };
    match path_name {
        Some((path, name)) => {
            let name = without_app(&name, &[app.as_str(), short_id]);
            vec![("App", app), ("Path", path), ("Name", name)]
        }
        None => vec![("App", app), ("Title", title.to_string())],
    }
}

/// `name` without the parts that only name the app ("clip.mp4 — VLC media player" -> "clip.mp4"):
/// a part equal to an app name, or one that has the app id as a word of its own.
fn without_app(name: &str, app: &[&str]) -> String {
    let names_app = |p: &str| {
        app.iter().filter(|a| !a.is_empty()).any(|a| {
            p.eq_ignore_ascii_case(a) || (!a.contains(' ') && p.split_whitespace().any(|w| w.eq_ignore_ascii_case(a)))
        })
    };
    let kept: Vec<String> = parts(name).into_iter().filter(|p| !names_app(p)).collect();
    if kept.is_empty() {
        name.to_string()
    } else {
        kept.join(" — ")
    }
}

/// The parts of a title between its separators, trimmed.
fn parts(title: &str) -> Vec<String> {
    let mut parts = vec![title.to_string()];
    for sep in SEPARATORS {
        parts = parts.iter().flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>()).collect();
    }
    parts.iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
}

/// The image or video file name a title shows, if any ("clip.mp4 - mpv").
pub fn media_name(title: &str) -> Option<String> {
    parts(title).iter().find_map(|p| crate::procfind::media_prefix(p)).map(str::to_string)
}

/// The caption lines as plain text, for the clipboard.
pub fn plain(rows: &[(&'static str, String)]) -> String {
    rows.iter().map(|(l, v)| format!("{l}: {v}")).collect::<Vec<_>>().join("\n") + "\n"
}

/// Find a path in a title and return it with the rest of the title.
fn split_path(title: &str) -> Option<(String, String)> {
    let parts = parts(title);
    for (i, part) in parts.iter().enumerate() {
        let part = part.trim();
        // "file.txt (~/Documents)" as gedit and others write it
        if let Some(open) = part.rfind(" (") {
            let inner = &part[open + 2..];
            if let Some(inner) = inner.strip_suffix(')') {
                if is_path(inner) {
                    let name = join_rest(&parts, i, &part[..open]);
                    return Some((inner.to_string(), name));
                }
            }
        }
        // "user@host: ~/Projects/demo" as terminals write it
        if let Some((head, tail)) = part.split_once(": ") {
            if is_path(tail.trim()) {
                return Some((tail.trim().to_string(), join_rest(&parts, i, head)));
            }
        }
        if is_path(part) {
            return Some((part.to_string(), join_rest(&parts, i, "")));
        }
    }
    None
}

/// The other parts of the title, with `keep` in place of part `i`, joined again.
fn join_rest(parts: &[String], i: usize, keep: &str) -> String {
    parts
        .iter()
        .enumerate()
        .map(|(j, p)| if j == i { keep.trim() } else { p.trim() })
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" — ")
}

fn is_path(s: &str) -> bool {
    (s.starts_with('/') || s.starts_with("~/") || s == "~") && !s.contains("  ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(title: &str, app_id: &str, app_name: Option<&str>) -> Vec<(&'static str, String)> {
        rows(title, app_id, app_name, None)
    }

    #[test]
    fn editor_title_with_path_part() {
        let r = r("layout.rs — ~/Projects/pivot/src — Kate", "org.kde.kate", Some("Kate"));
        assert_eq!(r, vec![("App", "Kate".into()), ("Path", "~/Projects/pivot/src".into()), ("Name", "layout.rs".into())]);
    }

    #[test]
    fn path_in_parentheses() {
        let r = r("notes.txt (~/Documents) - gedit", "org.gnome.gedit", None);
        assert_eq!(r[0].1, "gedit");
        assert_eq!(r[1].1, "~/Documents");
        assert_eq!(r[2].1, "notes.txt");
    }

    #[test]
    fn terminal_title() {
        let r = r("demo@host: ~/Projects/pivot", "com.system76.CosmicTerm", Some("COSMIC Terminal"));
        assert_eq!(r[1].1, "~/Projects/pivot");
        assert_eq!(r[2].1, "demo@host");
    }

    #[test]
    fn title_without_path_shows_app_and_title() {
        let r = r("Rust Programming Language — Mozilla Firefox", "firefox", Some("Firefox Web Browser"));
        assert_eq!(r, vec![("App", "Firefox Web Browser".into()), ("Title", "Rust Programming Language — Mozilla Firefox".into())]);
        assert_eq!(rows("Files", "com.system76.CosmicFiles", None, None)[0].1, "CosmicFiles");
    }

    #[test]
    fn slash_inside_a_word_is_no_path() {
        assert_eq!(r("Input/Output settings", "app", None)[1].0, "Title");
    }

    #[test]
    fn app_named_by_its_id_is_dropped() {
        let f = Path::new("/home/demo/Videos/clip.mp4");
        assert_eq!(rows("clip.mp4 - VLC media player", "vlc", None, Some(f))[2].1, "clip.mp4");
        assert_eq!(without_app("vlc-notes.mp4 — Kate", &["Kate", "kate"]), "vlc-notes.mp4");
    }

    #[test]
    fn name_alone_is_kept() {
        assert_eq!(without_app("VLC media player", &["VLC media player"]), "VLC media player");
    }

    #[test]
    fn media_file_found_by_pivot() {
        assert_eq!(media_name("clip.mp4 - VLC media player"), Some("clip.mp4".to_string()));
        assert_eq!(media_name("Rust — Mozilla Firefox"), None);
        let f = Path::new("/home/demo/Videos/clip.mp4");
        let r = rows("clip.mp4 - VLC media player", "vlc", Some("VLC media player"), Some(f));
        assert_eq!(r, vec![("App", "VLC media player".into()), ("Path", "/home/demo/Videos".into()), ("Name", "clip.mp4".into())]);
        assert_eq!(plain(&r), "App: VLC media player\nPath: /home/demo/Videos\nName: clip.mp4\n");
        // An image viewer whose title is only the file name.
        let img = rows("IMG_0001.jpg", "org.gnome.eog", Some("Image Viewer"), Some(Path::new("/home/demo/Pictures/IMG_0001.jpg")));
        assert_eq!(img[2].1, "IMG_0001.jpg");
    }
}
