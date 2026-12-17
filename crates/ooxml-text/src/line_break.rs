//! UAX-14 line breaks with kinsoku filtering and Unicode scalar boundaries.

use unicode_linebreak::BreakOpportunity as Uax14Opportunity;
use unicode_script::{Script, UnicodeScript};

/// One line-break opportunity.
///
/// `byte_index` is the UTF-8 byte position where the next line would start
/// (i.e. the break is *before* this index's character), matching
/// `unicode-linebreak` semantics. Always a `char` boundary. Per UAX-14 the
/// end of text is reported as a final mandatory break at `text.len()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BreakOpportunity {
    pub byte_index: usize,
    /// `true` for mandatory breaks (LF, paragraph separator, end of text),
    /// `false` for allowed (optional) break opportunities.
    pub mandatory: bool,
}

/// All UAX-14 break opportunities for `text`, in ascending byte order.
pub fn break_opportunities(text: &str) -> Vec<BreakOpportunity> {
    unicode_linebreak::linebreaks(text)
        .filter(|(byte_index, _)| word_kinsoku_allows(text, *byte_index))
        .map(|(byte_index, kind)| BreakOpportunity {
            byte_index,
            mandatory: matches!(kind, Uax14Opportunity::Mandatory),
        })
        .collect()
}

/// Word also allows breaks after `-` between a non-space character and an ASCII digit.
pub fn word_break_opportunities(text: &str) -> Vec<BreakOpportunity> {
    word_break_opportunities_for_runs(text, [text])
}

pub(crate) fn word_break_opportunities_for_runs<'a>(
    text: &str,
    runs: impl IntoIterator<Item = &'a str>,
) -> Vec<BreakOpportunity> {
    let mut opportunities = break_opportunities(text);
    let mut token_end = 0;
    let mut western_word = false;
    opportunities.retain(|op| {
        let at = op.byte_index;
        if op.mandatory || at == 0 || at == text.len() {
            return true;
        }
        let before = text.as_bytes()[at - 1];
        if !before.is_ascii() {
            return true;
        }
        let Some(after) = text[at..].chars().next() else {
            return true;
        };
        if !joins_latin_token(before, after) {
            return true;
        }
        if matches!(after, '(' | '[' | '{') || text[..at].ends_with("://") {
            return false;
        }
        if at >= token_end {
            let start = text[..at]
                .split_whitespace()
                .next_back()
                .unwrap_or_default();
            token_end = at
                + text[at..]
                    .find(char::is_whitespace)
                    .unwrap_or(text.len() - at);
            let token = &text[at - start.len()..token_end];
            western_word = (token.is_ascii()
                || token
                    .chars()
                    .all(|ch| ch.is_ascii() || ch.script() == Script::Latin))
                && !token.contains("//")
                && !token.contains(['=', '&']);
        }
        !western_word
    });
    let mut extra: Vec<usize> = Vec::new();
    // The generic QU rule binds both sides. In Han text Word allows
    // breaking on the outside of a directional quote, even when the
    // quoted material is Latin or numeric. Keep the inside protected.
    if !text.is_ascii() {
        for (start, mark) in text.match_indices(['“', '”']) {
            let at = if mark == "“" {
                start
            } else {
                start + mark.len()
            };
            if let (Some(left), Some(right)) =
                (text[..at].chars().next_back(), text[at..].chars().next())
                && han_quote_boundary(left, right)
                && opportunities
                    .binary_search_by_key(&at, |op| op.byte_index)
                    .is_err()
            {
                extra.push(at);
            }
        }
    }
    let mut start = 0;
    for run in runs {
        for (index, _) in run.match_indices('-') {
            let after = start + index + 1;
            if run
                .as_bytes()
                .get(index + 1)
                .is_some_and(u8::is_ascii_digit)
                && run[..index]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
                && opportunities
                    .binary_search_by_key(&after, |o| o.byte_index)
                    .is_err()
            {
                extra.push(after);
            }
        }
        start += run.len();
    }
    if !extra.is_empty() {
        opportunities.extend(extra.into_iter().map(|byte_index| BreakOpportunity {
            byte_index,
            mandatory: false,
        }));
        opportunities.sort_by_key(|o| o.byte_index);
    }
    opportunities
}

fn joins_latin_token(before: u8, after: char) -> bool {
    (matches!(before, b'/' | b'?' | b'!' | b'}' | b'|')
        && (after.is_ascii_alphanumeric() || after.script() == Script::Latin))
        || (matches!(before, b',' | b';' | b':') && matches!(after, '(' | '[' | '{'))
}

fn han_quote_boundary(before: char, after: char) -> bool {
    (after == '“' && (is_ideograph(before) || before == '、'))
        || (before == '”' && is_ideograph(after))
}

/// Whether a line may break between `before` and `after` when they meet,
/// e.g. at the seam of two runs.
pub fn break_allowed_between(before: char, after: char) -> bool {
    if han_quote_boundary(before, after) {
        return true;
    }
    if before.is_ascii() && joins_latin_token(before as u8, after) {
        return false;
    }
    let pair: String = [before, after].iter().collect();
    break_opportunities(&pair)
        .iter()
        .any(|opportunity| opportunity.byte_index == before.len_utf8())
}

/// UAX-14 keeps a hyphen glued to the number after it, so `COVID-19` never
/// wraps. PowerPoint breaks there, as its own render of the corpus shows, so a
/// slide takes this set instead: the UAX-14 opportunities plus one after every
/// hyphen that a digit follows.
pub fn presentation_break_opportunities(text: &str) -> Vec<BreakOpportunity> {
    presentation_break_opportunities_with(text, true)
}

/// [`presentation_break_opportunities`], where `east_asian` says whether the
/// text carries an East Asian `lang`. Without one PowerPoint wraps it by its
/// Latin rules.
pub fn presentation_break_opportunities_with(
    text: &str,
    east_asian: bool,
) -> Vec<BreakOpportunity> {
    let mut opportunities = break_opportunities(text);
    let mut extra: Vec<usize> = Vec::new();
    for (byte_index, character) in text.char_indices() {
        if !east_asian {
            let after = byte_index + character.len_utf8();
            let previous = text[..byte_index].chars().next_back();
            let next = text[after..].chars().next();
            if matches!(character, '\u{201C}' | '\u{2018}')
                && previous.is_some_and(is_ideograph)
                && next.is_some_and(is_ideograph)
            {
                extra.push(after);
            }
            if is_full_width_symbol(character) && previous.is_some_and(is_ideograph) {
                extra.push(byte_index);
            }
        }
        if !matches!(character, '-' | '\u{2010}') {
            continue;
        }
        let after = byte_index + character.len_utf8();
        let follows_word = text[..byte_index]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        let leads_digit = text[after..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_digit());
        if follows_word && leads_digit {
            extra.push(after);
        }
    }
    if extra.is_empty() {
        return opportunities;
    }
    extra.retain(|index| !opportunities.iter().any(|value| value.byte_index == *index));
    opportunities.extend(extra.into_iter().map(|byte_index| BreakOpportunity {
        byte_index,
        mandatory: false,
    }));
    opportunities.sort_by_key(|value| value.byte_index);
    opportunities
}

fn is_full_width_symbol(character: char) -> bool {
    matches!(
        character as u32,
        0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 | 0xFF5B..=0xFF60
    )
}

pub(crate) fn is_ideograph(character: char) -> bool {
    matches!(
        character as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x2_0000..=0x3_FFFF
    )
}

/// Word's default East Asian prohibited-start/prohibited-end refinement.
/// UAX-14 supplies the broad opportunity set; kinsoku removes breaks that
/// would strand opening punctuation at line end or closing punctuation at
/// line start. The terminal break is always retained.
fn word_kinsoku_allows(text: &str, byte_index: usize) -> bool {
    if byte_index == 0 || byte_index >= text.len() {
        return true;
    }
    const PROHIBITED_START: &[char] = &[
        '!', '%', ')', ',', '.', ':', ';', '?', ']', '}', '¢', '°', '’', '”', '†', '‡', '…', '‰',
        '′', '″', '℃', '、', '。', '〉', '》', '」', '』', '】', '〕', '〗', '〙', '〛', '゛',
        '゜', 'ゝ', 'ゞ', 'ー', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ッ', 'ャ', 'ュ', 'ョ', 'ヮ', 'ヵ',
        'ヶ', '・', 'ヽ', 'ヾ', '！', '％', '）', '，', '．', '：', '；', '？', '］', '｝',
    ];
    const PROHIBITED_END: &[char] = &[
        '(', '[', '{', '£', '¥', '‘', '“', '〈', '《', '「', '『', '【', '〔', '〖', '〘', '〚',
        '（', '［', '｛', '￥',
    ];
    let previous = text[..byte_index].chars().next_back();
    let next = text[byte_index..].chars().next();
    !previous.is_some_and(|ch| PROHIBITED_END.contains(&ch))
        && !next.is_some_and(|ch| PROHIBITED_START.contains(&ch))
}

#[cfg(test)]
mod word_latin_tests {
    use super::{break_allowed_between, word_break_opportunities};

    fn breaks_after(text: &str, prefix: &str) -> bool {
        word_break_opportunities(text)
            .iter()
            .any(|o| o.byte_index == prefix.len())
    }

    #[test]
    fn outside_han_quotes_is_breakable_across_runs() {
        for (text, prefix) in [
            ("文“字”后", "文"),
            ("“一”、“二”", "“一”、"),
            ("文“字”后", "文“字”"),
            ("文“123”后", "文"),
            ("文“abc”后", "文“abc”"),
        ] {
            assert!(breaks_after(text, prefix));
            assert!(break_allowed_between(
                prefix.chars().last().unwrap(),
                text[prefix.len()..].chars().next().unwrap()
            ));
        }
        for (left, right) in [('“', '文'), ('文', '”'), ('a', '“'), ('”', 'a'), ('“', '”')]
        {
            assert!(!break_allowed_between(left, right));
            assert!(!breaks_after(&format!("{left}{right}"), &left.to_string()));
        }
    }

    #[test]
    fn docx_keeps_unspaced_latin_tokens_across_run_boundaries() {
        for (before, after) in [
            ('/', 'd'),
            ('/', 'ø'),
            ('?', 'a'),
            ('!', 'B'),
            ('}', '2'),
            ('|', 'i'),
            (',', '['),
        ] {
            assert!(!break_allowed_between(before, after));
        }
        assert!(break_allowed_between(' ', 'a'));
        assert!(
            super::break_opportunities("abc/def")
                .iter()
                .any(|op| op.byte_index == 4)
        );
    }

    #[test]
    fn word_keeps_latin_punctuation_inside_unspaced_words() {
        for prefix in ["abc/", "abc?", "abc!", "abc}", "abc|"] {
            for suffix in ["d", "5"] {
                let text = format!("{prefix}{suffix}");
                assert!(!breaks_after(&text, prefix), "{text:?}");
            }
        }
        assert!(!breaks_after("tôt/après", "tôt/"));
        assert!(!breaks_after("år/døgn/uke", "år/døgn/"));
        assert!(!breaks_after("été/été", "été/"));
        assert!(breaks_after("abc/漢", "abc/"));
        assert!(breaks_after("案（T/F）", "案（T/"));
    }

    #[test]
    fn web_addresses_keep_their_path_breaks_without_affecting_surrounding_words() {
        let text = "abc/def https://www.example.test/folder/item z/x";
        assert!(!breaks_after(text, "abc/"));
        assert!(!breaks_after(text, "abc/def https://"));
        assert!(!breaks_after("http://example.com", "http://"));
        assert!(breaks_after(
            text,
            "abc/def https://www.example.test/folder/"
        ));
        assert!(!breaks_after(
            text,
            "abc/def https://www.example.test/folder/item z/"
        ));
    }

    #[test]
    fn word_breaks_only_after_the_second_hyphen_before_a_digit() {
        assert!(!breaks_after("--5", "-"));
        assert!(breaks_after("--5", "--"));
    }

    #[test]
    fn word_breaks_after_hyphens_before_digits() {
        for prefix in ["aaa-", "111-", "aa(-"] {
            let text = format!("{prefix}111");
            assert!(breaks_after(&text, prefix), "{text:?}");
        }
    }

    #[test]
    fn word_still_breaks_after_spaces_and_hyphens() {
        for probe in [' ', '-', '\u{2010}', '\u{2013}', '\u{2014}'] {
            let prefix = format!("abcdef{probe}");
            assert!(breaks_after(&format!("{prefix}ghij"), &prefix), "{probe:?}");
        }
    }

    #[test]
    fn space_before_negative_number_and_run_seams_kept_as_main() {
        assert!(breaks_after("aaa -111", "aaa "));
        assert!(!breaks_after("aaa -111", "aaa -"));
        assert!(break_allowed_between('/', '漢'));
        assert!(!break_allowed_between('-', '1'));
    }
}

#[cfg(test)]
mod word_tests {
    use super::*;

    #[test]
    fn a_slide_breaks_after_a_hyphen_that_a_digit_follows() {
        let indexes = |text: &str| {
            presentation_break_opportunities(text)
                .into_iter()
                .map(|value| value.byte_index)
                .collect::<Vec<_>>()
        };
        assert_eq!(indexes("COVID-19 on"), [6, 9, 11]);
        assert_eq!(indexes("2020-2021 x"), [5, 10, 11]);
        assert_eq!(indexes("well-known thing"), [5, 11, 16]);
        assert_eq!(indexes("-19 x"), [4, 5]);
    }

    #[test]
    fn kinsoku_filters_breaks_before_closing_and_after_opening_punctuation() {
        let text = "漢（字）漢";
        let breaks = break_opportunities(text);
        let indices: Vec<usize> = breaks.iter().map(|item| item.byte_index).collect();
        let after_open = "漢（".len();
        let before_close = "漢（字".len();
        assert!(!indices.contains(&after_open));
        assert!(!indices.contains(&before_close));
        assert_eq!(indices.last().copied(), Some(text.len()));
    }

    #[test]
    fn text_without_an_east_asian_lang_wraps_around_ideographs_by_latin_rules() {
        let indexes = |text: &str, east_asian: bool| {
            presentation_break_opportunities_with(text, east_asian)
                .into_iter()
                .map(|value| value.byte_index)
                .collect::<Vec<_>>()
        };
        let quoted = "测试\u{201C}文字";
        assert!(indexes(quoted, false).contains(&"测试\u{201C}".len()));
        assert!(!indexes(quoted, true).contains(&"测试\u{201C}".len()));
        assert!(!indexes("a \u{201C}word", false).contains(&"a \u{201C}".len()));
        let comma = "于人，守护";
        assert!(indexes(comma, false).contains(&"于人".len()));
        assert!(!indexes(comma, true).contains(&"于人".len()));
    }

    #[test]
    fn word_breaks_after_a_hyphen_before_a_digit() {
        let text = "1998[1998-09-26]";
        let at = |text: &str, needle: &str| text.find(needle).unwrap() + needle.len();
        let uax: Vec<usize> = break_opportunities(text)
            .iter()
            .map(|o| o.byte_index)
            .collect();
        let word: Vec<usize> = word_break_opportunities(text)
            .iter()
            .map(|o| o.byte_index)
            .collect();
        assert!(!uax.contains(&at(text, "1998-")));
        assert!(word.contains(&at(text, "1998-")));
        assert!(word.contains(&at(text, "09-")));
        let letters: Vec<usize> = word_break_opportunities("abc-def")
            .iter()
            .map(|o| o.byte_index)
            .collect();
        assert!(letters.contains(&4));
    }
}
