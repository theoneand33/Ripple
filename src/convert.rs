//! File conversion for the Shelf: images in Rust, and the rest through programs the user has: audio,
//! video and HEIC photos through `ffmpeg`, documents through LibreOffice. Blocks; call it off the UI thread.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use image::codecs::{gif::GifDecoder, jpeg::JpegEncoder, png::{PngDecoder, PngEncoder}, tiff::TiffEncoder, webp::{WebPDecoder, WebPEncoder}};
use image::metadata::{LoopCount, Orientation};
use image::{AnimationDecoder, DynamicImage, Frames, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits, RgbaImage};

use crate::system;

/// A format a file can be converted to.
pub struct Format {
    pub label: &'static str,
    /// The extensions its files have; a converted file gets the first.
    exts: &'static [&'static str],
    encoder: Encoder,
}

enum Encoder {
    Resize(u32),
    SmallerJpeg,
    SmallerWebP,
    Png,
    Jpeg,
    WebP,
    Tiff,
    /// Sound alone, and ffmpeg's arguments for its codec.
    Audio(&'static [&'static str]),
    /// ffmpeg's arguments between the input and the output.
    Video(&'static [&'static str]),
    /// A document's pages, through LibreOffice.
    Pdf,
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

/// A mixed selection can have no common target format and still be all images.
pub fn image_actions(paths: &[PathBuf]) -> &'static [&'static Format] {
    static ACTIONS: [&Format; 4] = [
        &Format { label: "Resize to 50% (PNG)", exts: &["png"], encoder: Encoder::Resize(50) },
        &Format { label: "Resize to 25% (PNG)", exts: &["png"], encoder: Encoder::Resize(25) },
        &Format { label: "Compress to JPEG (Q75)", exts: &["jpg"], encoder: Encoder::SmallerJpeg },
        &Format { label: "Compress to WebP (lossless)", exts: &["webp"], encoder: Encoder::SmallerWebP },
    ];
    if !paths.is_empty() && paths.iter().all(|p| is_image(&extension(p))) { &ACTIONS } else { &[] }
}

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

static DOCUMENT: [&Format; 1] = [&Format { label: "PDF", exts: &["pdf"], encoder: Encoder::Pdf }];

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn is_image(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "ico" | "heic" | "heif" | "hif")
}

/// The formats `path` can be converted to, by its extension: none for a file Ripple can't convert.
pub fn targets(path: &Path) -> impl Iterator<Item = &'static Format> {
    let ext = extension(path);
    let formats: &[&Format] = match ext.as_str() {
        ext if is_image(ext) => &IMAGE,
        "mp3" | "m4a" | "aac" | "wav" | "flac" | "ogg" | "oga" | "opus" | "wma" | "aiff" | "aif" => &AUDIO,
        "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "flv" | "mpg" | "mpeg" => &VIDEO,
        "docx" | "odt" | "xlsx" | "pptx" => &DOCUMENT,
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
        Encoder::Pdf => libreoffice(src, out),
        // By content: iPhone photos also turn up as HEIC named .jpg, and the other way round.
        _ => match heic_header(src)? {
            Some(header) => {
                let dir = Scratch::new()?;
                let png = dir.0.join("image.png");
                heic(src, &header, &png)?;
                image(&png, &format.encoder, out)
            }
            None => image(src, &format.encoder, out),
        }.map_err(io::Error::other),
    }?;
    if matches!(format.encoder, Encoder::SmallerJpeg | Encoder::SmallerWebP) && out.metadata()?.len() >= src.metadata()?.len() {
        return Err(io::Error::other("No size saving with this format"));
    }
    Ok(())
}

fn resize(img: DynamicImage, encoder: &Encoder) -> DynamicImage {
    let Encoder::Resize(percent) = encoder else { return img };
    let scale = |n: u32| ((n as u64 * *percent as u64 + 50) / 100).max(1) as u32;
    img.resize_exact(scale(img.width()), scale(img.height()), image::imageops::FilterType::Lanczos3)
}

/// An animation keeps its frames in PNG and WebP, and gives its first one to the rest.
fn image(src: &Path, encoder: &Encoder, out: &Path) -> image::ImageResult<()> {
    // By content: a wrong extension still opens.
    let mut decoder = ImageReader::new(BufReader::new(File::open(src)?)).with_guessed_format()?.into_decoder()?;
    // `from_decoder` allocates whatever size the header claims, and a failed allocation ends Ripple.
    Limits::default().reserve(decoder.total_bytes())?;
    let icc = decoder.icc_profile()?;
    let orientation = decoder.orientation()?;
    if matches!(encoder, Encoder::Png | Encoder::WebP | Encoder::Resize(_) | Encoder::SmallerWebP) && animate(src, encoder, orientation, icc.as_deref(), out)? { return Ok(()) }
    if matches!(encoder, Encoder::SmallerJpeg) && frames(src)?.is_some_and(|(mut frames, _)| frames.nth(1).is_some()) {
        return Err(io::Error::other("Use WebP to keep the animation").into());
    }
    let mut img = DynamicImage::from_decoder(decoder)?;
    // Only the pixels are written, so a photo's rotation goes into them.
    img.apply_orientation(orientation);
    let img = resize(img, encoder);
    let mut w = BufWriter::new(File::create(out)?);
    match encoder {
        Encoder::Png | Encoder::Resize(_) => encode(&img, PngEncoder::new(&mut w), icc),
        Encoder::Jpeg | Encoder::SmallerJpeg => encode(&on_white(img), JpegEncoder::new_with_quality(&mut w, if matches!(encoder, Encoder::SmallerJpeg) { 75 } else { 90 }), icc),
        Encoder::WebP | Encoder::SmallerWebP => encode(&img, WebPEncoder::new_lossless(&mut w), icc),
        Encoder::Tiff => {
            // TIFF's encoder has no grey with alpha.
            let img = match img {
                DynamicImage::ImageLumaA8(_) => img.to_rgba8().into(),
                DynamicImage::ImageLumaA16(_) => img.to_rgba16().into(),
                img => img,
            };
            encode(&img, TiffEncoder::new(&mut w), icc)
        }
        Encoder::Audio(_) | Encoder::Video(_) | Encoder::Pdf => unreachable!("convert() runs another program"),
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

/// The frames of an animated image, each a whole picture, and how often they play (0: without end).
/// None for a still one.
fn frames(src: &Path) -> image::ImageResult<Option<(Frames<'static>, u32)>> {
    fn of(decoder: impl AnimationDecoder<'static>) -> Option<(Frames<'static>, u32)> {
        let plays = match decoder.loop_count() { LoopCount::Infinite => 0, LoopCount::Finite(n) => n.get() };
        Some((decoder.into_frames(), plays))
    }
    let reader = ImageReader::new(BufReader::new(File::open(src)?)).with_guessed_format()?;
    Ok(match reader.format() {
        Some(ImageFormat::Gif) => of(GifDecoder::new(reader.into_inner())?),
        Some(ImageFormat::WebP) => Some(WebPDecoder::new(reader.into_inner())?).filter(WebPDecoder::has_animation).and_then(of),
        Some(ImageFormat::Png) => { let png = PngDecoder::new(reader.into_inner())?; if png.is_apng()? { of(png.apng()?) } else { None } }
        _ => None,
    })
}

/// Writes every frame of `src` as PNG (APNG) or WebP; false, with nothing written, when it doesn't move.
fn animate(src: &Path, encoder: &Encoder, orientation: Orientation, icc: Option<&[u8]>, out: &Path) -> image::ImageResult<bool> {
    let Some((all, plays)) = frames(src)? else { return Ok(false) };
    // APNG says how many frames follow before the first. A damaged frame ends the animation, as in a browser.
    let count = all.take_while(Result::is_ok).count() as u32;
    let Some((all, _)) = frames(src)?.filter(|_| count > 1) else { return Ok(false) };
    // Every frame is written as RGB.
    let icc = icc.filter(|p| p.get(16..20) == Some(b"RGB "));
    let mut steps = steps(all, orientation, encoder).peekable();
    let Some(size) = steps.peek().map(|s| s.pixels.dimensions()) else { return Ok(false) };
    let w = BufWriter::new(File::create(out)?);
    match encoder {
        Encoder::WebP | Encoder::SmallerWebP => write_webp(w, size, plays, icc, steps)?,
        _ => write_apng(w, size, (count, plays), icc, steps).map_err(io::Error::other)?,
    }
    Ok(true)
}

/// A frame as what it changes: pixels that replace those at (x, y) for `ms` milliseconds.
struct Step { x: u32, y: u32, pixels: RgbaImage, ms: u32 }

/// The first step is the whole picture.
fn steps(frames: Frames<'static>, orientation: Orientation, encoder: &Encoder) -> impl Iterator<Item = Step> {
    let mut last: Option<RgbaImage> = None;
    frames.map_while(Result::ok).map(move |frame| {
        let ms = std::time::Duration::from(frame.delay()).as_millis() as u32;
        let mut img = DynamicImage::from(frame.into_buffer());
        img.apply_orientation(orientation);
        let img = resize(img, encoder).into_rgba8();
        let (x, y, w, h) = last.as_ref().map_or((0, 0, img.width(), img.height()), |last| changed(last, &img));
        let pixels = image::imageops::crop_imm(&img, x, y, w, h).to_image();
        last = Some(img);
        Step { x, y, pixels, ms }
    })
}

/// The box (x, y, width, height) around every pixel that differs, or one pixel when none does. Its
/// corner is even, as WebP stores half of it.
fn changed(a: &RgbaImage, b: &RgbaImage) -> (u32, u32, u32, u32) {
    let differ = a.enumerate_pixels().zip(b.pixels()).filter(|((_, _, p), q)| p != q).map(|((x, y, _), _)| (x, y));
    let found = differ.fold(None, |found, (x, y)| { let (l, t, r, b) = found.unwrap_or((x, y, x, y)); Some((x.min(l), y.min(t), x.max(r), y.max(b))) });
    let (l, t, r, b) = found.unwrap_or_default();
    let (l, t) = (l & !1, t & !1);
    (l, t, r - l + 1, b - t + 1)
}

fn write_apng(w: impl Write, (width, height): (u32, u32), (count, plays): (u32, u32), icc: Option<&[u8]>, steps: impl Iterator<Item = Step>) -> Result<(), png::EncodingError> {
    let mut info = png::Info::with_size(width, height);
    (info.color_type, info.bit_depth, info.icc_profile) = (png::ColorType::Rgba, png::BitDepth::Eight, icc.map(Into::into));
    let mut encoder = png::Encoder::with_info(w, info)?;
    encoder.set_animated(count, plays)?;
    let mut writer = encoder.write_header()?;
    for step in steps {
        writer.reset_frame_position()?;
        writer.set_frame_dimension(step.pixels.width(), step.pixels.height())?;
        writer.set_frame_position(step.x, step.y)?;
        writer.set_frame_delay(step.ms.min(u16::MAX.into()) as u16, 1000)?;
        writer.set_blend_op(png::BlendOp::Source)?;
        writer.write_image_data(&step.pixels)?;
    }
    writer.finish()
}

/// `image` writes only still WebP, so each step is one, put in the container's animation chunks.
fn write_webp(mut w: impl Write + Seek, (width, height): (u32, u32), plays: u32, icc: Option<&[u8]>, steps: impl Iterator<Item = Step>) -> image::ImageResult<()> {
    fn chunk(w: &mut impl Write, name: &[u8; 4], parts: &[&[u8]]) -> io::Result<()> {
        let len: usize = parts.iter().map(|p| p.len()).sum();
        w.write_all(name)?;
        w.write_all(&u32::try_from(len).map_err(io::Error::other)?.to_le_bytes())?;
        for part in parts { w.write_all(part)? }
        // Chunks start on even offsets.
        w.write_all(&[0][..len % 2])
    }
    let u24 = |n: u32| { let [a, b, c, _] = n.min(0xFF_FFFF).to_le_bytes(); [a, b, c] };
    // The size is filled in at the end.
    w.write_all(b"RIFF\0\0\0\0WEBP")?;
    let (moves, alpha, profile) = (0x02, 0x10, if icc.is_some() { 0x20 } else { 0 });
    chunk(&mut w, b"VP8X", &[&[moves | alpha | profile, 0, 0, 0], &u24(width - 1), &u24(height - 1)])?;
    if let Some(icc) = icc { chunk(&mut w, b"ICCP", &[icc])? }
    chunk(&mut w, b"ANIM", &[&[0; 4], &(plays.min(u16::MAX.into()) as u16).to_le_bytes()])?;
    for step in steps {
        let mut still = Vec::new();
        step.pixels.write_with_encoder(WebPEncoder::new_lossless(&mut still))?;
        let (width, height) = step.pixels.dimensions();
        // 2: the pixels replace the ones below instead of blending. The still's own RIFF header is left out.
        chunk(&mut w, b"ANMF", &[&u24(step.x / 2), &u24(step.y / 2), &u24(width - 1), &u24(height - 1), &u24(step.ms), &[2], &still[12..]])?;
    }
    let size = u32::try_from(w.stream_position()? - 8).map_err(io::Error::other)?;
    w.seek(SeekFrom::Start(4))?;
    w.write_all(&size.to_le_bytes())?;
    Ok(w.flush()?)
}

/// What a HEIC file says of its pictures.
#[derive(Debug, PartialEq)]
struct Heic {
    /// Width and height of the largest; thumbnails and depth maps are smaller.
    size: (u32, u32),
    /// It is stored as tiles, as phones do.
    tiled: bool,
}

/// None for a file that isn't HEIC. One whose header claims a huge size is refused here.
fn heic_header(src: &Path) -> io::Result<Option<Heic>> {
    let mut file = File::open(src)?;
    let mut meta = Vec::new();
    for first in [true, false, false, false] {
        let mut head = [0; 8];
        if file.read_exact(&mut head).is_err() { if first { return Ok(None) } else { break } }
        let (len, name) = (u32::from_be_bytes([head[0], head[1], head[2], head[3]]), &head[4..]);
        if first && name != b"ftyp" { return Ok(None) }
        let body = i64::from(len) - 8;
        if name == b"meta" { file.take(body.clamp(0, 16 << 20) as u64).read_to_end(&mut meta)?; break }
        if body < 0 { break }
        file.seek(SeekFrom::Current(body))?;
    }
    let after = |name: &'static [u8; 4]| meta.windows(4).enumerate().filter(move |(_, w)| w == name).map(|(i, _)| &meta[i + 4..]);
    // An item's entry: version and flags, its id (4 bytes from version 3), a protection index, its type.
    let tiled = after(b"infe").any(|e| e.get(if e.first() == Some(&3) { 10..14 } else { 8..12 }) == Some(b"grid"));
    let number = |e: &[u8], at| e.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let size = after(b"ispe").filter_map(|e| number(e, 4).zip(number(e, 8))).max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
        .ok_or_else(|| io::Error::other("The HEIC file is damaged"))?;
    // The limit other images have, at the 8 bytes a pixel of a deep one takes.
    Limits::default().reserve((u64::from(size.0) * u64::from(size.1)).saturating_mul(8)).map_err(io::Error::other)?;
    Ok(Some(Heic { size, tiled }))
}

/// Decodes a HEIC photo to `png`, turned the way it is viewed.
#[cfg(target_os = "macos")]
fn heic(src: &Path, _: &Heic, png: &Path) -> io::Result<()> {
    // Part of macOS.
    let done = run(&["/usr/bin/sips"], "sips is missing", |c| c.args(["-s", "format", "png"]).arg(src).arg("--out").arg(png))?;
    if done.status.success() && png.exists() { return Ok(()) }
    Err(failed("sips", &done.stderr))
}

/// Decodes a HEIC photo to `png`, turned the way it is viewed. ffmpeg joins a photo's tiles from 8.1
/// on and some builds have no HEVC, so libheif's own tool is tried after it.
#[cfg(not(target_os = "macos"))]
fn heic(src: &Path, header: &Heic, png: &Path) -> io::Result<()> {
    let e = match ffmpeg(src, &["-frames:v", "1"], png, "picture") {
        // An older ffmpeg gives one tile.
        Ok(()) if header.tiled && !same_sides(image::image_dimensions(png).map_err(io::Error::other)?, header.size) => io::Error::other("This photo needs ffmpeg 8.1 or later"),
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => io::Error::new(e.kind(), "Install ffmpeg to convert HEIC photos"),
        // As Fedora's own build.
        Err(e) if e.to_string().contains("no decoder found") => io::Error::other("This ffmpeg can't read HEIC: it has no HEVC decoder"),
        Err(e) => e,
    };
    let _ = std::fs::remove_file(png);
    // Its name before libheif 1.19 comes second.
    let done = run(&["heif-dec", "heif-convert"], "", |c| c.arg(src).arg(png));
    if done.is_ok_and(|d| d.status.success()) && png.exists() { Ok(()) } else { Err(e) }
}

/// Whether two pictures are the same size, one maybe turned on its side.
#[cfg(any(not(target_os = "macos"), test))]
fn same_sides(a: (u32, u32), b: (u32, u32)) -> bool { a == b || a == (b.1, b.0) }

/// A folder of its own for a program's files, deleted with everything in it on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> io::Result<Scratch> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("ripple-{}-{n}-{now}", std::process::id()));
        let mut builder = std::fs::DirBuilder::new();
        // The temp folder may be everyone's; the document isn't.
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&dir)?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
}

/// Where LibreOffice may be: its installers on Windows and macOS don't put it on the PATH.
const LIBREOFFICE: &[&str] = if cfg!(windows) { &["soffice.com", r"C:\Program Files\LibreOffice\program\soffice.com", r"C:\Program Files (x86)\LibreOffice\program\soffice.com"] }
    else if cfg!(target_os = "macos") { &["soffice", "/Applications/LibreOffice.app/Contents/MacOS/soffice"] }
    else { &["soffice", "libreoffice"] };

fn libreoffice(src: &Path, out: &Path) -> io::Result<()> {
    let dir = Scratch::new()?;
    let made = dir.0.join("out");
    // A profile of its own: a LibreOffice the user has open would otherwise be handed the job, and this one ends at once.
    let profile = format!("-env:UserInstallation={}", crate::url::file_url(&dir.0.join("profile")));
    let done = run(LIBREOFFICE, "Install LibreOffice to convert documents", |c| c.arg(&profile).args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir"]).arg(&made).arg(src))?;
    // It reports success even when it couldn't read the file. The PDF is the folder's only file.
    let pdf = std::fs::read_dir(&made).ok().and_then(|mut d| d.next()?.ok()).ok_or_else(|| failed("LibreOffice", &done.stderr))?;
    std::fs::copy(pdf.path(), out).map(|_| ())
}

/// Runs the first of `programs` there is to its end; `missing` is the error when there is none.
fn run(programs: &[&str], missing: &str, args: impl Fn(&mut Command) -> &mut Command) -> io::Result<Output> {
    programs.iter().map(|p| args(&mut system::command(p)).stdin(Stdio::null()).output())
        .find(|r| !matches!(r, Err(e) if e.kind() == io::ErrorKind::NotFound))
        .unwrap_or_else(|| Err(io::Error::new(io::ErrorKind::NotFound, missing)))
}

/// The first line a program logged is the cause; the rest follow from it.
fn failed(program: &str, log: &[u8]) -> io::Error {
    let log = String::from_utf8_lossy(log);
    io::Error::other(format!("{program}: {}", log.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it failed")))
}

/// Where `ffmpeg` may be. An app opened from Finder doesn't have the Homebrew or MacPorts folders on its PATH.
const FFMPEG: &[&str] = if cfg!(target_os = "macos") { &["ffmpeg", "/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/opt/local/bin/ffmpeg"] } else { &["ffmpeg"] };

/// `needs` names the track `args` can't do without.
fn ffmpeg(src: &Path, args: &[&str], out: &Path, needs: &str) -> io::Result<()> {
    // `file:` keeps a name with a colon from being read as a protocol.
    let url = |p: &Path| { let mut u = std::ffi::OsString::from("file:"); u.push(p); u };
    let done = run(FFMPEG, "Install ffmpeg to convert audio and video",
        |c| c.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"]).arg(url(src)).args(args).arg(url(out)))?;
    if done.status.success() { return Ok(()) }
    if String::from_utf8_lossy(&done.stderr).contains("matches no streams") { return Err(io::Error::other(format!("The file has no {needs} to convert"))) }
    Err(failed("ffmpeg", &done.stderr))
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
        assert_eq!(labels("/a/IMG_1.HEIC"), ["PNG", "JPEG", "WebP (lossless)", "TIFF"]);
        for document in ["/a/b.docx", "/a/b.odt", "/a/b.XLSX", "/a/b.pptx"] { assert_eq!(labels(document), ["PDF"]) }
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

        let photo = dir.join("a.jpg");
        let half = image_actions(std::slice::from_ref(&photo)).iter().find(|a| a.label.contains("50%")).unwrap();
        let small = dir.join("small.png");
        convert(&photo, half, &small).unwrap();
        assert_eq!(image::image_dimensions(small).unwrap(), (16, 32));

        for format in IMAGE {
            let out = dir.join(format!("out.{}", format.ext()));
            convert(&dir.join("a.jpg"), format, &out).unwrap();
            let mut got = ImageReader::open(&out).unwrap().into_decoder().unwrap();
            assert_eq!(got.dimensions(), (32, 64), "{}", format.label);
            assert_eq!(got.icc_profile().unwrap().as_ref(), Some(&icc), "{}", format.label);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every frame of a file as a whole picture with its milliseconds, and how often they play.
    fn played(path: &Path) -> (Vec<(RgbaImage, u32)>, u32) {
        let (all, plays) = frames(path).unwrap().expect("it moves");
        (all.map(|f| { let f = f.unwrap(); (f.buffer().clone(), f.delay().numer_denom_ms().0 / f.delay().numer_denom_ms().1) }).collect(), plays)
    }

    #[test]
    fn an_animation_keeps_every_frame_where_the_format_can_hold_them() {
        use image::codecs::gif::{GifEncoder, Repeat};
        let dir = dir("animation");
        let [red, blue, clear] = [[255, 0, 0, 255], [0, 0, 255, 255], [0; 4]].map(image::Rgba);
        // Odd sides; a change at an odd corner, none at all, one that clears a pixel, and the whole picture.
        let mut pictures = vec![RgbaImage::from_pixel(7, 5, red); 4];
        pictures[1].put_pixel(3, 3, blue);
        pictures[2].put_pixel(3, 3, blue);
        pictures[3].put_pixel(6, 4, clear);
        pictures.push(RgbaImage::from_pixel(7, 5, blue));
        let delays = [100, 40, 250, 1000, 70];
        for (repeat, plays) in [(Repeat::Infinite, 0), (Repeat::Finite(3), 3)] {
            let gif = dir.join("a.gif");
            let mut encoder = GifEncoder::new(File::create(&gif).unwrap());
            encoder.set_repeat(repeat).unwrap();
            for (p, ms) in pictures.iter().zip(delays) { encoder.encode_frame(image::Frame::from_parts(p.clone(), 0, 0, image::Delay::from_numer_denom_ms(ms, 1))).unwrap() }
            drop(encoder);
            let original = played(&gif);
            assert_eq!(original.0.len(), 5);
            let [png, webp, back] = ["a.png", "a.webp", "back.png"].map(|n| dir.join(n));
            convert(&gif, to("a.gif", "PNG"), &png).unwrap();
            convert(&gif, to("a.gif", "WebP"), &webp).unwrap();
            convert(&webp, to("a.webp", "PNG"), &back).unwrap();
            for out in [&png, &webp, &back] { assert!(played(out) == original, "{} plays {plays} times: {:?}", out.display(), played(out).1) }
        }
        let gif = dir.join("a.gif");
        let actions = image_actions(std::slice::from_ref(&gif));
        let small = dir.join("small.png");
        convert(&gif, actions.iter().find(|a| a.label.contains("50%")).unwrap(), &small).unwrap();
        let (frames_out, loops) = played(&small);
        assert_eq!(loops, played(&gif).1);
        assert_eq!(frames_out.iter().map(|(img, ms)| (img.dimensions(), *ms)).collect::<Vec<_>>(), delays.map(|ms| ((4, 3), ms)));
        let jpeg = actions.iter().find(|a| a.ext() == "jpg").unwrap();
        assert!(convert(&gif, jpeg, &dir.join("small.jpg")).unwrap_err().to_string().contains("animation"));
        // JPEG and TIFF hold one picture: the first.
        for label in ["JPEG", "TIFF"] {
            let out = dir.join("still");
            convert(&dir.join("a.gif"), to("a.gif", label), &out).unwrap();
            let got = ImageReader::open(&out).unwrap().with_guessed_format().unwrap().decode().unwrap().to_rgb8();
            assert!(got.dimensions() == (7, 5) && got.pixels().all(|p| p[0] > 240 && p[2] < 15), "{label}");
        }
        // A GIF of one picture stays a still.
        pictures[0].save(dir.join("one.gif")).unwrap();
        for (label, name) in [("PNG", "one.png"), ("WebP", "one.webp")] {
            convert(&dir.join("one.gif"), to("one.gif", label), &dir.join(name)).unwrap();
            assert!(frames(&dir.join(name)).unwrap().is_none(), "{name}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn webp_compression_saves_space_and_keeps_the_animation() {
        let dir = dir("compressed-animation");
        let gif = dir.join("large.gif");
        let mut encoder = image::codecs::gif::GifEncoder::new(File::create(&gif).unwrap());
        for colour in [[255, 0, 0, 255], [0, 0, 255, 255]] {
            let pixels = RgbaImage::from_pixel(256, 256, image::Rgba(colour));
            encoder.encode_frame(image::Frame::from_parts(pixels, 0, 0, image::Delay::from_numer_denom_ms(100, 1))).unwrap();
        }
        drop(encoder);
        let webp = image_actions(std::slice::from_ref(&gif)).iter().find(|a| a.ext() == "webp").unwrap();
        let compressed = dir.join("compressed.webp");
        convert(&gif, webp, &compressed).unwrap();
        assert!(compressed.metadata().unwrap().len() < gif.metadata().unwrap().len());
        assert!(played(&compressed) == played(&gif));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_step_holds_only_what_changed() {
        let a = RgbaImage::new(9, 9);
        let mut b = a.clone();
        assert_eq!(changed(&a, &b), (0, 0, 1, 1));
        b.put_pixel(3, 5, image::Rgba([1; 4]));
        b.put_pixel(6, 7, image::Rgba([1; 4]));
        assert_eq!(changed(&a, &b), (2, 4, 5, 4));
    }

    /// Red, green and blue strips, red on top as viewed: 32 × 96, stored on its side in 96 × 64 and cropped.
    const STRIPS: &str = "AAAAHGZ0eXBoZWljAAAAAG1pZjFoZWljbWlhZgAAAchtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABwaWN0AAAAAAAAAAAAAAAAAAAAADRpbG9jAAAAAERAAAIAAQAAAAAB7AABAAAAAAAAALEAAgAAAAACnQABAAAAAAAAACQAAAA4aWluZgAAAAAAAgAAABVpbmZlAgAAAAABAABodmMxAAAAABVpbmZlAgAAAQACAABFeGlmAAAAAA5waXRtAAAAAAABAAABB2lwcnAAAADmaXBjbwAAAHZodmNDAQNwAAAAkAAAAAAAHvAA/P34+AAADwNgAAEAGEABDAH//wNwAAADAJAAAAMAAAMAHroCQGEAAQAqQgEBA3AAAAMAkAAAAwAAAwAeoDCBBZbq5Ka5uAhoMCAAAAMDIAAAAwAhYgABAAZEAcFzwYkAAAATY29scm5jbHgAAQANAAaAAAAAFGlzcGUAAAAAAAAAYAAAAEAAAAAoY2xhcAAAAGAAAAABAAAAIAAAAAEAAAAAAAAAAv///+AAAAACAAAAEHBpeGkAAAAAAwgICAAAAAlpcm90AwAAABlpcG1hAAAAAAAAAAEAAQaBAgMFhIYAAAAaaXJlZgAAAAAAAAAOY2RzYwACAAEAAQAAAN1tZGF0AAAArSgBrwnRqYA98yL//+7OJ//vozsv7QNJXs8/BpVP+h3f/+nnToz//MeRAf1k/Xf4sXrH7yDyJ0S2L+VMBBF6nMdUS0tkreY8SAcLK/V7ueOedrkE1+zwAp4HvIwaeQAMT3TGhQlbuyFL9rsRwTwI2mNenCV0xye7AOOupXHepChTwUVJUM5AdUWZFc75aQXVsUgFf8habh/H/QlPCo9uqqDqkJ0i+pUkM8QFH0rbAAAABkV4aWYAAE1NACoAAAAIAAEBEgADAAAAAQAGAAAAAAAA";

    fn strips() -> Vec<u8> { base64::Engine::decode(&base64::engine::general_purpose::STANDARD, STRIPS).unwrap() }

    /// `bytes` with each `from` in them replaced.
    fn patched(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
        let at: Vec<usize> = (0..=bytes.len() - from.len()).filter(|i| bytes[*i..].starts_with(from)).collect();
        assert!(!at.is_empty());
        for i in at { bytes[i..i + to.len()].copy_from_slice(to) }
        bytes
    }

    #[test]
    fn a_heic_header_gives_its_size_and_refuses_a_huge_one() {
        let dir = dir("heic-header");
        let header = |bytes: &[u8]| { std::fs::write(dir.join("a.heic"), bytes).unwrap(); heic_header(&dir.join("a.heic")).map_err(|e| e.to_string()) };
        assert_eq!(header(&strips()), Ok(Some(Heic { size: (96, 64), tiled: false })));
        assert_eq!(header(&patched(strips(), b"hvc1\0", b"grid\0")), Ok(Some(Heic { size: (96, 64), tiled: true })));
        let huge = patched(strips(), &[0, 0, 0, 96, 0, 0, 0, 64], &[0, 0, 0x75, 0x30, 0, 0, 0x75, 0x30]);
        let e = header(&huge).unwrap_err();
        assert!(e.to_lowercase().contains("limit"), "{e}");
        // Cut short: after its first box, and inside the one that describes the picture.
        for len in [28, 32, 100] { assert_eq!(header(&strips()[..len]), Err("The HEIC file is damaged".into()), "{len}") }
        for other in [b"".as_slice(), b"GIF89a", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"] { assert_eq!(header(other), Ok(None)) }
        // The check stands before any program runs.
        std::fs::write(dir.join("huge.heic"), huge).unwrap();
        assert!(convert(&dir.join("huge.heic"), to("a.heic", "PNG"), &dir.join("huge.png")).unwrap_err().to_string().to_lowercase().contains("limit"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// macOS reads HEIC itself. Elsewhere: `cargo test -- --ignored heic_photo`.
    #[test]
    #[cfg_attr(not(target_os = "macos"), ignore = "needs ffmpeg with HEVC")]
    fn a_heic_photo_converts_the_way_it_is_viewed() {
        let dir = dir("heic");
        // Also one named as a JPEG, as some apps save them.
        for name in ["a #1 100%.heic", "b.jpg"] {
            std::fs::write(dir.join(name), strips()).unwrap();
            for format in targets(Path::new(name)) {
                let out = dir.join(format!("out.{}", format.ext()));
                convert(&dir.join(name), format, &out).unwrap_or_else(|e| panic!("{name} to {}: {e}", format.label));
                let got = ImageReader::open(&out).unwrap().decode().unwrap().to_rgb8();
                assert_eq!(got.dimensions(), (32, 96), "{name} to {}", format.label);
                for (strip, y) in [16, 48, 80].into_iter().enumerate() {
                    let p = got.get_pixel(16, y).0;
                    assert!((0..3).all(|c| if c == strip { p[c] > 180 } else { p[c] < 90 }), "{name} to {}: {p:?} at {y}", format.label);
                }
            }
        }
        std::fs::write(dir.join("cut.heic"), &strips()[..520]).unwrap();
        assert!(convert(&dir.join("cut.heic"), IMAGE[0], &dir.join("cut.png")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs LibreOffice: `cargo test -- --ignored documents_convert`.
    #[test]
    #[ignore = "needs LibreOffice"]
    fn documents_convert_to_pdf() {
        let dir = dir("documents");
        // LibreOffice makes the documents from a text, a table and a drawing.
        std::fs::write(dir.join("text.txt"), "Hello").unwrap();
        std::fs::write(dir.join("table.csv"), "a,b\n1,2\n").unwrap();
        std::fs::write(dir.join("slide.fodp"), r#"<?xml version="1.0"?><office:document xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0" office:version="1.2" office:mimetype="application/vnd.oasis.opendocument.presentation"><office:body><office:presentation><draw:page draw:name="1"/></office:presentation></office:body></office:document>"#).unwrap();
        let profile = format!("-env:UserInstallation={}", crate::url::file_url(&dir.join("profile")));
        for (from, ext) in [("text.txt", "docx"), ("text.txt", "odt"), ("table.csv", "xlsx"), ("slide.fodp", "pptx")] {
            run(LIBREOFFICE, "no LibreOffice", |c| c.arg(&profile).args(["--headless", "--convert-to", ext, "--outdir"]).arg(&dir).arg(dir.join(from))).unwrap();
            let src = dir.join(format!("a #1 100% é.{ext}"));
            std::fs::rename(dir.join(from).with_extension(ext), &src).unwrap();
            let out = dir.join(format!("{ext}.pdf"));
            convert(&src, DOCUMENT[0], &out).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF-"), "{ext}");
        }
        std::fs::write(dir.join("bad.docx"), [0x50, 0x4b, 3, 4, 0, 0]).unwrap();
        let e = convert(&dir.join("bad.docx"), DOCUMENT[0], &dir.join("bad.pdf")).unwrap_err().to_string();
        assert!(e.starts_with("LibreOffice: "), "{e}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_missing_program_says_what_to_install_and_the_next_name_is_tried() {
        let e = run(&["ripple-no-such-program"], "Install it", |c| c).unwrap_err();
        assert_eq!((e.kind(), e.to_string().as_str()), (io::ErrorKind::NotFound, "Install it"));
        let exe = std::env::current_exe().unwrap();
        assert!(run(&["ripple-no-such-program", exe.to_str().unwrap()], "", |c| c.arg("--list")).unwrap().status.success());
    }

    #[test]
    fn a_scratch_folder_goes_with_its_files() {
        let (a, b) = (Scratch::new().unwrap(), Scratch::new().unwrap());
        assert_ne!(a.0, b.0);
        std::fs::write(a.0.join("page"), "x").unwrap();
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists() && b.0.exists());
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
