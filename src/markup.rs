//! Marks drawn onto a screenshot's pixels: arrows, boxes, text labels and blurs. Pure: a PNG and
//! its marks in, a new PNG out, with no display. Blocks; call `flatten` off the UI thread.
//!
//! A blur is a redaction. Blurring or pixelating what is there can be undone (the likely texts are
//! blurred the same way until one matches), so the pixels under a blur are not read at all. They
//! become a smudge drawn from two things: the average colour of the pixels just outside it, which the
//! picture shows anyway, and a fixed pattern that depends only on the blur's place and size. Pixels
//! under another blur are left out of that average, so neither blur tells of the other.

use std::io::Cursor;

use image::codecs::png::{PngDecoder, PngEncoder};
use image::{DynamicImage, ImageDecoder, Limits, Rgba, RgbaImage};
use rune::TextStyle;
use rune::text::TextSystem;

/// A place in the shot, in its pixels.
pub type Point = [f32; 2];

#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    /// The head is at the second point.
    Arrow(Point, Point),
    /// Two opposite corners, as for `Blur`.
    Box(Point, Point),
    Blur(Point, Point),
    /// The line's left end, at half its height.
    Text(Point, String),
}

/// Every mark's colour. White edges it, so it shows on any picture.
pub const INK: [u8; 3] = [0xd9, 0x2d, 0x20];
const WHITE: [u8; 3] = [255; 3];
/// A label's font size and line height, in `unit`s.
pub const TEXT: f32 = 7.0;
pub const LINE: f32 = 1.4;

/// How thick a line is on a `w` by `h` shot, in its pixels; every other size follows from it. A big
/// shot is looked at scaled down, so its marks are bigger, though never too big for a narrow one.
pub fn unit(w: u32, h: u32) -> f32 {
    (w.max(h) as f32 / 320.0).min(w.min(h) as f32 / 20.0).clamp(2.0, 16.0)
}

/// The shot with `marks` drawn in order, encoded anew: the one thing kept from the PNG besides its
/// pixels is the display's colour profile.
pub fn flatten(png: &[u8], marks: &[Mark]) -> Result<Vec<u8>, String> {
    let read = || -> image::ImageResult<_> {
        let mut decoder = PngDecoder::with_limits(Cursor::new(png), Limits::default())?;
        Limits::default().reserve(decoder.total_bytes())?;
        Ok((decoder.icc_profile()?, DynamicImage::from_decoder(decoder)?))
    };
    let (icc, shot) = read().map_err(|e| e.to_string())?;
    let opaque = !shot.color().has_alpha();
    let mut img = shot.into_rgba8();
    let unit = unit(img.width(), img.height());
    draw(&mut img, marks, unit);
    let img = DynamicImage::ImageRgba8(img);
    let img = if opaque { img.into_rgb8().into() } else { img };
    let mut out = Vec::new();
    crate::convert::encode(&img, PngEncoder::new(&mut out), icc).map_err(|e| e.to_string())?;
    Ok(out)
}

/// `marks` alone on a clear picture of a `w` by `h` shot's shape, at most 1200 pixels a side: what
/// the preview shows over the shot until `flatten` is done. A blur has no surroundings here, so it is grey.
pub fn overlay((w, h): (u32, u32), marks: &[Mark]) -> RgbaImage {
    let k = (1200.0 / w.max(h) as f32).min(1.0);
    let side = |s: u32| ((s as f32 * k).round() as u32).max(1);
    let mut img = RgbaImage::new(side(w), side(h));
    let at = |p: &Point| p.map(|v| v * k);
    let marks: Vec<Mark> = marks.iter().map(|m| match m {
        Mark::Arrow(a, b) => Mark::Arrow(at(a), at(b)),
        Mark::Box(a, b) => Mark::Box(at(a), at(b)),
        Mark::Blur(a, b) => Mark::Blur(at(a), at(b)),
        Mark::Text(a, t) => Mark::Text(at(a), t.clone()),
    }).collect();
    draw(&mut img, &marks, unit(w, h) * k);
    img
}

fn draw(img: &mut RgbaImage, marks: &[Mark], unit: f32) {
    let (w, h) = img.dimensions();
    let blurs: Vec<Area> = marks.iter().filter_map(|m| if let Mark::Blur(a, b) = m { Some(Area::covering(*a, *b, w, h)) } else { None }).collect();
    // Before anything is drawn: a mark near a blur is no part of its surroundings either.
    let mut colours = blurs.iter().map(|b| around(img, b, &blurs, (unit * 2.0).ceil() as u32)).collect::<Vec<_>>().into_iter();
    let mut areas = blurs.iter();
    let mut fonts = None;
    for mark in marks {
        match mark {
            Mark::Arrow(from, to) => arrow(img, *from, *to, unit),
            Mark::Box(a, b) => outline(img, *a, *b, unit),
            Mark::Blur(..) => if let (Some(area), Some(colour)) = (areas.next(), colours.next()) { smudge(img, area, colour, unit) },
            Mark::Text(at, text) => label(img, fonts.get_or_insert_with(|| TextSystem::new(crate::FONTS, crate::FAMILIES)), *at, text, unit),
        }
    }
}

// --- Blur ---

/// Whole pixels, the ends left out.
struct Area { x: std::ops::Range<u32>, y: std::ops::Range<u32> }

impl Area {
    /// Every pixel the rectangle touches inside the picture: a partly covered one is covered.
    fn covering(a: Point, b: Point, w: u32, h: u32) -> Area {
        let span = |p: f32, q: f32, side: u32| (p.min(q).floor().max(0.0) as u32).min(side)..(p.max(q).ceil().max(0.0) as u32).min(side);
        Area { x: span(a[0], b[0], w), y: span(a[1], b[1], h) }
    }

    fn has(&self, x: u32, y: u32) -> bool { self.x.contains(&x) && self.y.contains(&y) }
}

/// The average colour of the pixels up to `reach` outside `area` that no blur covers; grey when
/// there are none. Clear pixels count for as much as they show.
fn around(img: &RgbaImage, area: &Area, blurs: &[Area], reach: u32) -> [f32; 3] {
    let (mut sum, mut weight) = ([0u64; 3], 0u64);
    let out = |r: &std::ops::Range<u32>, side: u32| r.start.saturating_sub(reach)..(r.end + reach).min(side);
    let xs = out(&area.x, img.width());
    for y in out(&area.y, img.height()) {
        let mut add = |x: u32| {
            if blurs.iter().any(|b| b.has(x, y)) { return }
            let Rgba([r, g, b, a]) = *img.get_pixel(x, y);
            for (s, c) in sum.iter_mut().zip([r, g, b]) { *s += u64::from(c) * u64::from(a) }
            weight += u64::from(a);
        };
        if area.y.contains(&y) { (xs.start..area.x.start).chain(area.x.end..xs.end).for_each(&mut add) } else { xs.clone().for_each(&mut add) }
    }
    if weight == 0 { [128.0; 3] } else { sum.map(|s| s as f32 / weight as f32) }
}

/// Fills `area` with `colour`, darker (lighter on a dark picture) in soft patches as blurred text
/// is. The patches are made up: they follow from the place in `area` alone.
fn smudge(img: &mut RgbaImage, area: &Area, colour: [f32; 3], unit: f32) {
    let ink = if 0.3 * colour[0] + 0.59 * colour[1] + 0.11 * colour[2] > 110.0 { 0.0 } else { 255.0 };
    let patch = |i: u32, j: u32| {
        let h = (i.wrapping_mul(0x9e37_79b1) ^ j.wrapping_mul(0x85eb_ca77)).wrapping_mul(0xc2b2_ae3d);
        0.1 + 0.35 * ((h ^ (h >> 15)) & 0xff) as f32 / 255.0
    };
    let cell = |at: u32, size: f32| { let v = at as f32 / size; let t = v.fract(); (v as u32, t * t * (3.0 - 2.0 * t)) };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    for y in area.y.clone() {
        let (j, v) = cell(y - area.y.start, unit * 3.0);
        for x in area.x.clone() {
            let (i, u) = cell(x - area.x.start, unit * 4.0);
            let t = mix(mix(patch(i, j), patch(i + 1, j), u), mix(patch(i, j + 1), patch(i + 1, j + 1), u), v);
            let [r, g, b] = colour.map(|c| mix(c, ink, t).round() as u8);
            // Opaque, or the covered pixels' own transparency would show through.
            img.put_pixel(x, y, Rgba([r, g, b, 255]));
        }
    }
}

// --- Lines ---

fn arrow(img: &mut RgbaImage, from: Point, to: Point, unit: f32) {
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let len = dx.hypot(dy);
    if len < 0.5 { return }
    let dir = [dx / len, dy / len];
    let head = (unit * 5.5).min(len * 0.7);
    let wide = head * 0.5;
    let edge = wide + unit;
    let bounds = [from[0].min(to[0]) - edge, from[1].min(to[1]) - edge, from[0].max(to[0]) + edge, from[1].max(to[1]) + edge];
    paint(img, bounds, unit, |p| {
        // Along the arrow from its tip, and away from its line.
        let (px, py) = (to[0] - p[0], to[1] - p[1]);
        let (along, off) = (px * dir[0] + py * dir[1], (px * dir[1] - py * dir[0]).abs());
        let shaft = (along - along.clamp((head * 0.8).min(len), len)).hypot(off) - unit / 2.0;
        // The head: a triangle between its slanted edge and its back.
        let slant = (off * head - along * wide) / head.hypot(wide);
        shaft.min(slant.max(along - head))
    });
}

fn outline(img: &mut RgbaImage, a: Point, b: Point, unit: f32) {
    let edge = unit * 1.5;
    let bounds = [a[0].min(b[0]) - edge, a[1].min(b[1]) - edge, a[0].max(b[0]) + edge, a[1].max(b[1]) + edge];
    paint(img, bounds, unit, |p| (rounded(p, a, b, unit * 1.5)).abs() - unit / 2.0);
}

/// How far `p` is outside the rectangle with corners `a` and `b`, its own corners rounded by `r`; negative inside.
fn rounded(p: Point, a: Point, b: Point, r: f32) -> f32 {
    let half = [(a[0] - b[0]).abs() / 2.0, (a[1] - b[1]).abs() / 2.0];
    let r = r.min(half[0]).min(half[1]);
    let q = [0, 1].map(|i| (p[i] - (a[i] + b[i]) / 2.0).abs() - half[i] + r);
    q[0].max(0.0).hypot(q[1].max(0.0)) + q[0].max(q[1]).min(0.0) - r
}

/// Draws the shape `away` pixels from which each point is (negative inside it) in the marks'
/// colour, with a white edge. `bounds` holds all of it.
fn paint(img: &mut RgbaImage, [x0, y0, x1, y1]: [f32; 4], unit: f32, away: impl Fn(Point) -> f32) {
    let halo = (unit * 0.3).max(0.6);
    let area = Area::covering([x0 - halo - 1.0, y0 - halo - 1.0], [x1 + halo + 1.0, y1 + halo + 1.0], img.width(), img.height());
    for y in area.y {
        for x in area.x.clone() {
            let d = away([x as f32 + 0.5, y as f32 + 0.5]);
            if d - halo >= 0.5 { continue }
            let pixel = img.get_pixel_mut(x, y);
            over(pixel, WHITE, 0.5 + halo - d);
            over(pixel, INK, 0.5 - d);
        }
    }
}

/// `colour` over the pixel, `cover` of it from 0 to 1.
fn over(Rgba(p): &mut Rgba<u8>, colour: [u8; 3], cover: f32) {
    let a = cover.clamp(0.0, 1.0);
    let under = f32::from(p[3]) / 255.0 * (1.0 - a);
    let all = a + under;
    if a == 0.0 { return }
    for i in 0..3 { p[i] = ((f32::from(colour[i]) * a + f32::from(p[i]) * under) / all).round() as u8 }
    p[3] = (all * 255.0).round() as u8;
}

// --- Text ---

/// White text on a patch of the marks' colour, moved and shrunk to fit in the picture.
fn label(img: &mut RgbaImage, fonts: &mut TextSystem, at: Point, text: &str, unit: f32) {
    let (w, h) = (img.width() as f32, img.height() as f32);
    // The same glyphs on every OS.
    fonts.set_font_smoothing(rune::FontSmoothing::Windfoil);
    let style = |size: f32| TextStyle::new(size, 600.0).lh(size * LINE);
    let mut size = (unit * TEXT).min(h / LINE);
    let pad = |size: f32| size * 0.5;
    let mut wide = fonts.measure(text, style(size), 1.0).0 + 2.0 * pad(size);
    if wide > w {
        size *= w / wide;
        wide = fonts.measure(text, style(size), 1.0).0 + 2.0 * pad(size);
    }
    let tall = size * LINE;
    let x = (at[0] - pad(size)).min(w - wide).max(0.0).round();
    let y = (at[1] - tall / 2.0).min(h - tall).max(0.0).round();
    paint(img, [x, y, x + wide, y + tall], unit, |p| rounded(p, [x, y], [x + wide, y + tall], size * 0.35));
    let mut glyphs = Vec::new();
    fonts.glyphs(text, style(size), 1.0, [x + pad(size), y], &mut glyphs);
    let mut mask = Vec::new();
    for glyph in &glyphs {
        let (left, top) = (glyph.rect[0].round() as i64, glyph.rect[1].round() as i64);
        let mut put = |x: u32, y: u32, colour: [u8; 3], cover: f32| {
            let at = (u32::try_from(left + i64::from(x)).ok(), u32::try_from(top + i64::from(y)).ok());
            if let (Some(x), Some(y)) = at && let Some(pixel) = img.get_pixel_mut_checked(x, y) { over(pixel, colour, cover) }
        };
        if glyph.color != 0 {
            // An emoji: its own picture, at the size it was asked for.
            let (gw, gh) = (glyph.rect[2].round() as u32, glyph.rect[3].round() as u32);
            fonts.color_glyph(glyph.color).with_rgba(|w, h, rgba| for y in 0..gh {
                for x in 0..gw {
                    let i = ((y * h / gh) * w + x * w / gw) as usize * 4;
                    if let Some(&[r, g, b, a]) = rgba.get(i..i + 4) { put(x, y, [r, g, b], f32::from(a) / 255.0) }
                }
            });
        } else if let Some((w, _)) = fonts.atlas.copy_glyph_mask(glyph, &mut mask) {
            for (i, &cover) in mask.iter().enumerate() { put(i as u32 % w, i as u32 / w, WHITE, f32::from(cover) / 255.0) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 400 by 120 page with `text` in its middle.
    fn page(text: &str) -> RgbaImage {
        let mut img = RgbaImage::from_pixel(400, 120, Rgba([240, 236, 220, 255]));
        draw(&mut img, &[Mark::Text([120.0, 60.0], text.into())], 2.0);
        img
    }

    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        img.write_with_encoder(PngEncoder::new(&mut out)).unwrap();
        out
    }

    fn open(png: &[u8]) -> RgbaImage { image::load_from_memory(png).unwrap().into_rgba8() }

    #[test]
    fn a_blur_tells_nothing_of_what_it_covers() {
        let (a, b) = (page("hunter2 4111 1111"), page("a"));
        assert_ne!(a, b);
        // The wanted span, dragged either way; marks under, over and beside it; blurs that meet and overlap.
        let blur = Mark::Blur([300.0, 90.0], [100.0, 30.0]);
        let cases = [
            vec![blur.clone()],
            vec![Mark::Text([120.0, 60.0], "under".into()), blur.clone(), Mark::Arrow([0.0, 0.0], [200.0, 60.0])],
            vec![Mark::Blur([100.0, 30.0], [200.0, 90.0]), Mark::Blur([200.0, 30.0], [300.0, 90.0])],
            vec![Mark::Blur([150.0, 40.0], [250.0, 80.0]), blur],
        ];
        for marks in cases { assert_eq!(flatten(&png(&a), &marks).unwrap(), flatten(&png(&b), &marks).unwrap(), "{marks:?}") }
    }

    #[test]
    fn a_blur_hides_transparency_and_marks_drawn_before_it() {
        let mut clear = page("secret");
        for y in 40..80 { for x in 100..300 { clear.get_pixel_mut(x, y).0[3] = (x % 256) as u8 } }
        let marks = [Mark::Arrow([0.0, 60.0], [200.0, 60.0]), Mark::Blur([100.0, 30.0], [300.0, 90.0])];
        let out = open(&flatten(&png(&clear), &marks).unwrap());
        for (x, y, p) in out.enumerate_pixels().filter(|(x, y, _)| (100..300).contains(x) && (30..90).contains(y)) {
            assert!(p.0[3] == 255 && p.0[0].abs_diff(p.0[1]) < 20, "{x},{y}: {p:?}");
        }
        assert_eq!(out.get_pixel(50, 60).0, [INK[0], INK[1], INK[2], 255], "the arrow shows where no blur is");
    }

    #[test]
    fn a_blur_past_the_edge_covers_every_pixel_it_touches() {
        let shot = page("secret");
        let out = open(&flatten(&png(&shot), &[Mark::Blur([250.4, -50.0], [900.0, 900.0])]).unwrap());
        assert_eq!(out.dimensions(), shot.dimensions());
        assert_eq!(out.get_pixel(249, 60), shot.get_pixel(249, 60));
        assert!((0..120).all(|y| (250..400).all(|x| out.get_pixel(x, y) != &Rgba([240, 236, 220, 255]))));
        // All of it blurred leaves no surroundings to take a colour from.
        assert!(open(&flatten(&png(&shot), &[Mark::Blur([-9.0, -9.0], [900.0, 900.0])]).unwrap()).pixels().all(|p| p.0[0] == p.0[1] && p.0[1] == p.0[2]));
    }

    #[test]
    fn the_new_file_has_only_the_picture() {
        let mut shot = Vec::new();
        let mut encoder = png::Encoder::new(&mut shot, 2, 2);
        encoder.set_color(png::ColorType::Rgb);
        encoder.add_text_chunk("Comment".into(), "the window's title".into()).unwrap();
        encoder.write_header().unwrap().write_image_data(&[9; 12]).unwrap();
        // Bytes past the end, as a cropped-in-place file leaves them.
        shot.extend(b"leftover");
        let out = flatten(&shot, &[]).unwrap();
        let mut chunks = Vec::new();
        let mut at = 8;
        while at < out.len() {
            let len = u32::from_be_bytes(out[at..at + 4].try_into().unwrap()) as usize;
            chunks.push(std::str::from_utf8(&out[at + 4..at + 8]).unwrap());
            at += 12 + len;
        }
        assert_eq!(chunks, ["IHDR", "IDAT", "IEND"]);
        assert!(flatten(b"not a png", &[]).is_err());
    }

    #[test]
    fn a_label_stays_inside_the_shot_and_shows_its_text() {
        let count = |text: &str, at: Point, (w, h): (u32, u32)| {
            let mut img = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255]));
            draw(&mut img, &[Mark::Text(at, text.into())], unit(w, h));
            let white = img.pixels().filter(|p| p.0[..3] == WHITE).count();
            (img.pixels().filter(|p| p.0[..3] == INK).count(), white)
        };
        let (ink, white) = count("Look here", [40.0, 40.0], (400, 120));
        assert!(ink > 500 && white > 50, "{ink} {white}");
        // Pressed at the far corner it moves in whole; too long for the shot it shrinks.
        let corner = count("Look here", [399.0, 119.0], (400, 120)).0;
        assert!(corner.abs_diff(ink) < ink / 5, "{corner} {ink}");
        assert!(count(&"long ".repeat(40), [0.0, 0.0], (400, 120)).0 > 100);
        assert!(count("Look here", [1.0, 1.0], (40, 3)).0 > 0);
    }

    #[test]
    fn marks_go_where_they_are_drawn() {
        let mut img = RgbaImage::new(200, 200);
        draw(&mut img, &[Mark::Arrow([180.0, 100.0], [20.0, 100.0]), Mark::Box([150.0, 190.0], [50.0, 130.0])], 4.0);
        let ink = |x, y| img.get_pixel(x, y).0 == [INK[0], INK[1], INK[2], 255];
        assert!(ink(100, 100) && ink(175, 100) && ink(24, 100), "the arrow's line and tip");
        assert!(ink(40, 107) && !ink(160, 107), "its head is where it was dragged to");
        assert!(ink(100, 130) && ink(100, 189) && ink(50, 160) && ink(149, 160), "the box's sides");
        assert_eq!(img.get_pixel(100, 160).0[3], 0, "and not its inside");
    }

    #[test]
    fn the_overlay_matches_the_flattened_marks() {
        let marks = [Mark::Arrow([100.0, 100.0], [2000.0, 900.0])];
        let small = overlay((2400, 1200), &marks);
        assert_eq!(small.dimensions(), (1200, 600));
        let out = open(&flatten(&png(&RgbaImage::from_pixel(2400, 1200, Rgba([0, 0, 0, 255]))), &marks).unwrap());
        let is = |p: &Rgba<u8>| p.0 == [INK[0], INK[1], INK[2], 255];
        // Every fully inked point of the half-size overlay is inked in the export too.
        let mut inked = small.enumerate_pixels().filter(|(.., p)| is(p)).peekable();
        assert!(inked.peek().is_some() && inked.all(|(x, y, _)| is(out.get_pixel(2 * x, 2 * y)) || is(out.get_pixel(2 * x + 1, 2 * y + 1))));
    }
}
