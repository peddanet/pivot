//! The two caption lines under the grid for the selected window: its path and name when the
//! title carries a path (editors, terminals, file managers), else its app and full title.
//! Wayland tells pivot only the title and the app id of a window, never its files, so the
//! path can only be read from the title.

/// Separators applications put between the parts of a title.
const SEPARATORS: [&str; 4] = [" — ", " – ", " - ", " | "];

/// Caption rows as (label, value), the label column first.
pub fn rows(title: &str, app_id: &str) -> [(&'static str, String); 2] {
    let title = title.trim();
    if let Some((path, name)) = split_path(title) {
        return [("Path", path), ("Name", name)];
    }
    let app = app_id.rsplit('.').next().unwrap_or(app_id);
    [("App", app.to_string()), ("Title", title.to_string())]
}

/// Find a path in a title and return it with the rest of the title.
fn split_path(title: &str) -> Option<(String, String)> {
    let mut parts = vec![title.to_string()];
    for sep in SEPARATORS {
        parts = parts.iter().flat_map(|p| p.split(sep).map(str::to_string).collect::<Vec<_>>()).collect();
    }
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
        let r = rows("layout.rs — ~/Projects/pivot/src — Kate", "org.kde.kate");
        assert_eq!(r[0], ("Path", "~/Projects/pivot/src".to_string()));
        assert_eq!(r[1], ("Name", "layout.rs — Kate".to_string()));
    }

    #[test]
    fn path_in_parentheses() {
        let r = rows("notes.txt (~/Documents) - gedit", "org.gnome.gedit");
        assert_eq!(r[0].1, "~/Documents");
        assert_eq!(r[1].1, "notes.txt — gedit");
    }

    #[test]
    fn terminal_title() {
        let r = rows("demo@host: ~/Projects/pivot", "com.system76.CosmicTerm");
        assert_eq!(r[0].1, "~/Projects/pivot");
        assert_eq!(r[1].1, "demo@host");
    }

    #[test]
    fn title_without_path_shows_app_and_title() {
        let r = rows("Rust Programming Language — Mozilla Firefox", "firefox");
        assert_eq!(r[0], ("App", "firefox".to_string()));
        assert_eq!(r[1], ("Title", "Rust Programming Language — Mozilla Firefox".to_string()));
        assert_eq!(rows("Files", "com.system76.CosmicFiles")[0].1, "CosmicFiles");
    }

    #[test]
    fn slash_inside_a_word_is_no_path() {
        assert_eq!(rows("Input/Output settings", "app")[0].0, "App");
    }
}
