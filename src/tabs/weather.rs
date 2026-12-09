//! Weather: now, the next 24 hours, and the next five days, from Open-Meteo for the city
//! picked here, of those saved in Settings. Its rain map (`rainmap.rs`) is loaded only once the user opens it.

use rune::time::LocalTime;
use rune::{Color, El, SurfaceFit, Tx, col, el, icon, row, text};

use super::{Scrolls, accent, card, chip_button, clip, empty, pill, shows, tool};
use crate::config::Tab;
use crate::date::{format_date, hour_label};
use crate::icons;
use crate::island::Island;
use crate::rainmap::Frame;

/// Seconds each frame shows while the map plays.
const STEP: f64 = 0.5;
/// Seconds until the map is loaded again: RainViewer adds a frame every ten minutes.
const FRESH: i64 = 600;

#[derive(Default)]
pub struct RainMap {
    pub open: bool,
    /// The location the frames are of, or are being loaded for.
    pub place: String,
    /// The frames, oldest first, or why there are none; None while they load.
    pub frames: Option<Result<Vec<Frame>, String>>,
    /// The frame showing.
    pub frame: usize,
    /// When playing moves to the next frame; None while it doesn't play.
    pub next_at: Option<f64>,
    loading: bool,
    /// When the frames were last asked for (Unix seconds).
    loaded_at: i64,
    /// The location at the last second, so one being typed in Settings isn't looked up letter by letter.
    seen: String,
}

impl RainMap {
    /// The forecast shows again. The frames stay for the next time, while they are fresh.
    pub fn close(&mut self) { (self.open, self.next_at) = (false, None) }

    fn last(&self) -> usize { match &self.frames { Some(Ok(f)) => f.len().saturating_sub(1), _ => 0 } }

    fn fresh(&self, place: &str) -> bool { self.place == place && (self.loading || (0..FRESH).contains(&(crate::date::now_secs() - self.loaded_at))) }

    /// Takes on what came for `place`, unless the map has moved on to another: the newest frame shows.
    fn got(&mut self, place: &str, frames: Result<Vec<Frame>, String>) {
        if self.place != place { return }
        (self.loading, self.frames, self.next_at) = (false, Some(frames), None);
        self.frame = self.last();
    }

    fn step(&mut self, by: isize) {
        self.next_at = None;
        self.frame = self.frame.saturating_add_signed(by).min(self.last());
    }

    /// Plays once up to the newest frame, from the oldest when it already shows the newest; or pauses.
    fn play(&mut self, now: f64) {
        if self.next_at.take().is_some() || self.last() == 0 { return }
        if self.frame >= self.last() { self.frame = 0 }
        self.next_at = Some(now + STEP);
    }

    fn advance(&mut self, now: f64) -> bool {
        if self.next_at.is_none_or(|at| now < at) { return false }
        self.frame = (self.frame + 1).min(self.last());
        self.next_at = (self.frame < self.last()).then_some(now + STEP);
        true
    }
}

impl Island {
    fn rain_toggle(&mut self) {
        if self.rain.open { return self.rain.close() }
        self.rain.open = true;
        if !self.rain.fresh(self.cfg.location.trim()) || matches!(self.rain.frames, Some(Err(_))) { self.rain_reload() }
        self.rain.frame = self.rain.last();
    }

    /// Loads the map with nothing of the last one showing meanwhile.
    fn rain_reload(&mut self) {
        self.rain.frames = None;
        self.rain_load();
    }

    fn rain_load(&mut self) {
        let place = self.cfg.location.trim().to_string();
        let Some(me) = self.me.clone() else { return };
        let r = &mut self.rain;
        if r.place != place { r.frames = None }
        (r.place, r.seen) = (place.clone(), place.clone());
        (r.loading, r.loaded_at) = (true, crate::date::now_secs());
        let cache = self.store.dir().map(|d| d.join("map"));
        me.spawn({ let place = place.clone(); move || crate::rainmap::load(&place, cache.as_deref()) }, move |s, frames| s.rain.got(&place, frames));
    }

    /// Once a second: an open map follows the location, and loads again once a newer frame is due.
    pub fn rain_tick(&mut self) {
        if !self.rain.open || !shows(self, Tab::Weather) { return }
        let place = self.cfg.location.trim();
        let settled = self.rain.seen == place;
        if !settled { self.rain.seen = place.into() }
        if settled && !place.is_empty() && !self.rain.fresh(place) && self.rain.next_at.is_none() { self.rain_load() }
    }

    /// Before every frame: plays on, or stops once the map is out of sight.
    pub fn rain_poll(&mut self, now: f64) -> bool {
        if self.rain.next_at.is_none() { return false }
        if !shows(self, Tab::Weather) { self.rain.next_at = None; return false }
        self.rain.advance(now)
    }
}

/// The map with its buttons and, as both services ask, their names linked to their sites.
fn map(s: &Island) -> El {
    // Another place's frames don't show: the tick loads this one's.
    let frames = match s.rain.frames.as_ref().filter(|_| s.rain.place == s.cfg.location.trim()) {
        None => return empty(s, "Loading the rain map…"),
        Some(Err(e)) => return col().w_full().gap(12.0).items_center().child(empty(s, e)).child(pill(s, "rain-retry", "Try again").on_press(Island::rain_reload)),
        Some(Ok(frames)) => frames,
    };
    let Some(frame) = frames.get(s.rain.frame) else { return el() };
    let t = LocalTime::at(frame.at * 1000);
    let time = crate::date::clock(t.hour, t.minute, s.cfg.hour12);
    // The map is dark in every theme, so what lies on it is white.
    let plate = Color::BLACK.alpha(0.7);
    let on_map = |key: &str, glyph, label: &str| el().key(key).role("button").label(label).focusable(true)
        .size(28.0, 28.0).center().radius(s.cfg.radius(14.0)).hover(Color::WHITE.alpha(0.18)).press(Color::WHITE.alpha(0.26)).press_scale(0.97)
        .child(icon(glyph, 14.0).color(Color::WHITE).a11y_hidden());
    let playing = s.rain.next_at.is_some();
    let controls = row().key("rain-controls").role("group").label("Radar time").pin(Some(8.0), Some(8.0), None, None).pr(12.0).gap(2.0).center_y().radius(s.cfg.radius(14.0)).fill(plate)
        .child(on_map("rain-back", &icons::CHEVRON_LEFT, "10 minutes earlier").on_press(|s: &mut Island| s.rain.step(-1)))
        .child(on_map("rain-play", if playing { &icons::PAUSE } else { &icons::PLAY }, if playing { "Pause" } else { "Play the last hour" })
            .on_press_tx(|s: &mut Island, tx: &mut Tx| { s.rain.play(tx.clock()); if let Some(at) = s.rain.next_at { tx.wake_at(at) } }))
        .child(on_map("rain-forward", &icons::CHEVRON_RIGHT, "10 minutes later").on_press(|s: &mut Island| s.rain.step(1)))
        .child(text(&time).key("rain-time").font(s.cfg.font(12.0, 700.0).features("'tnum' 1")).color(Color::WHITE).single_line().pl(4.0));
    let credit = |key: &str, name: &str, url: &'static str| el().key(key).role("link").label(name).focusable(true).px(4.0).radius(s.cfg.radius(6.0)).hover(Color::WHITE.alpha(0.18)).press(Color::WHITE.alpha(0.26))
        .child(text(name).font(s.cfg.font(10.0, 500.0).lh(16.0)).color(Color::WHITE).single_line().a11y_hidden())
        .on_press(move |_: &mut Island| crate::system::open_external(url));
    let credits = row().key("rain-credits").pin(None, None, Some(8.0), Some(8.0)).px(4.0).radius(s.cfg.radius(8.0)).fill(plate)
        .child(credit("rain-credit-radar", "Weather data by RainViewer", "https://www.rainviewer.com/"))
        .child(credit("rain-credit-map", "© OpenStreetMap contributors", "https://www.openstreetmap.org/copyright"));
    el().key("rain-map").w_full().grow(1.0).min_h(0.0).radius(s.cfg.radius(16.0)).clip_rounded(s.cfg.radius(16.0))
        .child(el().key("rain-picture").role("img").label(format!("Rain radar around {} at {time}", s.rain.place)).pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).pixels_fit(&frame.image, SurfaceFit::Fill))
        .child(controls).child(credits)
}

impl Island {
    /// Shows a saved city's weather everywhere Ripple uses it.
    pub fn weather_pick(&mut self, city: &str) {
        if self.cfg.location == city { return }
        self.save(|c| c.location = city.into());
        self.location_changed();
    }
}

/// The city shown, or with several saved, a chip for each.
fn places(s: &Island) -> El {
    let fg = s.cfg.text();
    if s.cfg.locations.len() < 2 {
        return text(&s.cfg.location).font(s.cfg.font(14.0, 500.0)).color(fg.alpha(0.55 * fg.a)).grow(1.0).min_w(0.0).truncate();
    }
    let mut chips = row().key("cities").role("group").label("City").gap(6.0);
    for city in &s.cfg.locations {
        let (on, pick) = (*city == s.cfg.location, city.clone());
        chips = chips.child(chip_button(s, &format!("city-{city}"), &clip(city, 18), accent::blue(), on).role("button").label(city.clone()).checked(on)
            .on_press(move |s: &mut Island| s.weather_pick(&pick)));
    }
    el().key("cities-scroll").grow(1.0).min_w(0.0).scroll_x().scroll_edge_fade(10.0).child(chips)
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    let muted = fg.alpha(0.55 * fg.a);
    let root = col().key("weather").w_full().h_full().px(16.0).pt(14.0).pb(14.0).gap(12.0);
    if s.cfg.location.is_empty() { return root.child(empty(s, "Set a location in Settings → Weather")) }
    let w = &s.weather;
    let now = row().key("weather-now").w_full().gap(10.0).center_y()
        .child(icon(icons::weather(w.code), 28.0).color(fg))
        .child(text(w.temp.map_or("??º".to_string(), |t| format!("{t}º"))).font(s.cfg.font(32.0, 700.0).features("'tnum' 1")).color(fg))
        .child(places(s))
        .child(tool(s, "rain-toggle", if s.rain.open { &icons::SUN } else { &icons::MAP }, if s.rain.open { "Show the forecast" } else { "Show the rain map" }).on_press(Island::rain_toggle));
    if s.rain.open { return root.child(now).child(map(s)) }
    if w.days.is_empty() { return root.child(now).child(empty(s, "Loading the forecast…")) }
    // The user's clock, as the rain alert's time is.
    let mut hours = row().key("hours").role("list").label("Next 24 hours").gap(2.0);
    for h in &w.hours {
        let time = hour_label(LocalTime::at(h.at * 1000).hour, s.cfg.hour12);
        hours = hours.child(
            col().key(format!("hour-{}", h.at)).role("listitem").label(format!("{time}: {}º", h.temp)).w(48.0).gap(6.0).items_center()
                .child(text(time).font(s.cfg.font(11.0, 600.0).features("'tnum' 1")).color(muted).single_line().a11y_hidden())
                .child(icon(icons::weather(h.code), 18.0).color(fg).a11y_hidden())
                .child(text(format!("{}º", h.temp)).font(s.cfg.font(13.0, 700.0).features("'tnum' 1")).color(fg).a11y_hidden()),
        );
    }
    let hours = el().key("hours-scroll").w_full().py(8.0).radius(s.cfg.radius(16.0)).fill(card(fg)).scroll_x().scroll_edge_fade(10.0).child(hours);
    let mut days = row().key("forecast").role("list").label("Forecast").w_full().gap(8.0);
    for d in &w.days {
        let (y, m, day) = d.date;
        let date = format_date(y, m, day);
        let weekday = crate::date::weekday_name(y, m, day);
        days = days.child(
            col().key(format!("day-{y}-{m}-{day}")).role("listitem").label(format!("{date}: high {}º, low {}º", d.high, d.low))
                .w(0.0).grow(1.0).py(10.0).gap(6.0).items_center().radius(s.cfg.radius(16.0)).fill(card(fg))
                .child(text(weekday).font(s.cfg.font(12.0, 600.0)).color(muted).a11y_hidden())
                .child(icon(icons::weather(d.code), 22.0).color(fg).a11y_hidden())
                .child(row().gap(4.0).a11y_hidden()
                    .child(text(format!("{}º", d.high)).font(s.cfg.font(14.0, 700.0).features("'tnum' 1")).color(fg))
                    .child(text(format!("{}º", d.low)).font(s.cfg.font(13.0, 500.0).features("'tnum' 1")).color(muted))),
        );
    }
    let mut body = col().w_full().gap(12.0).child(now);
    if !w.hours.is_empty() { body = body.child(hours) }
    // A short Overview tile scrolls down to the days.
    root.child(col().key("weather-scroll").w_full().grow(1.0).min_h(0.0).scrolls().child(body.child(days)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};
    use crate::island::Mode;

    fn frames(n: i64) -> Result<Vec<Frame>, String> { Ok((0..n).map(|i| Frame { at: i * 600, image: Default::default() }).collect()) }

    fn open_map() -> Island {
        let mut s = Island::new(Store::memory(Config { location: "Paris".into(), ..Config::default() }), Vec::new());
        (s.mode, s.tab) = (Mode::Large, Tab::Weather);
        (s.rain.open, s.rain.place) = (true, "Paris".into());
        s.rain.got("Paris", frames(3));
        s
    }

    #[test]
    fn the_map_plays_once_to_the_newest_frame_and_stops_out_of_sight() {
        let mut s = open_map();
        assert_eq!((s.rain.frame, s.rain.next_at), (2, None), "still, on the newest");
        s.rain.play(10.0);
        assert!(s.rain.frame == 0 && !s.rain_poll(10.4) && s.rain_poll(10.5) && s.rain.frame == 1);
        assert!(s.rain_poll(11.0) && s.rain.frame == 2 && s.rain.next_at.is_none(), "no timer once it ends");
        s.rain.play(20.0);
        s.rain.play(20.1);
        assert!(s.rain.next_at.is_none() && s.rain.frame == 0, "a second press pauses");
        s.rain.play(21.0);
        s.mode = Mode::Quick;
        assert!(!s.rain_poll(30.0) && s.rain.next_at.is_none() && s.rain.frame == 0, "closed: it stops where it was");
        s.rain.step(-1);
        assert_eq!(s.rain.frame, 0);
        s.rain.step(9);
        assert_eq!(s.rain.frame, 2);
    }

    #[test]
    fn late_frames_of_another_place_are_dropped() {
        let mut s = open_map();
        s.rain.place = "Tokyo".into();
        s.rain.got("Paris", Err("late".into()));
        assert!(matches!(&s.rain.frames, Some(Ok(_))), "not Tokyo's answer");
        s.rain.got("Tokyo", Err("No weather radar covers this place".into()));
        s.rain.play(0.0);
        assert!(matches!(&s.rain.frames, Some(Err(_))) && s.rain.next_at.is_none(), "nothing to play");
    }

    #[test]
    fn opening_the_tab_again_starts_on_the_forecast() {
        let mut s = open_map();
        crate::tabs::entered(&mut s);
        assert!(!s.rain.open, "nothing loads until the map is opened");
    }
}
