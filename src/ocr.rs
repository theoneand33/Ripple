//! Text in an image: PaddleOCR's PP-OCRv6 small models, run in pure Rust by `pure-onnx-ocr`
//! (no ONNX Runtime). The models (about 30 MB) download into the app folder on first use.
//! Blocks; call it off the UI thread.

use std::path::{Path, PathBuf};

use pure_onnx_ocr::{DetLimitType, OcrEngineBuilder};
use sha2::{Digest, Sha256};

/// Where the models come from: PaddlePaddle's own ONNX exports.
const SOURCE: &str = "https://huggingface.co/PaddlePaddle";

/// One model file: its repository, the commit it is pinned to, its name and its SHA-256.
struct File { model: &'static str, revision: &'static str, name: &'static str, sha256: &'static str }

const DET: &str = "PP-OCRv6_small_det_onnx";
const REC: &str = "PP-OCRv6_small_rec_onnx";
const DET_REV: &str = "28fe5895c24fd108c19eb3e8479f4ab385fbfc62";
const REC_REV: &str = "b8f84f0b80c529de40b4fbb3544b84fa7233a513";

/// The detector and the recognizer, each a folder with its graph and its settings.
const MODELS: [File; 4] = [
    File { model: DET, revision: DET_REV, name: "inference.onnx", sha256: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e" },
    File { model: DET, revision: DET_REV, name: "inference.yml", sha256: "193f435274bf9f0b5f71a929bbfbcf148282df7e633b34e7c373e8f44741b516" },
    File { model: REC, revision: REC_REV, name: "inference.onnx", sha256: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634" },
    File { model: REC, revision: REC_REV, name: "inference.yml", sha256: "ab078671bb49f06228eadccd34f1bb501e157f7a047095ffb943ba81512c77d1" },
];

/// Lines read with less confidence than this are icons or noise, not text.
const MIN_CONFIDENCE: f32 = 0.8;

/// The folder the models live in.
pub fn models_dir() -> Option<PathBuf> { crate::paths::app_dir().map(|d| d.join("ocr")) }

/// Whether the models are already on disk, so reading needs no download.
pub fn ready(dir: &Path) -> bool { MODELS.iter().all(|f| dir.join(f.model).join(f.name).is_file()) }

/// A line of text and where it is in its image, as `[x, y, w, h]` in pixels.
#[derive(Clone, PartialEq, Debug)]
pub struct Line { pub text: String, pub rect: [f32; 4] }

/// The text in a PNG, one detected line per line, downloading the models first if needed.
pub fn read(dir: &Path, png: &[u8]) -> Result<String, String> {
    let engine = engine(dir, |b| b)?;
    let lines = engine.run_from_bytes(png).map_err(unread)?;
    Ok(text(lines.iter().map(|l| (l.text.as_str(), l.confidence))))
}

/// The height of the bands a display is read in, and how much of each the next one repeats. The
/// detector weighs its whole picture, so it misses a few lines on an otherwise empty display.
const BAND: u32 = 480;
/// shortcut: a line taller than this can be cut in both bands; read headlines from a smaller copy if that matters.
const OVERLAP: u32 = 120;

/// The lines in each of `images`, with their places, downloading the models first if needed.
pub fn lines(dir: &Path, images: Vec<image::RgbImage>) -> Result<Vec<Vec<Line>>, String> {
    // By default a wide image is shrunk to 960 pixels before text is looked for, which loses a
    // whole display's small print.
    let engine = engine(dir, |b| b.det_limit_type(DetLimitType::Min).det_limit_side_len(64))?;
    images.into_iter().map(|image| {
        let mut lines = Vec::new();
        for top in bands(image.height()) {
            let band = image::imageops::crop_imm(&image, 0, top, image.width(), BAND.min(image.height() - top)).to_image();
            let found = engine.run_from_image(&band.into()).map_err(unread)?;
            join(&mut lines, found.iter().filter_map(line), top, image.height());
        }
        Ok(lines)
    }).collect()
}

/// Where each band of a picture `height` pixels tall starts.
fn bands(height: u32) -> impl Iterator<Item = u32> {
    (0..height).step_by((BAND - OVERLAP) as usize).take_while(move |&top| top == 0 || top + OVERLAP < height)
}

/// Adds the lines `found` in the band at `top` to those of the bands above. One cut by the band's
/// edge has its middle near that edge, and is whole in the next band.
fn join(lines: &mut Vec<Line>, found: impl Iterator<Item = Line>, top: u32, height: u32) {
    // The two readings of a line may put its middle a few pixels apart.
    const SLACK: f32 = 8.0;
    let (half, end) = (OVERLAP as f32 / 2.0, top + BAND);
    let from = if top == 0 { f32::MIN } else { top as f32 + half - SLACK };
    let to = if end >= height { f32::MAX } else { end as f32 - half + SLACK };
    let above = lines.len();
    for mut l in found {
        l.rect[1] += top as f32;
        let (x, y) = (l.rect[0] + l.rect[2] / 2.0, l.rect[1] + l.rect[3] / 2.0);
        let seen = lines[..above].iter().any(|k| (k.rect[0]..k.rect[0] + k.rect[2]).contains(&x) && (k.rect[1]..k.rect[1] + k.rect[3]).contains(&y));
        if (from..to).contains(&y) && !seen { lines.push(l) }
    }
}

/// A line read, if it is worth keeping, boxed upright.
fn line(read: &pure_onnx_ocr::OcrResult) -> Option<Line> {
    let (mut low, mut high) = ([f64::MAX; 2], [f64::MIN; 2]);
    for p in read.bounding_box.exterior().points() {
        low = [low[0].min(p.x()), low[1].min(p.y())];
        high = [high[0].max(p.x()), high[1].max(p.y())];
    }
    Some(Line { text: kept(&read.text, read.confidence)?.into(), rect: [low[0], low[1], high[0] - low[0], high[1] - low[1]].map(|v| v as f32) })
}

fn engine(dir: &Path, options: impl FnOnce(OcrEngineBuilder) -> OcrEngineBuilder) -> Result<pure_onnx_ocr::OcrEngine, String> {
    fetch(SOURCE, dir, &MODELS)?;
    options(OcrEngineBuilder::new().det_model_dir(dir.join(DET)).rec_model_dir(dir.join(REC)))
        .build()
        .map_err(|e| format!("Could not load the OCR model: {e}"))
}

fn unread(e: pure_onnx_ocr::OcrError) -> String { format!("Could not read the image: {e}") }

/// A line's text, if it is worth keeping.
fn kept(text: &str, confidence: f32) -> Option<&str> { Some(text.trim()).filter(|t| confidence >= MIN_CONFIDENCE && !t.is_empty()) }

/// Joins the lines worth keeping, in the detector's reading order.
fn text<'a>(lines: impl Iterator<Item = (&'a str, f32)>) -> String {
    lines.filter_map(|(t, c)| kept(t, c)).collect::<Vec<_>>().join("\n")
}

/// Downloads each of `files` that `dir` lacks from `source`, keeping only bytes that match
/// their checksum.
fn fetch(source: &str, dir: &Path, files: &[File]) -> Result<(), String> {
    // The 20 MB recognizer needs longer than `net::agent`'s 15 s on a slow line.
    let agent: ureq::Agent = crate::net::config().timeout_global(Some(std::time::Duration::from_secs(300))).build().into();
    let failed = |e: &dyn std::fmt::Display| format!("Could not download the OCR model: {e}");
    for f in files {
        let path = dir.join(f.model).join(f.name);
        if path.is_file() { continue }
        let url = format!("{source}/{}/resolve/{}/{}", f.model, f.revision, f.name);
        let mut res = agent.get(&url).call().map_err(|e| failed(&e))?;
        if !res.status().is_success() { return Err(failed(&format!("HTTP {}", res.status().as_u16()))) }
        let bytes = res.body_mut().with_config().limit(100 << 20).read_to_vec().map_err(|e| failed(&e))?;
        let sum: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if sum != f.sha256 { return Err(failed(&format!("{} does not match its checksum", f.name))) }
        std::fs::create_dir_all(path.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;
        // Written under a temporary name, so a cut-off write is never taken as the model.
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two files the test server serves: each body is its own path.
    fn served() -> [File; 2] {
        let sum = |path: &str| -> &'static str { Sha256::digest(path).iter().map(|b| format!("{b:02x}")).collect::<String>().leak() };
        [
            File { model: "det", revision: "r1", name: "a.onnx", sha256: sum("/det/resolve/r1/a.onnx") },
            File { model: "rec", revision: "r2", name: "b.yml", sha256: sum("/rec/resolve/r2/b.yml") },
        ]
    }

    fn body_is_path(r: &crate::testserver::Request) -> crate::testserver::Response {
        crate::testserver::Response { status: 200, headers: vec![], body: r.path.clone() }
    }

    #[test]
    fn noise_and_blank_lines_are_dropped() {
        let lines = [("PR review queue", 1.0), ("白", 0.12), ("", 1.0), (" GitHub ", 0.97), ("十", 0.71)];
        assert_eq!(text(lines.into_iter()), "PR review queue\nGitHub");
    }

    /// What reading a page's lines, each `(top, height)`, band by band gives: a band sees only
    /// the part of a line inside it.
    fn read_in_bands(height: u32, page: &[(f32, f32)]) -> Vec<Line> {
        let mut lines = Vec::new();
        for top in bands(height) {
            let (from, to) = (top as f32, (top + BAND).min(height) as f32);
            let found = page.iter().map(|&(y, h)| (y.max(from), (y + h).min(to))).filter(|(y, end)| y < end)
                .map(|(y, end)| Line { text: String::new(), rect: [10.0, y - from, 300.0, end - y] });
            join(&mut lines, found, top, height);
        }
        lines
    }

    #[test]
    fn a_line_anywhere_down_the_page_is_read_once_and_whole() {
        for height in [30, 480, 481, 600, 1080, 2160] {
            for y in 0..height - 20 {
                let rects: Vec<_> = read_in_bands(height, &[(y as f32, 20.0)]).iter().map(|l| l.rect).collect();
                assert_eq!(rects, [[10.0, y as f32, 300.0, 20.0]], "at {y} of {height}");
            }
        }
    }

    #[test]
    fn close_lines_across_bands_all_stay() {
        let page: Vec<_> = (0..100).map(|i| (i as f32 * 21.0, 18.0)).collect();
        assert_eq!(read_in_bands(2160, &page).len(), 100);
    }

    #[test]
    fn models_download_once_from_their_pinned_revision() {
        let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = hits.clone();
        let base = crate::testserver::serve(move |r| { seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed); body_is_path(r) });
        let dir = std::env::temp_dir().join(format!("ripple-ocr-{}", std::process::id()));
        fetch(&base, &dir, &served()).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("rec/b.yml")).unwrap(), "/rec/resolve/r2/b.yml");
        fetch(&base, &dir, &served()).unwrap();
        assert_eq!(hits.load(std::sync::atomic::Ordering::Relaxed), 2, "files already there are not fetched again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_changed_or_missing_model_is_not_kept() {
        let base = crate::testserver::serve(|r| crate::testserver::Response { body: format!("{} changed", r.path), ..body_is_path(r) });
        let dir = std::env::temp_dir().join(format!("ripple-ocr-changed-{}", std::process::id()));
        assert_eq!(fetch(&base, &dir, &served()), Err("Could not download the OCR model: a.onnx does not match its checksum".into()));
        assert!(!dir.join("det/a.onnx").exists());
        let base = crate::testserver::serve(|_| crate::testserver::Response { status: 404, headers: vec![], body: String::new() });
        assert_eq!(fetch(&base, &dir, &served()), Err("Could not download the OCR model: HTTP 404".into()));
        assert!(!dir.join("det/a.onnx").exists());
    }
}
