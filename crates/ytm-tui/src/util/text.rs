//! Column-accurate text helpers. Terminal layout is measured in display
//! columns, never bytes or chars — `str::len()` breaks on CJK and emoji.

use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[inline]
fn is_printable_ascii(s: &str) -> bool {
    s.bytes().all(|b| (0x20..=0x7E).contains(&b))
}

/// Clamp `idx` to a valid UTF-8 character boundary at or before `idx`.
#[inline]
pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut at = idx.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[inline]
pub fn display_width(s: &str) -> usize {
    if is_printable_ascii(s) {
        s.len()
    } else {
        s.width()
    }
}

/// Truncate to at most `width` columns, borrowing when `s` already fits.
pub fn truncate_cow<'a>(s: &'a str, width: usize) -> Cow<'a, str> {
    if width == 0 {
        return Cow::Borrowed("");
    }
    if is_printable_ascii(s) {
        if s.len() <= width {
            return Cow::Borrowed(s);
        }
        if width == 1 {
            return Cow::Borrowed("…");
        }
        let mut out = String::with_capacity(width + 2);
        out.push_str(&s[..width - 1]);
        out.push('…');
        return Cow::Owned(out);
    }
    if s.width() <= width {
        return Cow::Borrowed(s);
    }
    if width == 1 {
        return Cow::Borrowed("…");
    }

    let budget = width - 1; // reserve one column for the ellipsis
    let mut out = String::with_capacity(s.len().min(width * 4));
    let mut used = 0usize;
    for g in s.graphemes(true) {
        let w = g.width();
        if used + w > budget {
            break;
        }
        out.push_str(g);
        used += w;
    }
    out.push('…');
    Cow::Owned(out)
}

/// Truncate to at most `width` columns, appending `…` when text was dropped.
/// Operates on Unicode grapheme clusters so combining marks and ZWJ emoji are
/// never split across a boundary.
pub fn truncate_to_width(s: &str, width: usize) -> String {
    truncate_cow(s, width).into_owned()
}

/// Right-pad with spaces to exactly `width` columns, truncating if too long.
pub fn pad_to_width(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if is_printable_ascii(s) {
        if s.len() <= width {
            let mut out = String::with_capacity(width);
            out.push_str(s);
            out.extend(std::iter::repeat_n(' ', width - s.len()));
            return out;
        }
        let mut out = String::with_capacity(width + 2);
        if width == 1 {
            out.push('…');
        } else {
            out.push_str(&s[..width - 1]);
            out.push('…');
        }
        return out;
    }
    let w = s.width();
    if w <= width {
        let mut out = String::with_capacity(s.len() + (width - w));
        out.push_str(s);
        out.extend(std::iter::repeat_n(' ', width - w));
        return out;
    }
    if width == 1 {
        return "…".to_owned();
    }
    let budget = width - 1;
    let mut out = String::with_capacity(width * 2);
    let mut used = 0usize;
    for g in s.graphemes(true) {
        let gw = g.width();
        if used + gw > budget {
            break;
        }
        out.push_str(g);
        used += gw;
    }
    out.push('…');
    let final_w = used + 1;
    if final_w < width {
        out.extend(std::iter::repeat_n(' ', width - final_w));
    }
    out
}

fn push_long_word(
    word: &str,
    width: usize,
    lines: &mut Vec<String>,
    cur: &mut String,
    cur_w: &mut usize,
) {
    for g in word.graphemes(true) {
        let gw = g.width();
        if *cur_w > 0 && *cur_w + gw > width {
            lines.push(std::mem::take(cur));
            *cur_w = 0;
        }
        cur.push_str(g);
        *cur_w += gw;
    }
}

/// Wrap `s` into lines each at most `width` display columns wide, breaking on
/// whitespace when possible and falling back to grapheme boundaries for long
/// words or CJK text. Never splits a grapheme cluster.
pub fn wrap_to_width(s: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return Vec::new();
    }
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return vec![String::new()];
    }
    if display_width(trimmed) <= width {
        return vec![trimmed.to_owned()];
    }

    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;

    for word in trimmed.split_whitespace() {
        let word_w = display_width(word);
        if cur_w > 0 && cur_w + 1 + word_w <= width {
            cur.push(' ');
            cur.push_str(word);
            cur_w += 1 + word_w;
            continue;
        }
        if cur_w > 0 {
            lines.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        if word_w <= width {
            cur.push_str(word);
            cur_w = word_w;
        } else {
            push_long_word(word, width, &mut lines, &mut cur, &mut cur_w);
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// Borrow the trailing slice of `s` that fits within `width` columns.
pub fn tail_slice(s: &str, width: usize) -> &str {
    if width == 0 {
        return "";
    }
    if is_printable_ascii(s) {
        return &s[s.len().saturating_sub(width)..];
    }
    let mut used = 0usize;
    let mut take_from = s.len();
    for (i, g) in s.grapheme_indices(true).rev() {
        let gw = g.width();
        if used + gw > width {
            break;
        }
        used += gw;
        take_from = i;
    }
    &s[take_from..]
}

/// Keep the **end** of a string within `width` columns. `truncate_to_width`
/// keeps the start, which would hide the characters just typed. Operates on
/// grapheme clusters so combining accents never detach from their base char.
pub fn tail_to_width(s: &str, width: usize) -> String {
    tail_slice(s, width).to_owned()
}

/// Byte index of the start of the word before `cursor`, for Ctrl+Left / Ctrl+W.
/// Shell-style: skip separators behind the cursor, then the word itself. Always
/// lands on a char boundary, so slicing with it is safe on multibyte input.
pub fn prev_word_boundary(s: &str, cursor: usize) -> usize {
    let cursor = cursor.min(s.len());
    let head = &s[..cursor];
    let mut it = head.char_indices().rev().peekable();
    let mut at = cursor;
    while let Some(&(i, c)) = it.peek() {
        if is_word_char(c) {
            break;
        }
        at = i;
        it.next();
    }
    while let Some(&(i, c)) = it.peek() {
        if !is_word_char(c) {
            break;
        }
        at = i;
        it.next();
    }
    at
}

/// Byte index of the start of the next word after `cursor`, for Ctrl+Right. Skips
/// the current word then any separators, landing on the next word's first character
/// — or the end of the line when there is none.
pub fn next_word_boundary(s: &str, cursor: usize) -> usize {
    let cursor = cursor.min(s.len());
    let mut it = s[cursor..].char_indices().peekable();
    let mut at = cursor;
    while let Some(&(i, c)) = it.peek() {
        if !is_word_char(c) {
            break;
        }
        at = cursor + i + c.len_utf8();
        it.next();
    }
    while let Some(&(i, c)) = it.peek() {
        if is_word_char(c) {
            break;
        }
        at = cursor + i + c.len_utf8();
        it.next();
    }
    at
}

/// A word is alphanumeric; everything else separates. Deliberately simple —
/// "boards of canada" and "lo-fi beats" both behave the way a shell would.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_shorter_than_the_width_is_unchanged() {
        assert_eq!(truncate_to_width("hello", 10), "hello");
    }

    #[test]
    fn ascii_longer_than_the_width_gets_an_ellipsis() {
        assert_eq!(truncate_to_width("hello world", 8), "hello w…");
        assert_eq!(display_width(&truncate_to_width("hello world", 8)), 8);
    }

    #[test]
    fn wide_cjk_characters_count_as_two_columns() {
        // "日本語" is 3 chars but 6 columns. str::len() would report 9 bytes.
        assert_eq!(display_width("日本語"), 6);
        let t = truncate_to_width("日本語テスト", 6);
        assert!(
            display_width(&t) <= 6,
            "must never exceed the budget, got {}",
            display_width(&t)
        );
    }

    #[test]
    fn truncation_never_splits_a_wide_character_in_half() {
        // Budget 5 cannot fit 3 wide chars (6 cols); it must drop one, not split.
        let t = truncate_to_width("日本語", 5);
        assert!(display_width(&t) <= 5);
        assert!(!t.contains('\u{FFFD}'), "no replacement chars: {t}");
    }

    #[test]
    fn zero_width_budget_yields_an_empty_string() {
        assert_eq!(truncate_to_width("anything", 0), "");
    }

    #[test]
    fn width_of_one_leaves_room_only_for_the_ellipsis() {
        assert_eq!(truncate_to_width("hello", 1), "…");
    }

    #[test]
    fn pad_fills_to_the_column_width() {
        assert_eq!(pad_to_width("ab", 5), "ab   ");
        assert_eq!(display_width(&pad_to_width("日本", 6)), 6);
    }

    #[test]
    fn ctrl_w_from_the_end_deletes_the_last_word() {
        let s = "boards of canada";
        assert_eq!(prev_word_boundary(s, s.len()), "boards of ".len());
    }

    #[test]
    fn ctrl_w_skips_a_trailing_space_before_deleting() {
        // Typing "boards " then Ctrl+W must remove "boards", not just the space.
        let s = "boards of ";
        assert_eq!(prev_word_boundary(s, s.len()), "boards ".len());
    }

    #[test]
    fn ctrl_w_at_the_start_of_the_line_stays_put() {
        assert_eq!(prev_word_boundary("boards", 0), 0);
        assert_eq!(prev_word_boundary("", 0), 0);
    }

    #[test]
    fn ctrl_w_treats_punctuation_as_a_separator() {
        let s = "lo-fi";
        assert_eq!(prev_word_boundary(s, s.len()), "lo-".len());
    }

    #[test]
    fn word_motion_lands_on_char_boundaries_for_multibyte_text() {
        // Slicing a byte index inside a codepoint panics, which would take the
        // terminal down mid-keystroke.
        let s = "日本語 music";
        let back = prev_word_boundary(s, s.len());
        assert!(s.is_char_boundary(back), "index {back} splits a character");
        assert_eq!(&s[back..], "music");
        let fwd = next_word_boundary(s, 0);
        assert!(s.is_char_boundary(fwd));
    }

    #[test]
    fn ctrl_right_moves_to_the_start_of_the_next_word() {
        let s = "boards of canada";
        let a = next_word_boundary(s, 0);
        assert_eq!(&s[a..], "of canada");
        let b = next_word_boundary(s, a);
        assert_eq!(&s[b..], "canada");
    }

    #[test]
    fn ctrl_right_at_the_end_of_the_line_stays_put() {
        let s = "boards";
        assert_eq!(next_word_boundary(s, s.len()), s.len());
    }

    #[test]
    fn ctrl_left_then_ctrl_right_returns_to_the_same_place() {
        let s = "one two three";
        let back = prev_word_boundary(s, s.len());
        assert_eq!(next_word_boundary(s, back), s.len());
    }

    #[test]
    fn combining_diacritic_stays_attached_on_truncation_and_tail() {
        // "e\u{0301}" is one grapheme cluster ("é").
        let s = "cafe\u{0301} world";
        let trunc = truncate_to_width(s, 5);
        assert_eq!(trunc, "cafe\u{0301}…");
        let tail = tail_to_width("abce\u{0301}", 1);
        assert_eq!(tail, "e\u{0301}");
    }

    #[test]
    fn wrap_to_width_respects_word_boundaries_and_wide_cjk() {
        assert_eq!(
            wrap_to_width("Catch my heart baby", 12),
            vec!["Catch my", "heart baby"]
        );
        let cjk = wrap_to_width("커다란 나무도 잘 올라요", 10);
        assert!(cjk.len() >= 2);
        for line in cjk {
            assert!(
                display_width(&line) <= 10,
                "wrapped line exceeded width 10: {line:?}"
            );
        }
    }
}
