//! Workflows & QA: saved sets of sites and apps opened together, and the quick apps.

use rune::{Color, El, Transition, col, el, row, text};

use super::{Scrolls, empty};
use crate::config::QuickApp;
use crate::island::Island;
use crate::system;

/// Opens a quick app or brings it forward, from its button or its shortcut.
pub fn open_quick_app(app: &QuickApp) {
    let app = app.clone();
    std::thread::spawn(move || system::open_quick_app(&app));
}

pub fn view(s: &Island) -> El {
    let (bg, fg) = (s.cfg.bg().alpha(1.0), s.cfg.text());
    let radius = s.cfg.radius(12.0);
    let mut list = col().key("workflow-list").w_full().px(14.0).py(14.0).gap(10.0);
    if s.cfg.workflows.is_empty() {
        list = list.child(empty(s, "No workflows yet, add one in Settings"));
    }
    for (i, workflow) in s.cfg.workflows.iter().enumerate() {
        let urls = workflow.urls.clone();
        list = list.child(
            row().key(format!("workflow-{i}-{}", workflow.name)).role("button").label(workflow.name.clone()).focusable(true)
                .w_full().h(40.0).px(14.0).gap(5.0).center_y().radius(radius)
                .fill(fg).hover(bg.alpha(0.1)).press(bg.alpha(0.2)).press_scale(0.97)
                .shadow(4.0, 15.0, Color::BLACK.alpha(0.1))
                .transition(Transition::opacity())
                .child(text(&workflow.name).font(s.cfg.font(14.0, 600.0)).color(bg).truncate().a11y_hidden())
                .child(text(format!("({} sites)", urls.len())).font(s.cfg.font(14.0, 400.0)).color(bg.alpha(0.6)).a11y_hidden())
                .on_press(move |_: &mut Island| {
                    // One at a time, 400 ms apart, so the browser keeps them in order.
                    let urls = urls.clone();
                    std::thread::spawn(move || for url in urls {
                        system::open_app(&url);
                        std::thread::sleep(std::time::Duration::from_millis(400));
                    });
                }),
        );
    }

    let mut apps = col().key("quick-apps").w_full().px(15.0).py(12.0).gap(12.0);
    for (title, group) in s.cfg.app_groups() {
        let mut chips = row().key("chips").w_full().gap(12.0).flex_wrap();
        for (i, app) in group.into_iter().enumerate() {
            let open = app.clone();
            chips = chips.child(
                el().key(format!("quick-app-{i}-{}", app.name)).role("button").label(app.name.clone()).focusable(true)
                    .h(34.0).px(16.0).max_w(460.0).center().radius(s.cfg.radius(17.0))
                    .fill(fg).hover(bg.alpha(0.1)).press(bg.alpha(0.2)).press_scale(0.97)
                    .transition(Transition::opacity())
                    .child(text(&app.name).font(s.cfg.font(13.0, 600.0)).color(bg).truncate().a11y_hidden())
                    .on_press(move |_: &mut Island| open_quick_app(&open)),
            );
        }
        let mut part = col().key(format!("group-{title}")).w_full().gap(7.0);
        if !title.is_empty() {
            part = part.role("group").label(title).child(text(title).font(s.cfg.font(11.0, 600.0)).color(fg.alpha(0.55 * fg.a)).truncate().a11y_hidden());
        }
        apps = apps.child(part.child(chips));
    }
    col().key("workflows").w_full().h_full()
        .child(col().key("workflow-scroll").w_full().grow(1.0).min_h(0.0).scrolls().child(list))
        // Many apps scroll in their own part, so the workflows above stay in reach.
        .child(
            col().key("quick-app-strip").w_full().max_h(150.0)
                .fill(fg.alpha(0.02 * fg.a)).border_sides([1.0, 0.0, 0.0, 0.0], fg.alpha(0.1 * fg.a))
                .scrolls().child(apps),
        )
}
