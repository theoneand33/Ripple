//! Weather: now, the next 24 hours, and the next five days, from Open-Meteo for the city
//! picked here, of those saved in Settings.

use rune::time::LocalTime;
use rune::{El, col, el, icon, row, text};

use super::{Scrolls, accent, card, chip_button, clip, empty};
use crate::date::{format_date, hour_label};
use crate::icons;
use crate::island::Island;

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
        .child(places(s));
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
