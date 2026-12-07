//! AI Assistant: a chat with an OpenAI-compatible service, each answer streamed in as Markdown.
//! The conversation lives in memory only, until New chat or Ripple quits.

use rune::{Align, El, ScrollSpec, TextEdit, Transition, Tx, col, row, text, text_input};
use rune_kit::Markdown;

use super::{Scrolls, accent, button, card, field, pill, tab_arrows};
use crate::island::Island;

/// The most history a question takes along: the latest exchanges that fit both limits, whole.
const HISTORY_TURNS: usize = 10;
const HISTORY_CHARS: usize = 16_000;

#[derive(Default)]
pub struct Assistant {
    pub ask: TextEdit,
    /// The conversation, oldest first.
    pub turns: Vec<Turn>,
    /// Bumped by New chat, so an answer still streaming into the old one is dropped.
    generation: u64,
}

/// A question, what has come of its answer, and how that ended; None while it is still coming.
pub struct Turn {
    pub question: String,
    pub answer: String,
    pub ended: Option<Result<(), String>>,
}

impl Assistant {
    fn answering(&self) -> bool { self.turns.last().is_some_and(|t| t.ended.is_none()) }

    fn can_ask(&self) -> bool { !self.answering() && !self.ask.text.trim().is_empty() }

    /// The earlier (question, answer) pairs to send with the next question, oldest first. A failed
    /// exchange is left out: it has no answer, or half of one.
    fn history(&self) -> Vec<(String, String)> {
        let mut chars = 0;
        let mut sent: Vec<_> = self.turns.iter().rev().filter(|t| t.ended == Some(Ok(())))
            .take(HISTORY_TURNS)
            .take_while(|t| { chars += t.question.chars().count() + t.answer.chars().count(); chars <= HISTORY_CHARS })
            .map(|t| (t.question.clone(), t.answer.clone())).collect();
        sent.reverse();
        sent
    }

    /// The turn being answered, unless New chat has dropped the chat it was in.
    fn current(&mut self, generation: u64) -> Option<&mut Turn> {
        if self.generation == generation { self.turns.last_mut() } else { None }
    }

    fn new_chat(&mut self) {
        self.generation += 1;
        self.turns.clear();
        self.ask.clear();
        self.ask.focused = true;
    }
}

impl Island {
    pub fn ask_ai(&mut self, tx: &mut Tx) {
        if !self.ai.can_ask() { return }
        let history = self.ai.history();
        let question = self.ai.ask.text.trim().to_string();
        self.ai.ask.clear();
        // The field moves under the conversation: typing goes on there.
        self.ai.ask.focused = true;
        // Scrolled up or not, the new question shows and its answer is followed.
        tx.scroll_to_bottom("chat-scroll");
        let provider = self.cfg.provider();
        // A keyless (local) provider never gets the key saved for another one.
        let key = if provider.key_hint.is_empty() { String::new() } else { self.cfg.api_key.trim().to_string() };
        let url = self.cfg.ai_url();
        let refused = if key.is_empty() && !provider.key_hint.is_empty() { Some("Enter your API key in settings") }
            else if !key.is_empty() && !url.starts_with("https://") { Some("Use an https:// Base URL with an API key") }
            else { None };
        self.ai.turns.push(Turn { question: question.clone(), answer: String::new(), ended: refused.map(|e| Err(e.into())) });
        if refused.is_some() { return }
        let Some(me) = self.me.clone() else { return };
        let generation = self.ai.generation;
        let model = if self.cfg.ai_model.trim().is_empty() { provider.model.to_string() } else { self.cfg.ai_model.clone() };
        std::thread::spawn(move || {
            let result = crate::net::ask_ai(&url, &model, &key, &history, &question, |delta| {
                let delta = delta.to_string();
                me.update(move |s, _| if let Some(t) = s.ai.current(generation) { t.answer.push_str(&delta) });
            });
            let ended = match result {
                Ok(true) => Ok(()),
                Ok(false) => Err("No response received. Check your settings.".to_string()),
                Err(e) => Err(format!("Error: {e}")),
            };
            me.update(move |s, _| if let Some(t) = s.ai.current(generation) { t.ended = Some(ended) });
        });
    }
}

pub fn view(s: &Island) -> El {
    let fg = s.cfg.text();
    if s.ai.turns.is_empty() {
        let input = text_input(&s.ai.ask, s.cfg.font(20.0, 400.0).lh(26.0)).key("userinput").label("Ask").w_full().grow(1.0)
            .color(fg).placeholder("Ask", fg.alpha(0.7 * fg.a))
            .on_edit(|s: &mut Island| &mut s.ai.ask)
            .on_submit(Island::ask_ai)
            .on_input_key(tab_arrows);
        return col().key("ask").w_full().h_full().pt(16.0).px(24.0).pb(20.0).gap(8.0)
            .transition(Transition::blur_replace())
            .child(col().w_full().grow(1.0).min_h(0.0).padding(8.0).scrolls().child(input))
            .child(row().w_full().justify_end().child(button(s, "chatsubmit", "Ask", s.ai.can_ask()).on_press_tx(Island::ask_ai)));
    }
    let turns = s.ai.turns.iter().enumerate().fold(col().key("turns").w_full().px(8.0).pt(10.0).pb(12.0).gap(14.0), |list, (i, t)| list.child(turn(s, i, t)));
    let follow_up = row().key("follow-up").w_full().gap(8.0).center_y()
        .child(pill(s, "new-chat", "New chat").h(34.0).radius(s.cfg.radius(17.0)).on_press(|s: &mut Island| s.ai.new_chat()))
        .child(field(s, "follow-up-input", &s.ai.ask, "Ask a follow-up", |s| &mut s.ai.ask, Island::ask_ai))
        .child(button(s, "chatsubmit", "Ask", s.ai.can_ask()).on_press_tx(Island::ask_ai));
    col().key("chat").w_full().h_full().px(16.0).pt(8.0).pb(14.0).gap(10.0)
        .transition(Transition::blur_replace())
        // Follows an answer as it streams, until scrolled up.
        .child(col().key("chat-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: true }).on_wheel(Island::wheel).scroll_edge_fade(12.0).child(turns))
        .child(follow_up)
}

/// A question on the right, its answer under it.
fn turn(s: &Island, i: usize, t: &Turn) -> El {
    let fg = s.cfg.text();
    let question = row().w_full().justify_end().child(
        col().max_w(300.0).px(12.0).py(8.0).radius(s.cfg.radius(14.0)).fill(card(fg))
            .child(text(&t.question).font(s.cfg.font(14.0, 500.0).lh(19.0)).color(fg).wrap_anywhere()));
    let mut both = col().key(format!("turn-{i}")).w_full().gap(10.0).child(question);
    if !t.answer.is_empty() { both = both.child(col().key("answer").w_full().child(Markdown::new(t.answer.as_str()).selectable(true).streaming(t.ended.is_none()).build(&s.cfg.kit()))) }
    match &t.ended {
        None if t.answer.is_empty() => both.child(text("Thinking…").font(s.cfg.font(14.0, 400.0).italic()).color(fg.alpha(0.5 * fg.a))),
        Some(Err(e)) => both.child(text(e).key("failed").role("status").font(s.cfg.font(13.0, 500.0)).color(accent::red()).w_full().align(Align::Start).wrap_anywhere()),
        _ => both,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Store};

    fn done(question: &str, answer: &str) -> Turn { Turn { question: question.into(), answer: answer.into(), ended: Some(Ok(())) } }

    fn pair(q: &str, a: &str) -> (String, String) { (q.into(), a.into()) }

    #[test]
    fn history_is_the_latest_whole_exchanges_that_were_answered() {
        let mut ai = Assistant { turns: vec![done("a", "1"), Turn { question: "b".into(), answer: "half".into(), ended: Some(Err("cut off".into())) }, done("c", "3")], ..Assistant::default() };
        assert_eq!(ai.history(), [pair("a", "1"), pair("c", "3")]);
        ai.turns = (0..30).map(|i| done(&i.to_string(), "x")).collect();
        assert_eq!((ai.history().len(), ai.history()[0].0.as_str()), (HISTORY_TURNS, "20"));
        ai.turns = vec![done("old", "x"), done("long", &"é".repeat(HISTORY_CHARS - 10)), done("new", "y")];
        assert_eq!(ai.history().iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["long", "new"], "counted in characters, newest first");
        ai.turns[1].answer.push_str("0123456789");
        assert_eq!(ai.history(), [pair("new", "y")], "nothing from before a gap");
    }

    #[test]
    fn one_question_at_a_time_and_new_chat_drops_a_late_answer() {
        let mut s = Island::new(Store::memory(Config { ai_provider: "ollama".into(), ..Config::default() }), Vec::new());
        s.ask_ai(&mut Tx::default());
        assert!(s.ai.turns.is_empty(), "nothing typed");
        s.ai.ask.replace_text(" Hi? ");
        s.ask_ai(&mut Tx::default());
        assert_eq!((s.ai.turns.len(), s.ai.turns[0].question.as_str(), s.ai.ask.text.as_str()), (1, "Hi?", ""));
        s.ai.ask.replace_text("And?");
        s.ask_ai(&mut Tx::default());
        assert_eq!((s.ai.turns.len(), s.ai.ask.text.as_str()), (1, "And?"), "waits for the answer, keeping what's typed");
        let before = s.ai.generation;
        s.ai.current(before).unwrap().ended = Some(Ok(()));
        s.ask_ai(&mut Tx::default());
        assert_eq!(s.ai.turns.len(), 2);
        s.ai.new_chat();
        s.ai.ask.replace_text("Fresh");
        s.ask_ai(&mut Tx::default());
        assert!(s.ai.turns.len() == 1 && s.ai.history().is_empty());
        assert!(s.ai.current(before).is_none(), "the old chat's answer has nowhere to go");
    }

    #[test]
    fn typing_goes_on_in_the_follow_up_field_after_asking() {
        let mut s = Island::new(Store::memory(Config { ai_provider: "ollama".into(), default_tab: crate::config::Tab::Assistant, ..Config::default() }), Vec::new());
        s.mode = crate::island::Mode::Large;
        s.ai.ask.focused = true;
        let mut rt = rune::Runtime::new(s, crate::island::view, crate::island::CANVAS, rune::Env { system_dark: true, scale: 1.0 });
        let key = |rt: &mut rune::Runtime<Island>, key| { rt.frame(1.0 / 60.0); rt.key(rune::KeyEvent { key, mods: rune::Mods::default() }); rt.frame(1.0 / 60.0) };
        key(&mut rt, rune::Key::Text("a".into()));
        key(&mut rt, rune::Key::Enter);
        key(&mut rt, rune::Key::Text("b".into()));
        assert_eq!((rt.state.ai.turns[0].question.as_str(), rt.state.ai.ask.text.as_str()), ("a", "b"));
        let (x, y) = rt.find("new-chat").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        key(&mut rt, rune::Key::Text("c".into()));
        assert!(rt.state.ai.turns.is_empty() && rt.state.ai.ask.text == "c", "{}", rt.state.ai.ask.text);
    }

    #[test]
    fn a_missing_key_says_so_in_the_chat() {
        let mut s = Island::new(Store::memory(Config::default()), Vec::new());
        s.ai.ask.replace_text("Hi?");
        s.ask_ai(&mut Tx::default());
        assert_eq!(s.ai.turns[0].ended, Some(Err("Enter your API key in settings".into())));
        assert!(s.ai.history().is_empty() && !s.ai.answering());
    }
}
