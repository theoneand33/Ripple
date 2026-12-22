//! Screen capture: a part of the screen the user selects, as PNG bytes, or every display whole.
//! Blocks until they finish or cancel, or allow it; call it off the UI thread.

use image::RgbImage;

use crate::pick::LIMIT;
use crate::platform::Screen;

/// A picture of each of `screens`, in their order, with nothing for the user to select. The first
/// time, Wayland desktops and macOS ask the user to allow it.
pub fn displays(screens: &[Screen]) -> Result<Vec<RgbImage>, String> {
    #[cfg(target_os = "linux")]
    {
        // XWayland's root window is black, so a Wayland session always asks the portal.
        if !crate::system::wayland_session() { return x11_displays(screens).map_err(|e| format!("Could not capture the screen: {e}")) }
        let png = portal(false).map_err(|e| format!("The desktop has no screenshot portal: {e}"))?
            .ok_or("The desktop didn't allow a screenshot. Allow Ripple to take screenshots in its privacy or app permission settings, then try again.")?;
        let whole = image::load_from_memory(&png).map_err(|e| format!("Could not read the screenshot: {e}"))?;
        cut(&whole.into_rgb8(), screens)
    }
    #[cfg(target_os = "macos")]
    { mac_displays(screens) }
    #[cfg(windows)]
    { screens.iter().map(windows_display).collect() }
}

/// Each display's part of `whole`, one picture of the desktop they share at any one scale.
#[cfg(any(target_os = "linux", test))]
fn cut(whole: &RgbImage, screens: &[Screen]) -> Result<Vec<RgbImage>, String> {
    let edge = |f: fn(&Screen) -> f64, pick: fn(f64, f64) -> f64| screens.iter().map(f).reduce(pick).unwrap_or(0.0);
    let (left, top) = (edge(|s| s.origin.0, f64::min), edge(|s| s.origin.1, f64::min));
    let (right, bottom) = (edge(|s| s.origin.0 + s.extent.0, f64::max), edge(|s| s.origin.1 + s.extent.1, f64::max));
    let (kx, ky) = (f64::from(whole.width()) / (right - left), f64::from(whole.height()) / (bottom - top));
    // Another shape is not the whole desktop: highlights would land in the wrong places.
    if screens.is_empty() || (kx / ky - 1.0).abs() >= 0.02 { return Err("The desktop's screenshot doesn't match the displays. Try again, or restart Ripple if you changed them.".into()) }
    Ok(screens.iter().map(|s| {
        let px = |v: f64, k: f64| (v * k).round() as u32;
        image::imageops::crop_imm(whole, px(s.origin.0 - left, kx), px(s.origin.1 - top, ky), px(s.extent.0, kx), px(s.extent.1, ky)).to_image()
    }).collect())
}

#[cfg(target_os = "linux")]
fn x11_displays(screens: &[Screen]) -> Result<Vec<RgbImage>, Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let root = x11rb::connection::Connection::setup(&conn).roots[screen].root;
    screens.iter().map(|s| x11_image(&conn, root, (s.origin.0 as i16, s.origin.1 as i16), (s.extent.0 as u16, s.extent.1 as u16))).collect()
}

/// Part of the root window: what is on screen there.
#[cfg(target_os = "linux")]
fn x11_image(conn: &x11rb::rust_connection::RustConnection, root: u32, (x, y): (i16, i16), (w, h): (u16, u16)) -> Result<RgbImage, Box<dyn std::error::Error>> {
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
    let image = conn.get_image(ImageFormat::Z_PIXMAP, root, x, y, w, h, !0)?.reply()?;
    // shortcut: reads 24/32-bit TrueColor pixels (B, G, R, X), as current X servers use; decode visuals for 16-bit or big-endian servers.
    if image.data.len() != usize::from(w) * usize::from(h) * 4 { return Err(format!("screen capture needs a 24-bit display, not {}-bit", image.depth).into()) }
    bgrx(u32::from(w), u32::from(h), &image.data).ok_or_else(|| "the X server sent a short image".into())
}

/// Rows of B, G, R, X pixels, top row first.
#[cfg(any(target_os = "linux", windows))]
fn bgrx(w: u32, h: u32, data: &[u8]) -> Option<RgbImage> { RgbImage::from_raw(w, h, data.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect()) }

/// macOS's `screencapture`, once per display. Without the permission it would show only the
/// wallpaper, so that is asked for first.
#[cfg(target_os = "macos")]
fn mac_displays(screens: &[Screen]) -> Result<Vec<RgbImage>, String> {
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPreflightScreenCaptureAccess() -> bool;
        fn CGRequestScreenCaptureAccess() -> bool;
    }
    // SAFETY: neither takes arguments. The request shows macOS's own prompt, once per app.
    if !unsafe { CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() } {
        return Err("Allow Ripple in System Settings, Privacy & Security, Screen & System Audio Recording, then reopen Ripple.".into());
    }
    let path = std::env::temp_dir().join(format!("ripple-display-{}.png", std::process::id()));
    screens.iter().map(|s| {
        // -x: no sound. -R: points on the desktop all displays share, so no guess at their order.
        let area = format!("-R{},{},{},{}", s.origin.0, s.origin.1, s.extent.0, s.extent.1);
        let done = std::process::Command::new("/usr/sbin/screencapture").args(["-x", "-t", "png", &area]).arg(&path).status().map_err(|e| e.to_string())?;
        let png = std::fs::read(&path);
        let _ = std::fs::remove_file(&path);
        if !done.success() { return Err("screencapture failed. Allow Ripple to record the screen in System Settings.".into()) }
        let image = png.map_err(|e| e.to_string()).and_then(|png| image::load_from_memory(&png).map_err(|e| e.to_string()));
        image.map(|i| i.into_rgb8()).map_err(|e| format!("Could not read the screenshot: {e}"))
    }).collect()
}

/// Copies one display off the desktop; Windows asks no permission for it.
#[cfg(windows)]
fn windows_display(s: &Screen) -> Result<RgbImage, String> {
    use windows_sys::Win32::Graphics::Gdi::{BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC, SRCCOPY, SelectObject};
    let (w, h) = (s.extent.0 as i32, s.extent.1 as i32);
    let mut info = BITMAPINFO::default();
    // A negative height stores the top row first.
    info.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..Default::default() };
    // SAFETY: every handle is released here, and the section's pixels, w * h * 4 bytes, are copied
    // before it is deleted. A null handle only makes the calls that take it fail.
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        let old = SelectObject(memory, bitmap);
        let copied = BitBlt(memory, 0, 0, w, h, screen, s.origin.0 as i32, s.origin.1 as i32, SRCCOPY) != 0 && GdiFlush() != 0;
        let image = if copied && !bits.is_null() { bgrx(w as u32, h as u32, std::slice::from_raw_parts(bits.cast::<u8>(), w as usize * h as usize * 4)) } else { None };
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
        image.ok_or_else(|| "Could not capture the screen".into())
    }
}

/// The selected part of the screen as a PNG; None when the user cancels.
pub fn capture() -> Result<Option<Vec<u8>>, String> {
    #[cfg(target_os = "linux")]
    {
        // The portal's selector works on Wayland too; plain X11 window managers may have none.
        match portal(true) {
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

/// xdg-desktop-portal's `Screenshot`, saved to a file the desktop names: `interactive` shows the
/// desktop's own selector; otherwise it is every display, once the user has allowed that.
#[cfg(target_os = "linux")]
fn portal(interactive: bool) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    use zbus::zvariant::Value;
    let options = std::collections::HashMap::from([("interactive", Value::from(interactive))]);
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
    use x11rb::protocol::xproto::{ConnectionExt as _, EventMask};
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
    let image = x11_image(&conn, root, (x0.min(x1), y0.min(y1)), (w, h))?;
    Ok(Some(png(image.width(), image.height(), &image)?))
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
    use super::{Screen, cut, dib_png};
    use image::{Rgb, RgbImage};

    fn screen(origin: (f64, f64), extent: (f64, f64)) -> Screen {
        Screen { name: String::new(), target: rune::DisplayTarget::Primary, size: (extent.0 as f32, extent.1 as f32), scale: 1.0, origin, extent, position: (0, 0), primary: false }
    }

    #[test]
    fn a_desktop_wide_shot_is_cut_into_its_displays() {
        // A small display left of and below the primary one, in a shot at twice the points.
        let screens = [screen((0.0, 0.0), (40.0, 30.0)), screen((-20.0, 10.0), (20.0, 10.0))];
        let whole = RgbImage::from_fn(120, 60, |x, y| if x >= 40 { Rgb([1, 0, 0]) } else if (20..40).contains(&y) { Rgb([2, 0, 0]) } else { Rgb([0; 3]) });
        let parts = cut(&whole, &screens).unwrap();
        assert_eq!(parts.iter().map(RgbImage::dimensions).collect::<Vec<_>>(), [(80, 60), (40, 20)]);
        assert!(parts[0].pixels().all(|p| p.0[0] == 1) && parts[1].pixels().all(|p| p.0[0] == 2));
    }

    #[test]
    fn a_shot_of_only_one_of_two_displays_is_refused() {
        let screens = [screen((0.0, 0.0), (40.0, 30.0)), screen((40.0, 0.0), (40.0, 30.0))];
        assert!(cut(&RgbImage::new(40, 30), &screens).is_err());
        assert!(cut(&RgbImage::new(40, 30), &[]).is_err(), "no displays known");
    }

    /// Prints what the OS lets `displays` see of a corner of the desktop, which depends on the
    /// machine. CI runs it on every OS with `-- --ignored probes`.
    #[test]
    #[ignore = "captures the real screen, and may ask for permission"]
    fn probes_capture_the_desktop() {
        match super::displays(&[screen((0.0, 0.0), (64.0, 48.0))]) {
            Ok(shots) => {
                let shot = &shots[0];
                println!("captured {:?}, middle pixel {:?}", shot.dimensions(), shot.get_pixel(shot.width() / 2, shot.height() / 2));
                assert_eq!((shots.len(), shot.width() * 48), (1, shot.height() * 64), "the area asked for, at any scale");
            }
            Err(e) => println!("not captured: {e}"),
        }
    }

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
