//! QR codes: drawing one, what each one in an image says, and whether that is a web link. `read`
//! blocks; call it off the UI thread.

/// A QR code's picture: black on white, square, with the white margin a reader needs.
pub struct Drawn {
    pub side: u32,
    /// `side` × `side` pixels, RGBA.
    pub rgba: Vec<u8>,
}

/// Draws the QR code that says `text`; None when it is too long for one (about 2,900 bytes).
pub fn draw(text: &str) -> Option<Drawn> {
    /// Pixels a module, so a scaled code keeps its edges; and the margin in modules, from the standard.
    const SCALE: usize = 8;
    const QUIET: usize = 4;
    // The lowest error correction holds the most text, and a screen's code has no damage to correct.
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::L).ok()?;
    let side = (code.width() + 2 * QUIET) * SCALE;
    let dark = |x: usize, y: usize| {
        let at = |v: usize| (v / SCALE).checked_sub(QUIET).filter(|v| *v < code.width());
        at(x).zip(at(y)).is_some_and(|(x, y)| code[(x, y)] == qrcode::Color::Dark)
    };
    let rgba = (0..side * side).flat_map(|i| if dark(i % side, i / side) { [0, 0, 0, 255] } else { [255; 4] }).collect();
    Some(Drawn { side: side as u32, rgba })
}

/// What each readable QR code in a PNG says, from the top of the image down; a text two codes
/// share is listed once. Empty when it holds none.
pub fn read(png: &[u8]) -> Vec<String> { codes(png).unwrap_or_default() }

/// None when the PNG can't be read.
fn codes(png: &[u8]) -> Option<Vec<String>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut pixels).ok()?;
    let (w, h, row, px) = (info.width as usize, info.height as usize, info.line_size, info.color_type.samples());
    let grey = |x: usize, y: usize| {
        let p = &pixels[y * row + x * px..][..px];
        // Grey, or grey with alpha; else RGB, weighted as the eye sees it.
        if px < 3 { p[0] } else { ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114) / 1000) as u8 }
    };
    // A dark page often shows its code light on dark, which the detector reads only inverted.
    let mut found = [decode(w, h, grey), decode(w, h, |x, y| 255 - grey(x, y))].concat();
    found.sort();
    let mut says: Vec<String> = Vec::new();
    for (_, text) in found { if !says.contains(&text) { says.push(text) } }
    Some(says)
}

/// Each code's top-left corner, as (y, x), and what it says.
fn decode(w: usize, h: usize, grey: impl FnMut(usize, usize) -> u8) -> Vec<((i32, i32), String)> {
    rqrr::PreparedImage::prepare_from_greyscale(w, h, grey).detect_grids().iter().filter_map(|g| {
        let at = (g.bounds.iter().map(|p| p.y).min()?, g.bounds.iter().map(|p| p.x).min()?);
        g.decode().ok().map(|(_, says)| (at, says)).filter(|(_, says)| !says.is_empty())
    }).collect()
}

/// What a code says, when that is a single http or https link. A character that could make the
/// link read as another one (a control or a change of text direction) rules it out.
pub fn link(says: &str) -> Option<&str> {
    let url = says.trim();
    let lower = url.to_ascii_lowercase();
    let host = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let misleads = |c: char| c.is_control() || c.is_whitespace() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}');
    (!host.is_empty() && !url.contains(misleads)).then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A code saying `says`, drawn in `dark` on `light`.
    fn png_of(says: &str, color: png::ColorType, dark: &[u8], light: &[u8]) -> Vec<u8> {
        let code = draw(says).unwrap();
        let pixels: Vec<u8> = code.rgba.chunks(4).flat_map(|p| if p[0] == 0 { dark } else { light }).copied().collect();
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, code.side, code.side);
        encoder.set_color(color);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        out
    }

    #[test]
    fn codes_read_in_any_colours_and_either_way_round() {
        let says = "https://example.com/menu?table=4";
        assert_eq!(read(&png_of(says, png::ColorType::Rgb, &[20, 30, 90], &[250, 250, 240])), [says]);
        assert_eq!(read(&png_of(says, png::ColorType::Rgba, &[255, 255, 255, 255], &[0, 0, 0, 255])), [says], "light on dark");
        assert_eq!(read(&png_of("WIFI:S:Café;;", png::ColorType::Grayscale, &[0], &[255])), ["WIFI:S:Café;;"]);
    }

    #[test]
    fn every_code_reads_from_the_top_down_and_a_repeat_once() {
        let grey = |says: &str, dark: u8, light: u8| image::load_from_memory(&png_of(says, png::ColorType::Grayscale, &[dark], &[light])).unwrap().to_luma8();
        let mut page = image::GrayImage::from_pixel(700, 700, image::Luma([255]));
        // The light-on-dark code sits between the others, so one pass alone can't give the order.
        for (code, x, y) in [(grey("third", 0, 255), 20, 480), (grey("second", 255, 0), 300, 250), (grey("first", 0, 255), 20, 20), (grey("third", 0, 255), 400, 480)] {
            image::imageops::replace(&mut page, &code, x, y);
        }
        let mut png = Vec::new();
        page.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        assert_eq!(read(&png), ["first", "second", "third"]);
    }

    #[test]
    fn a_drawn_code_says_its_text_until_the_text_is_too_long() {
        let drawn = |says: &str| read(&png_of(says, png::ColorType::Rgba, &[0, 0, 0, 255], &[255; 4]));
        for says in ["Hello from Ripple", "Zoë 日本語 🎉\nsecond line"] { assert_eq!(drawn(says), [says]) }
        let longest = "a".repeat(2953);
        assert_eq!(drawn(&longest), [longest.clone()]);
        assert!(draw(&(longest + "a")).is_none());
    }

    #[test]
    fn an_image_without_a_code_reads_as_none() {
        assert!(read(include_bytes!("../assets/icons/icon.png")).is_empty());
        assert!(read(b"not a png").is_empty());
    }

    #[test]
    fn only_plain_web_links_can_open() {
        assert_eq!(link(" HTTPS://Example.com/a \n"), Some("HTTPS://Example.com/a"));
        assert_eq!(link("http://10.0.0.4:8080"), Some("http://10.0.0.4:8080"));
        for not in ["https://", "file:///etc/passwd", "javascript:alert(1)", "example.com", "see https://example.com", "https://a.com b", "https://a.com/\u{202e}moc.b"] {
            assert_eq!(link(not), None, "{not}");
        }
    }
}
