//! QR codes in an image: what one says, and whether that is a web link. Blocks; call it off the
//! UI thread.

/// What the first readable QR code in a PNG says; None when it holds none.
pub fn read(png: &[u8]) -> Option<String> {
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
    decode(w, h, grey).or_else(|| decode(w, h, |x, y| 255 - grey(x, y)))
}

fn decode(w: usize, h: usize, grey: impl FnMut(usize, usize) -> u8) -> Option<String> {
    rqrr::PreparedImage::prepare_from_greyscale(w, h, grey).detect_grids().iter().find_map(|g| g.decode().ok()).map(|(_, says)| says).filter(|says| !says.is_empty())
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

    /// A code saying `says`, 4 pixels a module, drawn in `dark` on `light`.
    fn png_of(says: &str, color: png::ColorType, dark: &[u8], light: &[u8]) -> Vec<u8> {
        const SCALE: usize = 4;
        const QUIET: usize = 4;
        let code = qrcode::QrCode::new(says).unwrap();
        let side = (code.width() + 2 * QUIET) * SCALE;
        let on = |x: usize, y: usize| {
            let at = |v: usize| (v / SCALE).checked_sub(QUIET).filter(|v| *v < code.width());
            at(x).zip(at(y)).is_some_and(|(x, y)| code[(x, y)] == qrcode::Color::Dark)
        };
        let pixels: Vec<u8> = (0..side * side).flat_map(|i| if on(i % side, i / side) { dark } else { light }).copied().collect();
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, side as u32, side as u32);
        encoder.set_color(color);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        out
    }

    #[test]
    fn codes_read_in_any_colours_and_either_way_round() {
        let says = "https://example.com/menu?table=4";
        assert_eq!(read(&png_of(says, png::ColorType::Rgb, &[20, 30, 90], &[250, 250, 240])).as_deref(), Some(says));
        assert_eq!(read(&png_of(says, png::ColorType::Rgba, &[255, 255, 255, 255], &[0, 0, 0, 255])).as_deref(), Some(says), "light on dark");
        assert_eq!(read(&png_of("WIFI:S:Café;;", png::ColorType::Grayscale, &[0], &[255])).as_deref(), Some("WIFI:S:Café;;"));
    }

    #[test]
    fn an_image_without_a_code_reads_as_none() {
        assert_eq!(read(include_bytes!("../assets/icons/icon.png")), None);
        assert_eq!(read(b"not a png"), None);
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
