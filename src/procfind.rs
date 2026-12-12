//! Full path of a media file whose name a window title shows. Wayland tells pivot only the
//! title of a window, so the path is looked up in /proc: the files the user's processes hold
//! open, then their command-line arguments (an image viewer may close the file after loading
//! it, but was usually started with its path).

use std::path::{Path, PathBuf};

/// File name extensions of images and videos.
const MEDIA_EXT: [&str; 26] = [
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "jxl", "svg", "mp4", "mkv",
    "webm", "avi", "mov", "m4v", "wmv", "flv", "mpg", "mpeg", "ts", "3gp", "ogv",
];

/// Whether `name` ends in an image or video extension.
pub fn is_media_name(name: &str) -> bool {
    let name = name.trim();
    !name.contains('/')
        && name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && MEDIA_EXT.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Find an existing file called `name` among the open files and arguments of the user's processes.
pub fn find(name: &str) -> Option<PathBuf> {
    find_in(Path::new("/proc"), name, uid())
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
}
