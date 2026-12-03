//! Text in an image: PaddleOCR's PP-OCRv6 small models, run in pure Rust by `pure-onnx-ocr`
//! (no ONNX Runtime). The models (about 30 MB) download into the app folder on first use.
//! Blocks; call it off the UI thread.

use std::path::{Path, PathBuf};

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

/// The text in a PNG, one detected line per line, downloading the models first if needed.
pub fn read(dir: &Path, png: &[u8]) -> Result<String, String> {
    fetch(SOURCE, dir, &MODELS)?;
    let engine = pure_onnx_ocr::OcrEngineBuilder::new()
        .det_model_dir(dir.join(DET))
        .rec_model_dir(dir.join(REC))
        .build()
        .map_err(|e| format!("Could not load the OCR model: {e}"))?;
    let lines = engine.run_from_bytes(png).map_err(|e| format!("Could not read the image: {e}"))?;
    Ok(text(lines.iter().map(|l| (l.text.as_str(), l.confidence))))
}

/// Joins the lines worth keeping, in the detector's reading order.
fn text<'a>(lines: impl Iterator<Item = (&'a str, f32)>) -> String {
    lines.filter(|(t, c)| *c >= MIN_CONFIDENCE && !t.trim().is_empty()).map(|(t, _)| t.trim()).collect::<Vec<_>>().join("\n")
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
