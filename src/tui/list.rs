//! What every selection list shares: fuzzy ranking of the rows for a query
//! and paging of what is left.

use std::{cell::RefCell, ops::Range};

use nucleo_matcher::{
    Config, Matcher,
    pattern::{CaseMatching, Normalization, Pattern},
};

thread_local! {
    static MATCHER: RefCell<(Matcher, Vec<char>)> = RefCell::new((Matcher::new(Config::DEFAULT), Vec::new()));
}

/// The indexes of the items that match every word of `query`, best first.
/// An empty query keeps all items in their order.
pub fn rank<T>(items: &[T], query: &str, text: impl Fn(&T) -> &str) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..items.len()).collect();
    }
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut scored: Vec<(usize, u32)> = MATCHER.with(|state| {
        let mut state = state.borrow_mut();
        let (matcher, buffer) = &mut *state;
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let haystack = nucleo_matcher::Utf32Str::new(text(item), buffer);
                pattern.score(haystack, matcher).map(|score| (index, score))
            })
            .collect()
    });
    scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
    scored.into_iter().map(|(index, _)| index).collect()
}

/// The rows of the page that holds `selected`.
pub fn page(selected: usize, count: usize, size: usize) -> Range<usize> {
    let start = selected / size * size;
    start..(start + size).min(count)
}

/// `(page number, number of pages)`, counted from 1; one empty page when
/// there are no rows.
pub fn page_of(selected: usize, count: usize, size: usize) -> (usize, usize) {
    (selected / size + 1, count.div_ceil(size).max(1))
}

/// The selected row after PgUp or PgDn: the same row on the next page, or the
/// last row when that page is shorter.
pub fn turn(selected: usize, count: usize, size: usize, down: bool) -> usize {
    if down {
        (selected + size).min(count.saturating_sub(1))
    } else {
        selected.saturating_sub(size)
    }
}
