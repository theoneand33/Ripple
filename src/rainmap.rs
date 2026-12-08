//! The rain map: the last hour's radar around a place, as a few still pictures. The radar is
//! RainViewer's public API and the map under it OpenStreetMap's standard tiles; neither takes a key.
//! Blocking; callers run it off the UI thread.

use std::path::Path;
use std::time::{Duration, SystemTime};

use image::{Rgba, RgbaImage, imageops};
use rune::Pixels;

/// Each picture's size in pixels.
pub const SIZE: (u32, u32) = (448, 224);
/// Web Mercator's square world at zoom 7, RainViewer's deepest, in pixels: a place's region, about 300 km across in Europe.
const WORLD: i64 = 256 << 7;
/// Frames kept, ten minutes apart: the last hour. With at most 4 tiles each this stays well inside
/// RainViewer's 100 requests a minute.
const FRAMES: usize = 7;
/// How long a map tile is used before OpenStreetMap is asked whether it changed: the least its policy allows.
const KEEP: Duration = Duration::from_secs(7 * 86_400);
/// A map tile not asked about for this long goes: its place is no longer looked at.
const FORGET: Duration = Duration::from_secs(30 * 86_400);

pub struct Frame {
    /// When the radar saw this, in Unix seconds.
    pub at: i64,
    pub image: Pixels,
}

/// A place on the zoomed world, in pixels from its top left. The latitude stops where Web Mercator does.
fn project((lat, lon): (f64, f64)) -> (f64, f64) {
    let lat = lat.clamp(-85.051_128, 85.051_128).to_radians();
    let y = 0.5 - (std::f64::consts::FRAC_PI_4 + lat / 2.0).tan().ln() / std::f64::consts::TAU;
    (((lon + 180.0) / 360.0).rem_euclid(1.0) * WORLD as f64, y * WORLD as f64)
}

/// The picture's top left on the world: the place in its middle, though never past the world's top or bottom.
/// It may start left of the world, or end right of it: there the world repeats.
fn corner((x, y): (f64, f64)) -> (i64, i64) {
    let (w, h) = (i64::from(SIZE.0), i64::from(SIZE.1));
    (x.round() as i64 - w / 2, (y.round() as i64 - h / 2).clamp(0, WORLD - h))
}

/// One tile of the picture: its column and row in the tile grid, and where it goes in the picture.
#[derive(Debug, PartialEq)]
struct Tile { x: i64, y: i64, at: (i64, i64) }

/// The tiles, `size` pixels square, that cover the picture.
fn tiles((left, top): (i64, i64), size: i64) -> Vec<Tile> {
    let span = |from: i64, len: u32| from.div_euclid(size)..=(from + i64::from(len) - 1).div_euclid(size);
    span(top, SIZE.1).flat_map(|y| span(left, SIZE.0).map(move |x| Tile { x: x.rem_euclid(WORLD / size), y, at: (x * size - left, y * size - top) })).collect()
}

/// The tiles in one picture.
fn stitch(corner: (i64, i64), size: i64, get: impl Fn(&Tile) -> Option<RgbaImage>) -> Option<RgbaImage> {
    let mut whole = RgbaImage::new(SIZE.0, SIZE.1);
    for t in tiles(corner, size) { imageops::replace(&mut whole, &get(&t)?, t.at.0, t.at.1) }
    Some(whole)
}

/// A tile's pixels; None when it isn't an image of that size.
fn decode(bytes: &[u8], size: i64) -> Option<RgbaImage> {
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(size as u32), Some(size as u32));
    reader.limits(limits);
    reader.decode().ok().map(|i| i.into_rgba8()).filter(|i| i64::from(i.width()) == size && i64::from(i.height()) == size)
}

/// OpenStreetMap's light map as a dark grey one, so the radar's colours are the only ones; darker still where no radar reaches.
fn darken(map: &mut RgbaImage, unseen: &RgbaImage) {
    for (p, mask) in map.pixels_mut().zip(unseen.pixels()) {
        let ink = 1.0 - (0.3 * f32::from(p[0]) + 0.59 * f32::from(p[1]) + 0.11 * f32::from(p[2])) / 255.0;
        let grey = ((30.0 + 230.0 * ink) * if mask[3] > 127 { 0.4 } else { 1.0 }).min(255.0) as u8;
        *p = Rgba([grey, grey, grey, 255]);
    }
}

/// A white dot with a dark edge on the place.
fn pin(image: &mut RgbaImage, (x, y): (f64, f64)) {
    for (px, py, p) in image.enumerate_pixels_mut() {
        let d = (f64::from(px) + 0.5 - x).hypot(f64::from(py) + 0.5 - y);
        for (radius, shade) in [(6.0, 0.0), (4.0, 255.0)] {
            let cover = (radius + 0.5 - d).clamp(0.0, 1.0);
            for c in &mut p.0[..3] { *c = (f64::from(*c) * (1.0 - cover) + shade * cover) as u8 }
        }
    }
}

/// Where each part comes from.
struct Sources<'a> { geocoding: &'a str, radar: &'a str, map: &'a str }

/// The last hour's radar around `location` (as `net::place` takes it), oldest first. Map tiles are kept in `cache`.
pub fn load(location: &str, cache: Option<&Path>) -> Result<Vec<Frame>, String> {
    load_from(&Sources { geocoding: crate::net::GEOCODING, radar: "https://api.rainviewer.com", map: "https://tile.openstreetmap.org" }, location, cache)
}

fn load_from(from: &Sources, location: &str, cache: Option<&Path>) -> Result<Vec<Frame>, String> {
    let place = crate::net::place(from.geocoding, location).filter(|(lat, lon)| lat.is_finite() && lon.is_finite()).ok_or("Couldn't find this place. Check the location and your connection")?;
    // OpenStreetMap blocks clients that don't say which app they are and where to find its makers.
    let web: ureq::Agent = crate::net::config().user_agent(format!("Ripple/{} (+https://github.com/{})", env!("CARGO_PKG_VERSION"), crate::net::REPO))
        .timeout_global(Some(Duration::from_secs(10))).build().into();
    let maps = crate::net::get_json(web.get(format!("{}/public/weather-maps.json", from.radar))).ok_or("Couldn't reach RainViewer")?;
    let host = maps["host"].as_str().unwrap_or_default();
    let (x, y) = project(place);
    let corner = corner((x, y));
    let here = (x - corner.0 as f64, y - corner.1 as f64);
    // RainViewer's larger tiles one zoom out: the same pixels in fewer requests.
    let radar = |path: &str, look: &str| stitch(corner, 512, |t| {
        let mut res = web.get(format!("{host}{path}/512/6/{}/{}/{look}.png", t.x, t.y)).call().ok()?;
        if !res.status().is_success() { return None }
        decode(&res.body_mut().with_config().limit(4 * 1024 * 1024).read_to_vec().ok()?, 512)
    });
    let unseen = radar("/v2/coverage/0", "0/0_0").ok_or("Couldn't reach RainViewer")?;
    // Opaque where no radar reaches.
    if unseen.get_pixel(here.0 as u32, (here.1 as u32).min(SIZE.1 - 1))[3] > 127 { return Err("No weather radar covers this place".into()) }
    let mut map = stitch(corner, 256, |t| map_tile(&web, from.map, cache, t)).ok_or("Couldn't load the map from OpenStreetMap")?;
    darken(&mut map, &unseen);
    let past: Vec<(i64, &str)> = maps["radar"]["past"].as_array().into_iter().flatten().filter_map(|f| Some((f["time"].as_i64()?, f["path"].as_str()?))).collect();
    let frames: Vec<Frame> = std::thread::scope(|threads| {
        let loading: Vec<_> = past[past.len().saturating_sub(FRAMES)..].iter().map(|&(at, path)| threads.spawn({
            let (map, radar) = (&map, &radar);
            move || {
                // Universal Blue, the one colour scheme left; smoothed, with snow in its own colours.
                let rain = radar(path, "2/1_1")?;
                let mut image = map.clone();
                imageops::overlay(&mut image, &rain, 0, 0);
                pin(&mut image, here);
                Some(Frame { at, image: Pixels::from_rgba(SIZE.0, SIZE.1, image.into_raw()) })
            }
        })).collect();
        // A frame with a tile missing would look dry there: it is left out.
        loading.into_iter().filter_map(|t| t.join().ok().flatten()).collect()
    });
    if frames.is_empty() { Err("Couldn't load the radar from RainViewer".into()) } else { Ok(frames) }
}

/// A map tile, from `cache` while it is fresh. An older one is used again when OpenStreetMap says
/// it hasn't changed, or can't be reached.
fn map_tile(web: &ureq::Agent, base: &str, cache: Option<&Path>, t: &Tile) -> Option<RgbaImage> {
    let file = cache.map(|dir| dir.join(format!("7-{}-{}.png", t.x, t.y)));
    let tag = file.as_ref().map(|f| f.with_extension("etag"));
    // An unreadable file is as good as none.
    let kept = file.as_ref().and_then(|f| decode(&std::fs::read(f).ok()?, 256));
    if kept.is_some() && file.as_ref().is_some_and(|f| age(f) < KEEP) { return kept }
    let mut req = web.get(format!("{base}/7/{}/{}.png", t.x, t.y));
    if kept.is_some() && let Some(etag) = tag.as_ref().and_then(|t| std::fs::read_to_string(t).ok()).filter(|t| !t.is_empty()) { req = req.header("if-none-match", etag) }
    let Ok(mut res) = req.call() else { return kept };
    if res.status().as_u16() == 304 {
        // Fresh again from now.
        if let Some(f) = file && let Ok(f) = std::fs::File::options().append(true).open(f) { let _ = f.set_modified(SystemTime::now()); }
        return kept;
    }
    let bytes = if res.status().is_success() { res.body_mut().with_config().limit(1024 * 1024).read_to_vec().ok() } else { None };
    let Some((bytes, tile)) = bytes.and_then(|b| decode(&b, 256).map(|t| (b, t))) else { return kept };
    if let (Some(file), Some(tag)) = (file, tag) {
        // The old tag goes first: with the new tile it would say "unchanged" of another picture.
        let _ = std::fs::remove_file(&tag);
        let etag = res.headers().get("etag").and_then(|v| v.to_str().ok()).unwrap_or_default();
        if let Err(e) = crate::paths::write_atomic(&file, &bytes).and_then(|()| crate::paths::write_atomic(&tag, etag)) { eprintln!("Ripple: could not keep a map tile: {e}") }
        forget(file.parent());
    }
    Some(tile)
}

fn age(file: &Path) -> Duration {
    // A time ahead of the clock (it was set back) counts as old, so such a tile can't stay for ever.
    std::fs::metadata(file).and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).unwrap_or(Duration::MAX)
}

/// Removes the tiles of places no longer looked at.
fn forget(dir: Option<&Path>) {
    for file in dir.and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.path()) {
        if file.extension().is_some_and(|e| e == "png") && age(&file) > FORGET {
            let _ = std::fs::remove_file(file.with_extension("etag"));
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::testserver::{Request, Response, serve_bytes};

    #[test]
    fn places_project_to_web_mercator() {
        assert_eq!(project((0.0, 0.0)), (16384.0, 16384.0));
        // Paris is in tile 7/64/44, by OpenStreetMap's own formula.
        let (x, y) = project((48.8566, 2.3522));
        assert_eq!((x as i64 / 256, y as i64 / 256), (64, 44));
        let (_, north) = project((90.0, 0.0));
        let (_, south) = project((-90.0, 0.0));
        assert!(north.abs() < 0.1 && (south - WORLD as f64).abs() < 0.1, "the poles stop at the edges: {north} {south}");
        assert_eq!(project((0.0, 180.0)).0, project((0.0, -180.0)).0, "one meridian");
        assert!((project((0.0, 190.0)).0 - project((0.0, -170.0)).0).abs() < 1e-6, "a longitude past the date line wraps");
    }

    #[test]
    fn tiles_cover_the_picture_and_wrap_at_the_date_line() {
        // Taveuni, Fiji, on the date line: the last columns, then the first.
        for lon in [179.99, -179.99] {
            for (size, n) in [(256, 128), (512, 64)] {
                let t = tiles(corner(project((-16.8, lon))), size);
                let xs: Vec<i64> = t.iter().map(|t| t.x).collect();
                assert!(xs.contains(&(n - 1)) && xs.contains(&0), "{lon} {size}: {xs:?}");
                let (last, first) = (t.iter().find(|t| t.x == n - 1).unwrap(), t.iter().find(|t| t.x == 0).unwrap());
                assert_eq!(first.at.0 - last.at.0, size, "side by side");
            }
        }
        for place in [(0.0, 0.0), (48.8566, 2.3522), (90.0, 0.0), (-90.0, 180.0), (78.2, 15.6), (-16.8, -179.99)] {
            let t = tiles(corner(project(place)), 256);
            let covered: i64 = t.iter().map(|t| {
                assert!((0..128).contains(&t.x) && (0..128).contains(&t.y), "{place:?}: {t:?}");
                let part = |at: i64, len: u32| (at + 256).min(i64::from(len)) - at.max(0);
                part(t.at.0, SIZE.0) * part(t.at.1, SIZE.1)
            }).sum();
            assert_eq!(covered, i64::from(SIZE.0 * SIZE.1), "{place:?}: no gaps and nothing twice");
            assert!(t.len() <= 6 && tiles(corner(project(place)), 512).len() <= 4);
        }
    }

    fn png(size: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        RgbaImage::from_pixel(size, size, Rgba(color)).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// A server of every source, where radar covers the place if `covered`; it notes each path asked for.
    fn server(covered: bool) -> (String, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, host) = (asked.clone(), Arc::new(Mutex::new(String::new())));
        let own = host.clone();
        let base = serve_bytes(move |r: &Request| {
            log.lock().unwrap().push(r.path.clone());
            let ok = |body| Response { status: 200, headers: vec![("etag".into(), "\"one\"".into())], body };
            let gone = |status| Response { status, headers: vec![], body: Vec::new() };
            if r.path == "/public/weather-maps.json" {
                let past: Vec<_> = (0..13).map(|i| serde_json::json!({ "time": 600 * i, "path": format!("/frame/{i}") })).collect();
                return ok(serde_json::json!({ "host": *own.lock().unwrap(), "radar": { "past": past } }).to_string().into_bytes());
            }
            if r.path.starts_with("/v2/coverage/0/512/6/") { return ok(png(512, [0, 0, 0, if covered { 0 } else { 255 }])) }
            // One frame's tiles are missing.
            if r.path.starts_with("/frame/8/") { return gone(404) }
            if r.path.starts_with("/frame/") && r.path.ends_with("/2/1_1.png") { return ok(png(512, [0, 0, 255, 255])) }
            if r.path.starts_with("/7/") {
                assert!(r.header("user-agent").unwrap().starts_with("Ripple/") && r.header("user-agent").unwrap().contains("github.com"));
                return if r.header("if-none-match") == Some("\"one\"") { gone(304) } else { ok(png(256, [255, 255, 255, 255])) };
            }
            gone(404)
        });
        *host.lock().unwrap() = base.clone();
        (base, asked)
    }

    fn fetch(base: &str, cache: Option<&Path>) -> Result<Vec<Frame>, String> {
        load_from(&Sources { geocoding: base, radar: base, map: base }, "48.8566,2.3522", cache)
    }

    #[test]
    fn the_last_hour_is_drawn_over_the_map_without_frames_that_failed() {
        let (base, _) = server(true);
        let frames = fetch(&base, None).unwrap();
        assert_eq!(frames.iter().map(|f| f.at / 600).collect::<Vec<_>>(), [6, 7, 9, 10, 11, 12], "oldest first");
        let pixels = frames[0].image.rgba();
        assert_eq!(pixels[..4], [0, 0, 255, 255], "rain over the map");
        let middle = ((SIZE.1 / 2 * SIZE.0 + SIZE.0 / 2) * 4) as usize;
        assert_eq!(pixels[middle..middle + 4], [255, 255, 255, 255], "the pin over the rain");
    }

    #[test]
    fn a_place_no_radar_reaches_and_a_dead_network_say_so() {
        let (base, asked) = server(false);
        assert_eq!(fetch(&base, None).err().unwrap(), "No weather radar covers this place");
        assert!(!asked.lock().unwrap().iter().any(|p| p.starts_with("/7/") || p.starts_with("/frame/")), "nothing more is asked for");
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert_eq!(fetch(&format!("http://{closed}"), None).err().unwrap(), "Couldn't reach RainViewer");
        assert!(load_from(&Sources { geocoding: &base, radar: &base, map: &base }, "nan,nan", None).err().unwrap().starts_with("Couldn't find this place"));
    }

    #[test]
    fn map_tiles_are_kept_a_week_then_checked_and_old_places_go() {
        let dir = std::env::temp_dir().join(format!("ripple-map-{}", std::process::id()));
        let (base, asked) = server(true);
        let maps = || std::mem::take(&mut *asked.lock().unwrap()).into_iter().filter(|p| p.starts_with("/7/")).count();
        let aged = |days: u64| for f in std::fs::read_dir(&dir).unwrap().flatten() { std::fs::File::options().append(true).open(f.path()).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 86_400)).unwrap() };
        assert!(fetch(&base, Some(&dir)).is_ok());
        let count = maps();
        assert!(count > 0 && fetch(&base, Some(&dir)).is_ok() && maps() == 0, "kept");
        aged(8);
        assert!(fetch(&base, Some(&dir)).is_ok());
        assert_eq!(maps(), count, "asked whether they changed");
        assert!(fetch(&base, Some(&dir)).is_ok() && maps() == 0, "unchanged: fresh again");
        // A cut-off file is fetched again, and the write clears out a place not looked at for a month.
        aged(1);
        let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|e| e == "png")).collect();
        files.sort();
        std::fs::write(&files[0], b"half").unwrap();
        std::fs::copy(&files[1], dir.join("7-1-1.png")).unwrap();
        std::fs::File::options().append(true).open(dir.join("7-1-1.png")).unwrap().set_modified(SystemTime::now() - Duration::from_secs(31 * 86_400)).unwrap();
        assert!(fetch(&base, Some(&dir)).is_ok() && maps() == 1);
        let old = dir.join("7-1-1.png").exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!old);
    }
}
