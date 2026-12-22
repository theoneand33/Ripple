//! Finding text among the lines read on screen (`ocr.rs`): which lines hold it, and where in each.

use crate::island::estimate_width;
use crate::ocr::Line;

/// Where `query` is in `line`, as `[x, y, w, h]` in the line's own space, left to right. Case
/// doesn't count, nor does spacing, which OCR often misreads.
pub fn places(line: &Line, query: &str) -> Vec<[f32; 4]> {
    let (query, text) = (folded(query), folded(&line.text));
    if query.is_empty() { return Vec::new() }
    let [x, y, w, h] = line.rect;
    // The reader gives a box per line, so a word's place in it comes from the widths of its
    // letters. They run sideways only: a line standing upright is marked whole.
    let upright = h > w;
    let share = |end: usize| estimate_width(&line.text[..end], 100.0) / estimate_width(&line.text, 100.0).max(1.0);
    let (mut found, mut at) = (Vec::new(), 0);
    while at + query.len() <= text.len() {
        if !text[at..].iter().zip(&query).all(|(a, b)| a.0 == b.0) { at += 1; continue }
        let (from, to) = (share(text[at].1.start), share(text[at + query.len() - 1].1.end));
        found.push(if upright { line.rect } else { [x + w * from, y, w * (to - from), h] });
        at += query.len();
    }
    found
}

/// The letters that count, in lower case, each with the bytes of `text` it comes from.
fn folded(text: &str) -> Vec<(char, std::ops::Range<usize>)> {
    text.char_indices().filter(|(_, c)| !c.is_whitespace())
        .flat_map(|(i, c)| c.to_lowercase().map(move |l| (l, i..i + c.len_utf8()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line { Line { text: text.into(), rect: [100.0, 20.0, 200.0, 10.0] } }

    #[test]
    fn case_and_spacing_do_not_count() {
        let found = |text: &str, query: &str| places(&line(text), query).len();
        assert_eq!(found("Total Amount", "total amount"), 1);
        assert_eq!(found("TotalAmount", "total amount"), 1, "OCR lost the space");
        assert_eq!(found("GRÜẞE aus İzmir", "grüße"), 1);
        assert_eq!(found("İzmir", "zmir"), 1, "a letter that folds to two");
        assert_eq!(found("Total", "totals"), 0);
        assert_eq!(found("Total", "  "), 0);
    }

    #[test]
    fn each_place_is_boxed_where_it_is_in_the_line() {
        let [a, b] = places(&line("abc --- abc"), "ABC")[..] else { panic!("two places") };
        assert_eq!((a[0], a[1], a[3]), (100.0, 20.0, 10.0));
        assert!((b[0] + b[2] - 300.0).abs() < 0.01, "the last ends with the line: {b:?}");
        assert!((a[2] - b[2]).abs() < 0.01 && a[0] + a[2] < b[0], "{a:?} {b:?}");
        assert_eq!(places(&line("aaaa"), "aa").len(), 2, "places never overlap");
    }

    #[test]
    fn an_upright_line_is_boxed_whole() {
        let upright = Line { text: "Side label".into(), rect: [5.0, 5.0, 12.0, 90.0] };
        assert_eq!(places(&upright, "label"), [upright.rect]);
    }
}
