//! Bounded on-disk caches under `%APPDATA%\sharkord-rust\cache`.
//!
//! `media` holds downloaded attachments and `images` holds avatar, banner,
//! server logo and emoji bytes. Both folders use the same size limit. When a
//! folder grows past the limit, the least recently used files are deleted
//! first. The most recently used time is the file's modified time.
//!
//! The cache lives in the app data folder next to `config.json`, so files stay
//! available after a restart instead of sitting in `%TEMP%`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

/// Maximum size of each disk cache (attachments and profile images separately).
pub const CACHE_LIMIT_BYTES: u64 = 512 * 1024 * 1024;

/// Files that belong to a download still in progress are skipped, and removed
/// if they are older than this.
const STALE_TEMP_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Hidden `.part`/`.tmp` files belong to a download in progress.
fn is_temp_name(name: &str) -> bool {
    name.starts_with('.') && (name.ends_with(".part") || name.ends_with(".tmp"))
}

fn root_dir() -> PathBuf {
    crate::config::app_data_dir().join("cache")
}

/// Folder for downloaded attachments (images, videos, audio and files).
pub fn media_dir() -> PathBuf {
    root_dir().join("media")
}

/// Folder for cached avatars, banners, server logos and custom emojis.
pub fn images_dir() -> PathBuf {
    root_dir().join("images")
}

/// Copy `src` into `dest` through a hidden temp file, keep the original
/// modified time for the LRU order, then move it into place. A crash or full
/// disk cannot leave a truncated file under the final cache name.
fn copy_into_cache(
    src: &Path,
    dest: &Path,
    file_name: &OsStr,
    modified: Option<SystemTime>,
) -> bool {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = file_name.to_string_lossy();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    if std::fs::copy(src, &tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    if let Some(time) = modified {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            let _ = file.set_modified(time);
        }
    }
    let target = dest.join(file_name);
    if std::fs::rename(&tmp, &target).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Move cache files from an old temp folder into the app data cache. Files
/// already in the new cache win; active `.part`/`.tmp` downloads and files
/// that cannot be moved are left in the old folder. Stale `.part`/`.tmp`
/// leftovers from a crashed download are deleted.
fn migrate_legacy_dir(legacy: &Path, media: &Path, images: &Path) {
    let now = SystemTime::now();
    for (name, dest) in [("media", media), ("images", images)] {
        let old = legacy.join(name);
        let Ok(entries) = std::fs::read_dir(&old) else {
            continue;
        };
        if std::fs::create_dir_all(dest).is_err() {
            continue;
        }
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name() else {
                continue;
            };
            if is_temp_name(&file_name.to_string_lossy()) {
                let stale = meta
                    .modified()
                    .ok()
                    .and_then(|t| now.duration_since(t).ok())
                    .is_some_and(|age| age > STALE_TEMP_AGE);
                if stale {
                    let _ = std::fs::remove_file(&path);
                }
                continue;
            }
            let target = dest.join(file_name);
            if target.exists() {
                // A newer copy is already cached; drop the old duplicate.
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if std::fs::rename(&path, &target).is_ok() {
                continue;
            }
            // Different drive or a locked rename: copy first, then remove the
            // old file only when the copy is safely in place.
            if copy_into_cache(&path, dest, file_name, meta.modified().ok()) {
                let _ = std::fs::remove_file(&path);
            }
        }
        let _ = std::fs::remove_dir(&old);
    }
    let _ = std::fs::remove_dir(legacy);
}

/// Move cache files from the old `%TEMP%\sharkord-rust` folder into the app
/// data cache, so files cached by older builds are kept. Safe to call on every
/// start: it does nothing when the old folder is gone.
pub fn migrate_legacy_temp_cache() {
    migrate_legacy_dir(
        &std::env::temp_dir().join("sharkord-rust"),
        &media_dir(),
        &images_dir(),
    );
}

/// Stable cache key for an image URL. Access tokens rotate, so the query string
/// and fragment are left out.
pub fn image_cache_key(url: &str) -> String {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    let a = fnv1a(clean.as_bytes(), 0xcbf2_9ce4_8422_2325);
    let b = fnv1a(clean.as_bytes(), 0x0000_0100_0000_01b3);
    format!("{a:016x}{b:016x}")
}

fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for b in bytes {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn image_path_in(dir: &Path, url: &str) -> PathBuf {
    dir.join(format!("{}.img", image_cache_key(url)))
}

/// Path of the cached bytes for an image URL.
pub fn image_path(url: &str) -> PathBuf {
    image_path_in(&images_dir(), url)
}

/// True when the bytes have a supported image header and fit the size limits
/// used when decoding. This keeps error pages with HTTP 200 out of the cache.
pub fn is_cacheable_image(bytes: &[u8]) -> bool {
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
    else {
        return false;
    };
    let Ok((w, h)) = reader.into_dimensions() else {
        return false;
    };
    crate::images::image_within_limits(w, h)
}

fn load_image_from(dir: &Path, url: &str) -> Option<Vec<u8>> {
    let path = image_path_in(dir, url);
    let bytes = std::fs::read(&path).ok()?;
    if bytes.is_empty() || !is_cacheable_image(&bytes) {
        // Broken cache entry: remove it so the next fetch can replace it.
        let _ = std::fs::remove_file(&path);
        return None;
    }
    touch(&path);
    Some(bytes)
}

/// Read an image from the disk cache and mark it as recently used. A corrupt
/// or empty cache file is deleted and treated as a miss.
pub fn load_cached_image(url: &str) -> Option<Vec<u8>> {
    load_image_from(&images_dir(), url)
}

fn store_image_in(dir: &Path, url: &str, bytes: &[u8]) {
    if !is_cacheable_image(bytes) {
        return;
    }
    let path = image_path_in(dir, url);
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".to_string());
    let tmp = dir.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    if std::fs::write(&tmp, bytes).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    touch(&path);
    prune(dir, CACHE_LIMIT_BYTES, Some(&path));
}

/// Save an image in the disk cache, replace an old copy, and trim the folder
/// to the size limit. Bytes that are not a valid image are not stored.
pub fn store_image(url: &str, bytes: &[u8]) {
    store_image_in(&images_dir(), url, bytes);
}

/// Remove one image from the disk cache, for example when decoding fails.
pub fn remove_cached_image(url: &str) {
    let _ = std::fs::remove_file(image_path(url));
}

/// Mark a cache file as recently used, so it survives trimming longer.
pub fn touch(path: &Path) {
    if let Ok(file) = std::fs::OpenOptions::new().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Delete the oldest cache files in `dir` until their total size is at most
/// `limit` bytes. `keep` is never deleted. Hidden `.part`/`.tmp` files belong
/// to downloads in progress and are left alone unless they are stale.
pub fn prune(dir: &Path, limit: u64, keep: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let keep_canon = keep.and_then(|k| std::fs::canonicalize(k).ok());
    let now = SystemTime::now();
    struct Item {
        path: PathBuf,
        size: u64,
        modified: SystemTime,
        kept: bool,
    }
    let mut files: Vec<Item> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_temp_name(&name) {
            let stale = meta
                .modified()
                .ok()
                .and_then(|t| now.duration_since(t).ok())
                .is_some_and(|age| age > STALE_TEMP_AGE);
            if stale {
                let _ = std::fs::remove_file(&path);
            }
            continue;
        }
        let kept = is_same_file(&path, keep, keep_canon.as_deref());
        let size = meta.len();
        total = total.saturating_add(size);
        files.push(Item {
            path,
            size,
            modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            kept,
        });
    }
    if total <= limit {
        return;
    }
    files.sort_by_key(|item| item.modified);
    for item in files {
        if total <= limit {
            break;
        }
        if item.kept {
            continue;
        }
        // Another prune (or another app window) may already have removed the
        // file; count that as freed space so this prune does not over-evict.
        match std::fs::remove_file(&item.path) {
            Ok(()) => total = total.saturating_sub(item.size),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                total = total.saturating_sub(item.size)
            }
            Err(_) => {}
        }
    }
}

fn is_same_file(path: &Path, keep: Option<&Path>, keep_canon: Option<&Path>) -> bool {
    if let Some(canon) = keep_canon {
        if let Ok(p) = std::fs::canonicalize(path) {
            return p == canon;
        }
    }
    keep.is_some_and(|k| k == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_key_ignores_access_token_and_follows_the_file_path() {
        let a = image_cache_key("https://chat.example/public/abc.png?accessToken=one&expires=1");
        let b = image_cache_key("https://chat.example/public/abc.png?accessToken=two&expires=2");
        let c = image_cache_key("https://chat.example/public/def.png");
        let d = image_cache_key("https://other.example/public/abc.png");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(a.len(), 32);
        let path = image_path("https://chat.example/public/abc.png?accessToken=one");
        let cache = crate::config::app_data_dir().join("cache");
        assert_eq!(path, cache.join("images").join(format!("{a}.img")));
        assert_eq!(media_dir(), cache.join("media"));
    }

    #[test]
    fn legacy_temp_cache_files_move_into_the_new_cache_folder() {
        let base =
            std::env::temp_dir().join(format!("sharkord-cache-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("legacy");
        let media = base.join("new").join("media");
        let images = base.join("new").join("images");
        std::fs::create_dir_all(legacy.join("media")).unwrap();
        std::fs::create_dir_all(legacy.join("images")).unwrap();
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(legacy.join("media").join("1-a.png"), b"attachment").unwrap();
        std::fs::write(legacy.join("images").join("abc.img"), b"image").unwrap();
        std::fs::write(legacy.join("media").join(".x.part"), b"partial").unwrap();
        let stale = legacy.join("media").join(".stale.tmp");
        std::fs::write(&stale, b"stale").unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        std::fs::write(media.join("2-b.png"), b"newer").unwrap();
        std::fs::write(legacy.join("media").join("2-b.png"), b"old copy").unwrap();

        migrate_legacy_dir(&legacy, &media, &images);

        assert_eq!(
            std::fs::read(media.join("1-a.png")).unwrap().as_slice(),
            b"attachment"
        );
        assert_eq!(
            std::fs::read(images.join("abc.img")).unwrap().as_slice(),
            b"image"
        );
        assert_eq!(
            std::fs::read(media.join("2-b.png")).unwrap().as_slice(),
            b"newer",
            "files already in the new cache must win"
        );
        assert!(!legacy.join("media").join("1-a.png").exists());
        assert!(!legacy.join("media").join("2-b.png").exists());
        assert!(!legacy.join("images").join("abc.img").exists());
        assert!(
            legacy.join("media").join(".x.part").exists(),
            "a download in progress must be left alone"
        );
        assert!(!stale.exists(), "a stale temp file must be removed");
        assert!(
            !legacy.join("images").exists(),
            "an empty old folder must be removed"
        );

        std::fs::remove_file(legacy.join("media").join(".x.part")).unwrap();
        migrate_legacy_dir(&legacy, &media, &images);
        assert!(!legacy.exists(), "the empty old cache folder must be removed");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn copy_fallback_keeps_modified_time_and_leaves_no_temp_file() {
        let base =
            std::env::temp_dir().join(format!("sharkord-cache-copy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dest = base.join("dest");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        let src = src_dir.join("clip.mp4");
        std::fs::write(&src, b"video-bytes").unwrap();
        let old_time = SystemTime::now() - Duration::from_secs(3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(old_time)
            .unwrap();

        let meta = std::fs::metadata(&src).unwrap();
        assert!(copy_into_cache(
            &src,
            &dest,
            src.file_name().unwrap(),
            meta.modified().ok()
        ));

        let target = dest.join("clip.mp4");
        assert_eq!(std::fs::read(&target).unwrap().as_slice(), b"video-bytes");
        let age = SystemTime::now()
            .duration_since(std::fs::metadata(&target).unwrap().modified().unwrap())
            .unwrap();
        assert!(
            age >= Duration::from_secs(3500),
            "the copy must keep the original modified time, age was {age:?}"
        );
        let entries: Vec<_> = std::fs::read_dir(&dest)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(entries.len(), 1, "no hidden temp file may remain: {entries:?}");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn prune_removes_oldest_files_until_under_the_limit() {
        let dir = std::env::temp_dir().join(format!("sharkord-cache-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, size: usize, age_secs: u64| {
            let p = dir.join(name);
            std::fs::write(&p, vec![1u8; size]).unwrap();
            let t = SystemTime::now() - Duration::from_secs(age_secs);
            let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(t).unwrap();
            p
        };
        let old = write("old.bin", 60, 300);
        let mid = write("mid.bin", 60, 200);
        let new = write("new.img", 40, 10);
        let temp = dir.join(".old.bin.123.0.part");
        std::fs::write(&temp, vec![1u8; 500]).unwrap();
        let stale = write(".stale.img.1.0.tmp", 10, 25 * 60 * 60);

        prune(&dir, 100, Some(&new));

        assert!(!old.exists(), "oldest file must be removed");
        assert!(mid.exists(), "60 + 40 bytes fit inside the limit");
        assert!(new.exists(), "the kept file must never be removed");
        assert!(temp.exists(), "a download in progress must be left alone");
        assert!(!stale.exists(), "a stale temp file must be removed");

        prune(&dir, 40, Some(&new));
        assert!(!mid.exists(), "the next oldest file is removed too");
        assert!(new.exists());

        prune(&dir, 30, None);
        assert!(!new.exists(), "without keep the folder is trimmed to the limit");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_and_load_image_round_trip_and_reject_bad_bytes() {
        let dir =
            std::env::temp_dir().join(format!("sharkord-cache-images-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = "https://chat.example/public/avatar.png?accessToken=secret";
        let mut cursor = std::io::Cursor::new(Vec::new());
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .unwrap();
        let png = cursor.into_inner();

        store_image_in(&dir, url, b"<html>error</html>");
        assert!(
            load_image_from(&dir, url).is_none(),
            "non-image bytes must not be cached"
        );

        store_image_in(&dir, url, &png);
        assert_eq!(load_image_from(&dir, url).as_deref(), Some(png.as_slice()));

        let path = image_path_in(&dir, url);
        std::fs::write(&path, b"broken").unwrap();
        assert!(load_image_from(&dir, url).is_none());
        assert!(!path.exists(), "a corrupt cache file must be removed");

        std::fs::write(&path, b"").unwrap();
        assert!(load_image_from(&dir, url).is_none());
        assert!(!path.exists(), "an empty cache file must be removed");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
