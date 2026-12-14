//! Screen capture: a part of the screen the user selects, as PNG bytes. Blocks until they finish
//! or cancel; call it off the UI thread.

use crate::pick::LIMIT;

/// The selected part of the screen as a PNG; None when the user cancels.
pub fn capture() -> Result<Option<Vec<u8>>, String> {
    #[cfg(target_os = "linux")]
    {
        // The portal's selector works on Wayland too; plain X11 window managers may have none.
        match portal() {
            Ok(shot) => Ok(shot),
            Err(_) if !crate::system::wayland_session() => x11().map_err(|e| e.to_string()),
            Err(e) => Err(format!("The desktop has no screenshot portal: {e}")),
        }
    }
    #[cfg(target_os = "macos")]
    { mac() }
    #[cfg(windows)]
    { windows() }
}

/// xdg-desktop-portal's interactive `Screenshot`: the desktop shows its own selector and saves
/// the shot to a file it names.
#[cfg(target_os = "linux")]
fn portal() -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    use zbus::zvariant::Value;
    let options = std::collections::HashMap::from([("interactive", Value::from(true))]);
    let Some(results) = crate::portal::screenshot("Screenshot", options, LIMIT)? else { return Ok(None) };
    let Some(uri) = results.get("uri") else { return Ok(None) };
    let uri: String = uri.try_clone()?.try_into()?;
    let path = uri.strip_prefix("file://").map(crate::url::percent_decode).ok_or("the portal saved the shot outside the file system")?;
    let png = std::fs::read(&path)?;
    // The shot is ours to read once: don't leave it in the user's Pictures folder.
    let _ = std::fs::remove_file(&path);
    Ok(Some(png))
}

/// Drag a rectangle with a crosshair; a key or another button cancels. X11 draws no band while
/// dragging: that needs a window of its own, and a compositor hides drawing on the root.
#[cfg(target_os = "linux")]
fn x11() -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt as _, EventMask, ImageFormat};
    let (conn, screen) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen].root;
    if !crate::pick::grab_x11(&conn, root, EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE)? { return Ok(None) }
    // Polled, as x11rb's wait has no deadline.
    let start = std::time::Instant::now();
    let mut from = None;
    let span = loop {
        match conn.poll_for_event()? {
            Some(Event::ButtonPress(e)) if e.detail == 1 => from = Some((e.root_x, e.root_y)),
            Some(Event::ButtonRelease(e)) if e.detail == 1 => break from.map(|a| (a, (e.root_x, e.root_y))),
            Some(Event::ButtonPress(_) | Event::KeyPress(_)) => break None,
            Some(_) => {}
            None if start.elapsed() > LIMIT => break None,
            None => std::thread::sleep(std::time::Duration::from_millis(10)),
        }
    };
    conn.ungrab_keyboard(x11rb::CURRENT_TIME)?;
    conn.ungrab_pointer(x11rb::CURRENT_TIME)?;
    conn.flush()?;
    let Some(((x0, y0), (x1, y1))) = span else { return Ok(None) };
    let (w, h) = (x0.abs_diff(x1), y0.abs_diff(y1));
    if w < 4 || h < 4 { return Ok(None) }
    let image = conn.get_image(ImageFormat::Z_PIXMAP, root, x0.min(x1), y0.min(y1), w, h, !0)?.reply()?;
    // shortcut: reads 24/32-bit TrueColor pixels (B, G, R, X), as current X servers use; decode visuals for 16-bit or big-endian servers.
    if image.data.len() != usize::from(w) * usize::from(h) * 4 { return Err(format!("screen capture needs a 24-bit display, not {}-bit", image.depth).into()) }
    let rgb: Vec<u8> = image.data.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
    Ok(Some(png(u32::from(w), u32::from(h), &rgb)?))
}

/// macOS's own `screencapture`, in its interactive mode: drag a rectangle, Space for a window.
#[cfg(target_os = "macos")]
fn mac() -> Result<Option<Vec<u8>>, String> {
    let path = std::env::temp_dir().join(format!("ripple-shot-{}.png", std::process::id()));
    // -i: select, -x: no sound. It writes nothing when the user presses Escape.
    let mut child = std::process::Command::new("/usr/sbin/screencapture").args(["-i", "-x", "-t", "png"]).arg(&path).spawn().map_err(|e| e.to_string())?;
    // Polled, as a child has no wait with a deadline; a selector left open is closed at LIMIT.
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? { break status }
        if start.elapsed() > LIMIT { let _ = child.kill(); let _ = child.wait(); return Ok(None) }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    if !status.success() { return Err("screencapture failed. Allow Ripple to record the screen in System Settings.".into()) }
    let png = std::fs::read(&path).ok();
    let _ = std::fs::remove_file(&path);
    Ok(png)
}

/// Windows' own Snip & Sketch selector (`ms-screenclip:`), which puts the snip on the
/// clipboard: wait for the clipboard's next change, then read the bitmap from it.
#[cfg(windows)]
fn windows() -> Result<Option<Vec<u8>>, String> {
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE};
    const CF_DIB: u32 = 8;
    // SAFETY: a plain counter query.
    let before = unsafe { GetClipboardSequenceNumber() };
    std::process::Command::new("explorer.exe").arg("ms-screenclip:").spawn().map_err(|e| e.to_string())?;
    // The selector gives no cancellation result. Observe Escape as well as the clipboard so a
    // canceled selection cannot consume a later screenshot the user takes independently.
    let start = Instant::now();
    loop {
        // SAFETY: a plain virtual-key query; the high bit says Escape is held now.
        if unsafe { GetAsyncKeyState(i32::from(VK_ESCAPE)) } < 0 { return Ok(None) }
        // SAFETY: as above.
        if unsafe { GetClipboardSequenceNumber() } != before { break }
        if start.elapsed() > LIMIT { return Ok(None) }
        std::thread::sleep(Duration::from_millis(10));
    }
    // The first change is the snip's; anything else (text copied meanwhile) is not a snip.
    // SAFETY: a plain format query.
    if unsafe { IsClipboardFormatAvailable(CF_DIB) } == 0 { return Ok(None) }
    // SAFETY: the clipboard is opened and closed on this thread; the global memory is locked
    // only while copied, and its size bounds the copy.
    let dib = unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 { return Err("Could not open the clipboard".into()) }
        let handle = GetClipboardData(CF_DIB);
        let data = if handle.is_null() { None } else {
            let p = GlobalLock(handle).cast::<u8>();
            let copy = (!p.is_null()).then(|| std::slice::from_raw_parts(p, GlobalSize(handle)).to_vec());
            GlobalUnlock(handle);
            copy
        };
        CloseClipboard();
        data
    };
    let dib = dib.ok_or("The snip held no image")?;
    dib_png(&dib).map(Some).ok_or_else(|| "The snip's image format is not supported".into())
}

/// A clipboard DIB (BITMAPINFOHEADER, then 24- or 32-bit rows) as a PNG.
#[cfg(any(windows, test))]
fn dib_png(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(dib.get(i..i + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    let (w, h) = (u32_at(4)? as i32, u32_at(8)? as i32);
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    if w <= 0 || h == 0 || !matches!(bits, 24 | 32) { return None }
    // BI_BITFIELDS with the plain header keeps its three colour masks after it.
    let start = header + if compression == 3 && header == 40 { 12 } else { 0 };
    let (w, rows) = (w as usize, h.unsigned_abs() as usize);
    let px = usize::from(bits / 8);
    let stride = w.checked_mul(px)?.div_ceil(4) * 4;
    // The header comes from another app: check its size against the pixels there really are.
    if dib.len() < start.checked_add(stride.checked_mul(rows)?)? { return None }
    let mut rgb = Vec::with_capacity(w * rows * 3);
    for y in 0..rows {
        // A positive height stores the bottom row first.
        let row = if h > 0 { rows - 1 - y } else { y };
        let line = dib.get(start + row * stride..start + row * stride + w * px)?;
        rgb.extend(line.chunks_exact(px).flat_map(|p| [p[2], p[1], p[0]]));
    }
    png(w as u32, rows as u32, &rgb).ok()
}

/// RGB rows as a PNG.
#[cfg(any(target_os = "linux", windows, test))]
fn png(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>, png::EncodingError> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header()?.write_image_data(rgb)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::dib_png;

    fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let mut reader = png::Decoder::new(std::io::Cursor::new(png)).read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        (info.width, info.height, buf[..info.buffer_size()].to_vec())
    }

    fn header(w: i32, h: i32, bits: u16) -> Vec<u8> {
        let mut d = vec![0; 40];
        d[0..4].copy_from_slice(&40u32.to_le_bytes());
        d[4..8].copy_from_slice(&w.to_le_bytes());
        d[8..12].copy_from_slice(&h.to_le_bytes());
        d[14..16].copy_from_slice(&bits.to_le_bytes());
        d
    }

    #[test]
    fn a_bottom_up_24_bit_dib_reads_top_row_first() {
        // 1x2, rows padded to 4 bytes: bottom row blue, top row red (stored B, G, R).
        let mut d = header(1, 2, 24);
        d.extend([255, 0, 0, 0, 0, 0, 255, 0]);
        assert_eq!(decode(&dib_png(&d).unwrap()), (1, 2, vec![255, 0, 0, 0, 0, 255]));
    }

    #[test]
    fn a_top_down_32_bit_dib_keeps_its_order_and_drops_alpha() {
        let mut d = header(2, -1, 32);
        d.extend([0, 255, 0, 255, 1, 2, 3, 255]);
        assert_eq!(decode(&dib_png(&d).unwrap()), (2, 1, vec![0, 255, 0, 3, 2, 1]));
    }

    #[test]
    fn a_bitfields_dib_skips_its_colour_masks() {
        let mut d = header(1, -1, 32);
        d[16..20].copy_from_slice(&3u32.to_le_bytes());
        d.extend([0, 0, 0xff, 0, 0, 0xff, 0, 0, 0xff, 0, 0, 0]);
        d.extend([10, 20, 30, 0]);
        assert_eq!(decode(&dib_png(&d).unwrap()), (1, 1, vec![30, 20, 10]));
    }

    #[test]
    fn unsupported_or_cut_short_dibs_are_refused() {
        let mut huge = header(i32::MAX, i32::MAX, 32);
        huge.extend([0; 8]);
        assert!(dib_png(&huge).is_none(), "a size beyond the pixels given is refused, not allocated");
        assert!(dib_png(&header(1, 1, 8)).is_none());
        assert!(dib_png(&header(4, 4, 32)).is_none(), "no pixels after the header");
    }
}
