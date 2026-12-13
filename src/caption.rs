//! The two caption lines under the grid for the selected window: its path and name when the
//! title carries a path (editors, terminals, file managers), else its app and full title.
//! Wayland tells pivot only the title and the app id of a window, never its files, so the
//! path is read from the title; for an image or video title pivot looks the file up in /proc
//! (`procfind`) and passes the found path in.

/// Separators applications put between the parts of a title.
const SEPARATORS: [&str; 4] = [" — ", " – ", " - ", " | "];

/// Caption rows as (label, value), the label column first. `file` is the full path of the
/// media file the title names, when pivot found it.
pub fn rows(title: &str, app_id: &str, file: Option<&std::path::Path>) -> [(&'static str, String); 2] {
    let title = title.trim();
    if let Some(dir) = file.and_then(std::path::Path::parent) {
        return [("Path", dir.display().to_string()), ("Name", parts(title).join(" — "))];
    }
    if let Some((path, name)) = split_path(title) {
        return [("Path", path), ("Name", name)];
    }
    let app = app_id.rsplit('.').next().unwrap_or(app_id);
    [("App", app.to_string()), ("Title", title.to_string())]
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

/// The two caption lines as plain text, for the clipboard.
pub fn plain(rows: &[(&'static str, String); 2]) -> String {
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

    #[test]
    fn editor_title_with_path_part() {
        let r = rows("layout.rs — ~/Projects/pivot/src — Kate", "org.kde.kate", None);
        assert_eq!(r[0], ("Path", "~/Projects/pivot/src".to_string()));
        assert_eq!(r[1], ("Name", "layout.rs — Kate".to_string()));
    }

    #[test]
    fn path_in_parentheses() {
        let r = rows("notes.txt (~/Documents) - gedit", "org.gnome.gedit", None);
        assert_eq!(r[0].1, "~/Documents");
        assert_eq!(r[1].1, "notes.txt — gedit");
    }

    #[test]
    fn terminal_title() {
        let r = rows("demo@host: ~/Projects/pivot", "com.system76.CosmicTerm", None);
        assert_eq!(r[0].1, "~/Projects/pivot");
        assert_eq!(r[1].1, "demo@host");
    }

    #[test]
    fn title_without_path_shows_app_and_title() {
        let r = rows("Rust Programming Language — Mozilla Firefox", "firefox", None);
        assert_eq!(r[0], ("App", "firefox".to_string()));
        assert_eq!(r[1], ("Title", "Rust Programming Language — Mozilla Firefox".to_string()));
        assert_eq!(rows("Files", "com.system76.CosmicFiles", None)[0].1, "CosmicFiles");
    }

    #[test]
    fn slash_inside_a_word_is_no_path() {
        assert_eq!(rows("Input/Output settings", "app", None)[0].0, "App");
    }

    #[test]
    fn media_file_found_by_pivot() {
        assert_eq!(media_name("clip.mp4 - mpv"), Some("clip.mp4".to_string()));
        assert_eq!(media_name("Rust — Mozilla Firefox"), None);
        let f = std::path::Path::new("/home/demo/Videos/clip.mp4");
        let r = rows("clip.mp4 - mpv", "mpv", Some(f));
        assert_eq!(r[0], ("Path", "/home/demo/Videos".to_string()));
        assert_eq!(r[1], ("Name", "clip.mp4 — mpv".to_string()));
        assert_eq!(plain(&r), "Path: /home/demo/Videos\nName: clip.mp4 — mpv\n");
    }
}
