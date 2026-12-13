//! Full path of a media file whose name a window title shows. Wayland tells pivot only the
//! title of a window, so the path is looked up, in this order:
//! 1. the files the user's processes hold open in /proc (a video player holds what it plays),
//! 2. their command-line arguments (a viewer started with the file),
//! 3. the lists of recently used files: GTK's recently-used.xbel (eog and other GTK apps,
//!    newest entry wins) and VLC's [RecentsMRL] list, also those of Flatpak and Snap apps.

use std::path::{Path, PathBuf};

/// File name extensions of images and videos.
const MEDIA_EXT: [&str; 26] = [
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "jxl", "svg", "mp4", "mkv",
    "webm", "avi", "mov", "m4v", "wmv", "flv", "mpg", "mpeg", "ts", "3gp", "ogv",
];

/// The longest start of `text` that is a media file name ("IMG.jpg (1920×1080)" -> "IMG.jpg").
pub fn media_prefix(text: &str) -> Option<&str> {
    let text = text.trim();
    text.char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .filter(|&end| text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric()))
        .map(|end| &text[..end])
        .rfind(|cand| !cand.ends_with(char::is_whitespace) && is_media_name(cand))
}

/// Whether `name` ends in an image or video extension.
pub fn is_media_name(name: &str) -> bool {
    let name = name.trim();
    !name.contains('/')
        && name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && MEDIA_EXT.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Find an existing file called `name` (see the module comment for where it looks).
pub fn find(name: &str) -> Option<PathBuf> {
    if let Some(p) = find_in(Path::new("/proc"), name, uid()) {
        return Some(p);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    find_in_recent(&recent_files(&home), name)
}

/// The recent-file lists of the user, of Flatpak apps (~/.var/app) and of Snap apps (~/snap).
fn recent_files(home: &Path) -> Vec<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let mut files = vec![
        data.unwrap_or_else(|| home.join(".local/share")).join("recently-used.xbel"),
        config.unwrap_or_else(|| home.join(".config")).join("vlc/vlc-qt-interface.conf"),
    ];
    let sub = |dir: PathBuf, rest: &[&str]| -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
        entries.flatten().flat_map(|e| rest.iter().map(move |r| e.path().join(r)).collect::<Vec<_>>()).collect()
    };
    files.extend(sub(home.join(".var/app"), &["data/recently-used.xbel", "config/vlc/vlc-qt-interface.conf"]));
    files.extend(sub(home.join("snap"), &["current/.local/share/recently-used.xbel", "current/.config/vlc/vlc-qt-interface.conf"]));
    files.into_iter().filter(|f| f.is_file()).collect()
}

/// Search recent-file lists. In an .xbel file the entry with the newest `modified` wins (the
/// same name can lie in several folders, IMG_0001.jpg say); in VLC's list, newest first, the first.
fn find_in_recent(files: &[PathBuf], name: &str) -> Option<PathBuf> {
    let mut best: Option<(String, PathBuf)> = None;
    for f in files {
        let Ok(text) = std::fs::read_to_string(f) else { continue };
        if f.extension().is_some_and(|e| e == "xbel") {
            for entry in text.split("<bookmark ").skip(1) {
                let head = entry.split('>').next().unwrap_or("");
                let Some(path) = attr(head, "href").and_then(|u| file_url(&u)) else { continue };
                if path.file_name().is_some_and(|n| n == name) && path.is_file() {
                    let modified = attr(head, "modified").unwrap_or_default();
                    if best.as_ref().is_none_or(|(m, _)| modified > *m) {
                        best = Some((modified, path));
                    }
                }
            }
        } else {
            let list = text.lines().skip_while(|l| l.trim() != "[RecentsMRL]").find_map(|l| l.strip_prefix("list="));
            for item in list.unwrap_or("").split(", ") {
                let item = item.trim().trim_matches('"');
                if let Some(path) = file_url(item) {
                    if path.file_name().is_some_and(|n| n == name) && path.is_file() {
                        return Some(path);
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Value of `key="..."` in an XML start tag, with &amp; and friends decoded.
fn attr(head: &str, key: &str) -> Option<String> {
    let start = head.find(&format!("{key}=\""))? + key.len() + 2;
    let value = &head[start..start + head[start..].find('"')?];
    Some(value.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&"))
}

/// Path of a `file://` URL, percent-decoded.
fn file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = &rest[rest.find('/')?..];
    let (mut out, bytes) = (Vec::with_capacity(rest.len()), rest.as_bytes());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (bytes[i], bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

fn uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
}

fn find_in(proc: &Path, name: &str, uid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let matches = |p: &Path| p.is_absolute() && p.file_name().is_some_and(|f| f == name) && p.is_file();
    let pids: Vec<PathBuf> = std::fs::read_dir(proc)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit())))
        .filter(|e| e.metadata().is_ok_and(|m| m.uid() == uid))
        .map(|e| e.path())
        .collect();
    // Open files first: a player holds the file it plays.
    for pid in &pids {
        let Ok(fds) = std::fs::read_dir(pid.join("fd")) else { continue };
        for fd in fds.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                if matches(&target) {
                    return Some(target);
                }
            }
        }
    }
    for pid in &pids {
        let Ok(raw) = std::fs::read(pid.join("cmdline")) else { continue };
        let cwd = std::fs::read_link(pid.join("cwd")).ok();
        for arg in raw.split(|&b| b == 0).filter_map(|a| std::str::from_utf8(a).ok()) {
            let arg = arg.strip_prefix("file://").unwrap_or(arg);
            let p = match (Path::new(arg).is_absolute(), &cwd) {
                (true, _) => PathBuf::from(arg),
                (false, Some(c)) => c.join(arg),
                (false, None) => continue,
            };
            if matches(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn media_names() {
        assert!(is_media_name("clip.MP4"));
        assert!(is_media_name("IMG_0001.jpeg"));
        assert!(!is_media_name("notes.txt"));
        assert!(!is_media_name(".png"));
        assert!(!is_media_name("a/b.png"));
    }

    #[test]
    fn found_through_open_file_and_argument() {
        let dir = std::env::temp_dir().join(format!("pivot-procfind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("media");
        std::fs::create_dir_all(&media).unwrap();
        let (video, image) = (media.join("clip.mp4"), media.join("photo.png"));
        std::fs::write(&video, b"x").unwrap();
        std::fs::write(&image, b"x").unwrap();
        let proc = dir.join("proc");
        std::fs::create_dir_all(proc.join("100/fd")).unwrap();
        symlink(&video, proc.join("100/fd/3")).unwrap();
        std::fs::write(proc.join("100/cmdline"), b"mpv\0clip.mp4\0").unwrap();
        std::fs::create_dir_all(proc.join("200/fd")).unwrap();
        std::fs::write(proc.join("200/cmdline"), b"viewer\0photo.png\0").unwrap();
        symlink(&media, proc.join("200/cwd")).unwrap();
        let me = uid();
        assert_eq!(find_in(&proc, "clip.mp4", me), Some(video));
        assert_eq!(find_in(&proc, "photo.png", me), Some(image));
        assert_eq!(find_in(&proc, "other.png", me), None);
        assert_eq!(find_in(&proc, "clip.mp4", me.wrapping_add(1)), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn name_at_the_start_of_a_title_part() {
        assert_eq!(media_prefix("IMG_0001.JPG (4032×3024 pixels)"), Some("IMG_0001.JPG"));
        assert_eq!(media_prefix("Urlaub 2026.mp4"), Some("Urlaub 2026.mp4"));
        assert_eq!(media_prefix("VLC media player"), None);
        assert_eq!(media_prefix("a.pngfoo"), None);
    }

    #[test]
    fn found_in_recent_lists() {
        let dir = std::env::temp_dir().join(format!("pivot-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (old, new) = (dir.join("old"), dir.join("neu & mehr"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        for d in [&old, &new] {
            std::fs::write(d.join("IMG_0001.jpg"), b"x").unwrap();
        }
        std::fs::write(new.join("Film 1.mkv"), b"x").unwrap();
        let xbel = dir.join("recently-used.xbel");
        let url = |p: &Path| format!("file://{}", p.display()).replace(' ', "%20").replace('&', "&amp;");
        std::fs::write(
            &xbel,
            format!(
                "<xbel>\n<bookmark href=\"{}\" added=\"x\" modified=\"2026-12-12T10:00:00Z\">\n</bookmark>\n\
                 <bookmark href=\"{}\" added=\"x\" modified=\"2026-12-13T09:00:00Z\">\n</bookmark>\n</xbel>\n",
                url(&old.join("IMG_0001.jpg")),
                url(&new.join("IMG_0001.jpg"))
            ),
        )
        .unwrap();
        let vlc = dir.join("vlc-qt-interface.conf");
        std::fs::write(&vlc, format!(
                "[General]\nx=1\n\n[RecentsMRL]\nlist={}, file:///nowhere/a.mkv\n",
                url(&new.join("Film 1.mkv")).replace("&amp;", "%26")
            )).unwrap();
        let files = vec![xbel, vlc];
        assert_eq!(find_in_recent(&files, "IMG_0001.jpg"), Some(new.join("IMG_0001.jpg")));
        assert_eq!(find_in_recent(&files, "Film 1.mkv"), Some(new.join("Film 1.mkv")));
        assert_eq!(find_in_recent(&files, "a.mkv"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
