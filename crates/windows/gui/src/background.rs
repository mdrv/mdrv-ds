//! Highlighted-game backgrounds. The configured art is cropped to
//! 16:9, resized to 1080p and encoded as AVIF into a cache keyed by
//! the SHA-256 of the source file — editing or replacing an image
//! yields a different hash, so it is processed again, and untouched
//! files hit the cache instantly. Only the highlighted game's
//! background is ever asked for (and therefore decoded for display),
//! and the encode never runs on the UI thread.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The 16:9 box the fullscreen window shows.
const TARGET_W: u32 = 1920;
const TARGET_H: u32 = 1080;

/// Where processed backgrounds are cached
/// (`%LOCALAPPDATA%\mdrv-ds\bg-cache` on Windows,
/// `$XDG_CACHE_HOME/mdrv-ds/bg-cache` elsewhere). The launcher bin also
/// grants this folder as a read root.
pub fn cache_dir() -> PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
                .join("AppData")
                .join("Local")
        });
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
        });
    base.join("mdrv-ds").join("bg-cache")
}

/// SHA-256 of a file, streamed. This is the cache key: a changed file
/// hashes differently and is processed again.
fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        use std::io::Read;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Distinguishes concurrent encodes of one hash: another mdrv-ds
/// process, or two parallel test threads, must not share one scratch
/// file or the second rename finds it already moved.
static PART_SEQ: AtomicU64 = AtomicU64::new(0);

/// Best-effort cleanup of `.part` scratch files no live encode can
/// still be writing: with per-call names a crashed encode would
/// otherwise litter the cache forever. An hour-old part is orphaned
/// (a 1080p encode takes seconds), so removal is safe.
fn sweep_stale_parts(dir: &Path) {
    const STALE: Duration = Duration::from_secs(3600);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().ends_with(".part") {
            continue;
        }
        let fresh = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|m| now.duration_since(m).unwrap_or_default() < STALE);
        if !fresh {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// One finished piece of work: which source it came from and where the
/// processed AVIF landed.
#[derive(Clone, PartialEq)]
pub struct Done {
    pub source: String,
    pub cached: String,
}

/// The job board between the UI and the encode worker. The UI asks for
/// the highlighted game's source; the worker produces its cache file;
/// the UI polls until the answer for the *current* request is in.
#[derive(Clone)]
pub struct Backgrounds {
    /// What the UI currently wants (source path or empty for none).
    want: Arc<Mutex<String>>,
    /// The last finished piece of work.
    done: Arc<Mutex<Option<Done>>>,
}

impl Backgrounds {
    /// Starts the worker thread.
    pub fn spawn() -> Self {
        let bg = Self {
            want: Arc::new(Mutex::new(String::new())),
            done: Arc::new(Mutex::new(None)),
        };
        let worker = bg.clone();
        std::thread::Builder::new()
            .name("mdrv-ds-bg".into())
            .spawn(move || worker.work())
            .expect("spawn the background worker");
        bg
    }

    /// Ask for this game's background (empty = none). Cheap: the work
    /// happens on the worker thread.
    pub fn request(&self, source: String) {
        *self.want.lock().unwrap() = source;
    }

    /// The finished background for the current request, when there is
    /// one — polled from the UI's interval. Work for an earlier
    /// selection is withheld until it matches again.
    pub fn poll(&self) -> Option<Done> {
        let want = self.want.lock().unwrap().clone();
        let done = self.done.lock().unwrap().clone();
        done.filter(|d| d.source == want)
    }

    fn work(&self) {
        let mut last = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(150));
            let want = self.want.lock().unwrap().clone();
            if want == last || want.is_empty() {
                continue;
            }
            match process(&want) {
                Ok(cached) => {
                    *self.done.lock().unwrap() = Some(Done {
                        source: want.clone(),
                        cached,
                    });
                }
                Err(err) => {
                    log::warn!("the background {want} is not processable: {err}");
                }
            }
            // Both paths count as handled: do not spin on a broken file.
            last = want;
        }
    }
}

/// Center-crop to the largest 16:9 box, then scale to the fullscreen
/// box (1080p). Split from [`process`] so tests can inspect the
/// geometry without decoding an AVIF back.
fn transform(img: image::DynamicImage) -> image::DynamicImage {
    let (w, h) = (img.width(), img.height());
    let (cw, ch) = if w * TARGET_H > h * TARGET_W {
        (h * TARGET_W / TARGET_H, h)
    } else {
        (w, w * TARGET_H / TARGET_W)
    };
    img.crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
        .resize_exact(TARGET_W, TARGET_H, image::imageops::FilterType::Lanczos3)
}

/// Crop to the largest centered 16:9 box, resize to 1080p, encode AVIF
/// into the cache; answers the cached path. A hash-matched entry is
/// reused without re-encoding.
fn process(source: &str) -> Result<String, String> {
    let hash = hash_file(Path::new(source)).map_err(|e| e.to_string())?;
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let cached = dir.join(format!("{hash}.avif"));
    // Only a non-empty file counts as a hit: a previous interrupted or
    // failed encode must not shadow the source forever.
    if std::fs::metadata(&cached)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
    {
        return Ok(cached.to_string_lossy().into_owned());
    }
    let img = image::open(source).map_err(|e| e.to_string())?;
    let scaled = transform(img);
    // Encode into a sibling and move into place when complete: a crash
    // mid-encode leaves a .part, never a truncated cache hit. The part
    // is unique per call so a concurrent encode of the same hash moves
    // its own file, not this one.
    sweep_stale_parts(&dir);
    let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let part = dir.join(format!("{hash}.{}-{seq}.avif.part", std::process::id()));
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    use image::ImageEncoder as _;
    // Speed 9: a 1080p encode takes seconds instead of minutes; these
    // are dimmed backgrounds, not gallery prints. (The plain
    // `write_to(ImageFormat::Avif)` path uses the slow default.)
    let encoder = image::codecs::avif::AvifEncoder::new_with_speed_quality(&mut file, 9, 70)
        .with_num_threads(std::thread::available_parallelism().ok().map(|n| n.get()));
    let rgba = scaled.to_rgba8();
    encoder
        .write_image(
            rgba.as_raw(),
            TARGET_W,
            TARGET_H,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
    drop(file);
    let _ = std::fs::remove_file(&cached);
    std::fs::rename(&part, &cached).map_err(|e| e.to_string())?;
    Ok(cached.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 320x180 red PNG on disk; answers its path.
    fn red_png(dir: &Path, name: &str) -> PathBuf {
        let img = image::RgbaImage::from_fn(320, 180, |_, _| image::Rgba([200, 30, 30, 255]));
        let path = dir.join(name);
        img.save(&path).unwrap();
        path
    }

    #[test]
    fn a_changed_file_hashes_differently() {
        let dir = std::env::temp_dir().join("mdrv-ds-bg-hash");
        std::fs::create_dir_all(&dir).unwrap();
        let path = red_png(&dir, "a.png");
        let first = hash_file(&path).unwrap();
        let img = image::RgbaImage::from_fn(320, 180, |_, _| image::Rgba([30, 30, 200, 255]));
        img.save(&path).unwrap();
        let second = hash_file(&path).unwrap();
        assert_ne!(first, second);
        assert_eq!(second, hash_file(&path).unwrap()); // stable
    }

    #[test]
    fn a_source_is_processed_once_then_cache_hit() {
        let dir = std::env::temp_dir().join("mdrv-ds-bg-process");
        std::fs::create_dir_all(&dir).unwrap();
        let src = red_png(&dir, "red.png");
        let first = process(src.to_str().unwrap()).unwrap();
        assert!(first.ends_with(".avif"));
        let cached = Path::new(&first);
        assert!(cached.exists());
        // The entry is named after the source's hash.
        let hash = hash_file(&src).unwrap();
        assert_eq!(
            cached.file_name().unwrap(),
            std::ffi::OsString::from(format!("{hash}.avif"))
        );
        // Second call hits the cache (same answer, cheap).
        let second = process(src.to_str().unwrap()).unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn the_transform_lands_on_1080p_from_any_aspect() {
        let wide = image::RgbaImage::from_fn(640, 200, |_, _| image::Rgba([1, 2, 3, 255]));
        let tall = image::RgbaImage::from_fn(200, 640, |_, _| image::Rgba([1, 2, 3, 255]));
        for source in [wide, tall] {
            let out = transform(image::DynamicImage::ImageRgba8(source));
            assert_eq!((out.width(), out.height()), (TARGET_W, TARGET_H));
        }
    }

    #[test]
    fn the_cached_file_is_an_avif_stream() {
        let dir = std::env::temp_dir().join("mdrv-ds-bg-stream");
        std::fs::create_dir_all(&dir).unwrap();
        let src = red_png(&dir, "red.png");
        let cached = process(src.to_str().unwrap()).unwrap();
        let bytes = std::fs::read(&cached).unwrap();
        // An ISO-BMFF box: length, then the `ftyp` brand, whose major
        // brand identifies AVIF. (Decoding needs nsh's image stack, not
        // this crate's encode-only avif feature.)
        assert!(bytes.len() > 12);
        assert_eq!(&bytes[4..8], b"ftyp");
        let brand = &bytes[8..12];
        assert!(
            brand == b"avif" || brand == b"mif1",
            "unexpected major brand {brand:?}"
        );
    }

    #[test]
    fn a_broken_source_fails_cleanly() {
        let dir = std::env::temp_dir().join("mdrv-ds-bg-broken");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("junk.png");
        std::fs::write(&path, b"not an image").unwrap();
        assert!(process(path.to_str().unwrap()).is_err());
    }
}
