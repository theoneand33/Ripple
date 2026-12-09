//! File conversion for the Shelf: images in Rust, audio and video through the user's own `ffmpeg`.
//! Blocks; call it off the UI thread.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use image::codecs::{jpeg::JpegEncoder, png::PngEncoder, tiff::TiffEncoder, webp::WebPEncoder};
use image::{DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits};

use crate::system;

/// A format a file can be converted to.
pub struct Format {
    pub label: &'static str,
    /// The extensions its files have; a converted file gets the first.
    exts: &'static [&'static str],
    encoder: Encoder,
}

enum Encoder {
    Png,
    Jpeg,
    WebP,
    Tiff,
    /// Sound alone, and ffmpeg's arguments for its codec.
    Audio(&'static [&'static str]),
    /// ffmpeg's arguments between the input and the output.
    Video(&'static [&'static str]),
}

impl Format {
    pub fn ext(&self) -> &'static str { self.exts[0] }
}

static MP3: Format = Format { label: "MP3", exts: &["mp3"], encoder: Encoder::Audio(&["-c:a", "libmp3lame", "-q:a", "2"]) };

static IMAGE: [&Format; 4] = [
    &Format { label: "PNG", exts: &["png"], encoder: Encoder::Png },
    &Format { label: "JPEG", exts: &["jpg", "jpeg"], encoder: Encoder::Jpeg },
    &Format { label: "WebP (lossless)", exts: &["webp"], encoder: Encoder::WebP },
    &Format { label: "TIFF", exts: &["tiff", "tif"], encoder: Encoder::Tiff },
];

static AUDIO: [&Format; 4] = [
    &MP3,
    &Format { label: "M4A", exts: &["m4a"], encoder: Encoder::Audio(&["-c:a", "aac", "-b:a", "192k"]) },
    &Format { label: "WAV", exts: &["wav"], encoder: Encoder::Audio(&[]) },
    &Format { label: "FLAC", exts: &["flac"], encoder: Encoder::Audio(&[]) },
];

static VIDEO: [&Format; 4] = [
    // H.264 in 4:2:0, which every player reads, needs even sides.
    &Format { label: "MP4", exts: &["mp4"], encoder: Encoder::Video(&["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "h264", "-pix_fmt", "yuv420p", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:a", "aac", "-movflags", "+faststart"]) },
    // Opus refuses other layouts, such as the 5.1(side) of a film's AC-3.
    &Format { label: "WebM", exts: &["webm"], encoder: Encoder::Video(&["-map", "0:v:0", "-map", "0:a:0?", "-c:v", "libvpx-vp9", "-crf", "32", "-b:v", "0", "-row-mt", "1", "-cpu-used", "4", "-c:a", "libopus", "-af", "aformat=channel_layouts=7.1|5.1|stereo|mono"]) },
    // A palette per frame: one for the whole video would hold every frame in memory.
    &Format { label: "GIF", exts: &["gif"], encoder: Encoder::Video(&["-map", "0:v:0", "-vf", "fps=15,scale=min(640\\,iw):-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=new=1"]) },
    &MP3,
];

/// The formats `path` can be converted to, by its extension: none for a file Ripple can't convert.
pub fn targets(path: &Path) -> impl Iterator<Item = &'static Format> {
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let formats: &[&Format] = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "ico" => &IMAGE,
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "oga" | "opus" | "wma" | "aiff" | "aif" => &AUDIO,
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" => &VIDEO,
        _ => &[],
    };
    formats.iter().copied().filter(move |f| !f.exts.contains(&ext.as_str()))
}

/// The formats every one of `paths` can be converted to.
pub fn common_targets(paths: &[PathBuf]) -> Vec<&'static Format> {
    let Some((first, rest)) = paths.split_first() else { return Vec::new() };
    targets(first).filter(|f| rest.iter().all(|p| targets(p).any(|t| std::ptr::eq(t, *f)))).collect()
}

/// Converts `src` into `out`, writing over it. `out` has the format's extension.
pub fn convert(src: &Path, format: &Format, out: &Path) -> io::Result<()> {
    match format.encoder {
        // Ogg files keep their tags on the audio stream, not the file: both are read.
        Encoder::Audio(args) => ffmpeg(src, &[&["-map", "0:a:0", "-map_metadata", "0", "-map_metadata:g", "0:s:a:0"], args].concat(), out, "sound"),
        Encoder::Video(args) => ffmpeg(src, args, out, "picture"),
        _ => image(src, &format.encoder, out).map_err(io::Error::other),
    }
}

/// An animation gives its first frame.
fn image(src: &Path, encoder: &Encoder, out: &Path) -> image::ImageResult<()> {
    // By content: a wrong extension still opens.
    let mut decoder = ImageReader::new(BufReader::new(File::open(src)?)).with_guessed_format()?.into_decoder()?;
    // `from_decoder` allocates whatever size the header claims, and a failed allocation ends Ripple.
    Limits::default().reserve(decoder.total_bytes())?;
    let icc = decoder.icc_profile()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    // Only the pixels are written, so a photo's rotation goes into them.
    img.apply_orientation(orientation);
    let mut w = BufWriter::new(File::create(out)?);
    match encoder {
        Encoder::Png => encode(&img, PngEncoder::new(&mut w), icc),
        Encoder::Jpeg => encode(&on_white(img), JpegEncoder::new_with_quality(&mut w, 90), icc),
        Encoder::WebP => encode(&img, WebPEncoder::new_lossless(&mut w), icc),
        Encoder::Tiff => {
            // TIFF's encoder has no grey with alpha.
            let img = match img {
                DynamicImage::ImageLumaA8(_) => img.to_rgba8().into(),
                DynamicImage::ImageLumaA16(_) => img.to_rgba16().into(),
                img => img,
            };
            encode(&img, TiffEncoder::new(&mut w), icc)
        }
        Encoder::Audio(_) | Encoder::Video(_) => unreachable!("convert() runs ffmpeg"),
    }?;
    Ok(w.flush()?)
}

/// Writes `img` with its colour profile, unless the profile is for other channels than it now has
/// (a CMYK photo decodes to RGB).
pub fn encode(img: &DynamicImage, mut encoder: impl ImageEncoder, icc: Option<Vec<u8>>) -> image::ImageResult<()> {
    let space: &[u8] = if img.color().has_color() { b"RGB " } else { b"GRAY" };
    if let Some(icc) = icc.filter(|p| p.get(16..20) == Some(space)) {
        encoder.set_icc_profile(icc).map_err(image::ImageError::Unsupported)?;
    }
    img.write_with_encoder(encoder)
}

/// JPEG has no transparency: what shows through is white, not whatever colour the clear pixels hold.
fn on_white(img: DynamicImage) -> DynamicImage {
    if !img.color().has_alpha() { return img }
    let mut rgba = img.to_rgba8();
    for image::Rgba([r, g, b, a]) in rgba.pixels_mut() {
        for c in [r, g, b] { *c = ((*c as u32 * *a as u32 + 255 * (255 - *a as u32) + 127) / 255) as u8 }
        *a = 255;
    }
    DynamicImage::ImageRgba8(rgba).to_rgb8().into()
}

/// Where `ffmpeg` may be. An app opened from Finder doesn't have the Homebrew or MacPorts folders on its PATH.
const FFMPEG: &[&str] = if cfg!(target_os = "macos") { &["ffmpeg", "/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/opt/local/bin/ffmpeg"] } else { &["ffmpeg"] };

/// `needs` names the track `args` can't do without.
fn ffmpeg(src: &Path, args: &[&str], out: &Path, needs: &str) -> io::Result<()> {
    // `file:` keeps a name with a colon from being read as a protocol.
    let url = |p: &Path| { let mut u = std::ffi::OsString::from("file:"); u.push(p); u };
    let run = |program: &&str| system::command(program).args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(url(src)).args(args).arg(url(out))
        .stdin(Stdio::null()).output();
    let done = FFMPEG.iter().map(run).find(|r| !matches!(r, Err(e) if e.kind() == io::ErrorKind::NotFound))
        .unwrap_or_else(|| Err(io::Error::new(io::ErrorKind::NotFound, "Install ffmpeg to convert audio and video")))?;
    if done.status.success() { return Ok(()) }
    let log = String::from_utf8_lossy(&done.stderr);
    if log.contains("matches no streams") { return Err(io::Error::other(format!("The file has no {needs} to convert"))) }
    // The first line is the cause; the rest follow from it.
    Err(io::Error::other(format!("ffmpeg: {}", log.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it failed"))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(src: &str, label: &str) -> &'static Format {
        targets(Path::new(src)).find(|f| f.label.starts_with(label)).unwrap()
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ripple-convert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_converts_to_the_other_formats_of_its_kind() {
        let labels = |p: &str| targets(Path::new(p)).map(|f| f.label).collect::<Vec<_>>();
        assert_eq!(labels("/a/Photo.JPEG"), ["PNG", "WebP (lossless)", "TIFF"]);
        assert_eq!(labels("/a/song.flac"), ["MP3", "M4A", "WAV"]);
        assert_eq!(labels("/a/clip.mov"), ["MP4", "WebM", "GIF", "MP3"]);
        assert!(labels("/a/notes.txt").is_empty() && labels("/a/png").is_empty());
    }

    #[test]
    fn images_convert_to_every_format() {
        let dir = dir("images");
        let clear = image::Rgba([255, 0, 0, 0]);
        let sources: [(&str, DynamicImage); 3] = [
            ("rgba.png", image::RgbaImage::from_pixel(3, 2, clear).into()),
            ("grey.png", image::GrayAlphaImage::from_pixel(3, 2, image::LumaA([9, 0])).into()),
            ("deep.png", image::ImageBuffer::from_pixel(3, 2, image::Rgba([65535u16, 0, 0, 0])).into()),
        ];
        for (name, img) in sources {
            let src = dir.join(name);
            img.save(&src).unwrap();
            for format in IMAGE {
                let out = dir.join(format!("out.{}", format.ext()));
                convert(&src, format, &out).unwrap_or_else(|e| panic!("{name} to {}: {e}", format.label));
                let got = ImageReader::open(&out).unwrap().decode().unwrap();
                assert_eq!((got.width(), got.height()), (3, 2));
                let alpha = got.to_rgba8().get_pixel(0, 0).0;
                if format.label == "JPEG" { assert!(alpha.iter().all(|c| *c >= 250), "clear turns white: {alpha:?}") } else { assert_eq!(alpha[3], 0, "{name} to {} keeps alpha", format.label) }
            }
        }
        std::fs::write(dir.join("bad.png"), "not an image").unwrap();
        assert!(convert(&dir.join("bad.png"), to("bad.png", "JPEG"), &dir.join("bad.jpg")).is_err());
        // A header that claims 30000 × 30000 pixels is refused before they are allocated.
        let huge = dir.join("huge.bmp");
        image::RgbImage::new(1, 1).save(&huge).unwrap();
        let mut bytes = std::fs::read(&huge).unwrap();
        bytes[18..22].copy_from_slice(&30000u32.to_le_bytes());
        bytes[22..26].copy_from_slice(&30000u32.to_le_bytes());
        std::fs::write(&huge, bytes).unwrap();
        let e = convert(&huge, to("huge.bmp", "PNG"), &dir.join("huge.png")).unwrap_err().to_string();
        assert!(e.to_lowercase().contains("limit"), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_photo_keeps_its_rotation_and_colour_profile() {
        let dir = dir("photo");
        let mut icc = vec![0; 128];
        icc[16..20].copy_from_slice(b"RGB ");
        // EXIF with one entry: orientation 6, turn 90° clockwise to view.
        let exif = [b"II*\0\x08\0\0\0\x01\0".as_slice(), &[0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0], &[0; 4]].concat();
        let mut encoder = JpegEncoder::new(File::create(dir.join("a.jpg")).unwrap());
        encoder.set_icc_profile(icc.clone()).unwrap();
        encoder.set_exif_metadata(exif).unwrap();
        // `image` reads a TIFF's profile only when it is small beside the pixels, as in any real photo.
        DynamicImage::new_rgb8(64, 32).write_with_encoder(encoder).unwrap();

        for format in IMAGE {
            let out = dir.join(format!("out.{}", format.ext()));
            convert(&dir.join("a.jpg"), format, &out).unwrap();
            let mut got = ImageReader::open(&out).unwrap().into_decoder().unwrap();
            assert_eq!(got.dimensions(), (32, 64), "{}", format.label);
            assert_eq!(got.icc_profile().unwrap().as_ref(), Some(&icc), "{}", format.label);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs ffmpeg: `cargo test -- --ignored media_converts`.
    #[test]
    #[ignore = "needs ffmpeg"]
    fn media_converts_to_every_format() {
        let dir = dir("media");
        // Odd sides, a film's surround sound, and a name ffmpeg could read as a protocol.
        let name = if cfg!(windows) { "a b.mkv" } else { "a: b.mkv" };
        let src = dir.join(name);
        let made = system::command("ffmpeg").args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc=d=1:s=161x91", "-f", "lavfi", "-i", "sine=d=1,aformat=channel_layouts=5.1(side)", "-c:v", "ffv1", "-c:a", "ac3"]).arg(&src).status().unwrap();
        assert!(made.success());
        for format in VIDEO.into_iter().chain(AUDIO) {
            let out = dir.join(format!("out.{}", format.ext()));
            convert(&src, format, &out).unwrap_or_else(|e| panic!("{}: {e}", format.label));
            assert!(out.metadata().unwrap().len() > 0, "{}", format.label);
        }
        let opus = dir.join("song.opus");
        assert!(system::command("ffmpeg").args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=d=1", "-metadata", "title=Ripple song"]).arg(&opus).status().unwrap().success());
        convert(&opus, &MP3, &dir.join("song.mp3")).unwrap();
        let tags = system::output("ffprobe", &["-v", "error", "-show_entries", "format_tags=title", "-of", "csv=p=0", dir.join("song.mp3").to_str().unwrap()]);
        assert_eq!(tags.as_deref(), Some("Ripple song"));
        // No sound at all is fine for a video, and said plainly for an MP3.
        let silent = dir.join("silent.mkv");
        assert!(system::command("ffmpeg").args(["-loglevel", "error", "-f", "lavfi", "-i", "testsrc=d=1:s=160x90"]).arg(&silent).status().unwrap().success());
        for format in &VIDEO[..3] { convert(&silent, format, &dir.join(format!("silent.{}", format.ext()))).unwrap_or_else(|e| panic!("silent {}: {e}", format.label)) }
        assert_eq!(convert(&silent, &MP3, &dir.join("silent.mp3")).unwrap_err().to_string(), "The file has no sound to convert");
        assert_eq!(convert(&opus, VIDEO[0], &dir.join("song.mp4")).unwrap_err().to_string(), "The file has no picture to convert");
        std::fs::write(dir.join("bad.mp4"), "not a video").unwrap();
        assert!(convert(&dir.join("bad.mp4"), &MP3, &dir.join("bad.mp3")).unwrap_err().to_string().starts_with("ffmpeg: "));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
