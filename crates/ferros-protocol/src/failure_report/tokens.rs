//! How many tokens a text can cost at most.
//!
//! The limit of a report is in tokens of `o200k_base`, the measure of the repository's token
//! benchmark. This crate has no tokenizer, and a guess such as "four bytes a token" is wrong by a
//! factor of four for text that is not prose. So [`estimated_tokens`] is an upper bound that
//! follows from how byte-pair encoding works: it joins neighbours until no two neighbouring tokens
//! are together a token of the vocabulary. So where two bytes together are a token, they cannot
//! both be left as tokens of their own. It remains to count the most tokens that allows.
//!
//! # What it rests on
//!
//! The tokenizer first splits a text into pieces by a pattern, then encodes each alone. So the
//! bound needs two facts for each pair in [`joins`]: that the two are a token, and that no piece
//! ends between them. The pattern asks for Unicode classes, and this crate has no tables of them.
//! So every byte of a character that is not ASCII counts as a token, and where such a character
//! could decide how the text is split, nothing is said about its neighbours:
//!
//! - Digits (`\p{N}{1,3}`): all numerals of Unicode are grouped in threes from the first one on.
//!   Every group of ASCII digits is a token. After a character that is not ASCII, and may be a
//!   numeral, it is not known where a group starts, so each digit counts.
//! - A word is `\p{L}` and `\p{M}`, with one sign or space before it. So a space goes with a letter
//!   or sign after it, a sign with the word after it when a word or number ends before it, and
//!   nothing splits two lower-case letters but the next point.
//! - After a word, `'s`, `'t`, `'re`, `'ve`, `'m`, `'ll` and `'d` end a piece, in any case, `\u{17f}`
//!   for `s` included. So nothing is said about two letters behind an apostrophe.
//! - Signs (`[^\s\p{L}\p{N}]+`) stay together, and take line breaks and `/` after them along. Two
//!   signs are then not split, unless the first is a `/` after a line break. **A JSON line has no
//!   line breaks**, and the bound is for such a line only: `"!\r/\""` has one token more.
//! - White space of Unicode ends a piece before the last space of a run, which goes with what comes
//!   after it.
//!
//! `ferros-tests` (`tests/portable/failure_report.rs`) compares the bound with the tokenizer for
//! every three ASCII characters, for every character of Unicode between ASCII ones, and for random
//! text.

/// The most `o200k_base` tokens that `text` can have, if it is a line: with a line break (`\r` or
/// `\n`) in it, it can have more. JSON has none, as they are escaped. English prose and Rust
/// output have less than half as many.
#[must_use]
pub fn estimated_tokens(text: &str) -> usize
{
    let bytes = text.as_bytes();
    // The most tokens in the bytes so far; without the last one; and if the last token has more
    // than one byte.
    let (mut best, mut before, mut joined) = (0_usize, 0_usize, 0_usize);
    let mut digits = 0_usize;
    // Whether a group of digits starts with the first of them.
    let mut is_group_known = true;
    for (index, byte) in bytes.iter().enumerate() {
        if byte.is_ascii_digit() {
            if digits == 0 {
                is_group_known = index.checked_sub(1).and_then(|last| bytes.get(last)).is_none_or(u8::is_ascii);
            }
            // Digits are split into groups of three, and every group is a token.
            before = best;
            best += usize::from(!is_group_known || digits.is_multiple_of(3));
            joined = best;
            digits += 1;
            continue;
        }
        digits = 0;
        let alone = 1 + if joins(bytes, index) { joined } else { best };
        joined = if index == 0 { 0 } else { joined.max(1 + before) };
        before = best;
        best = alone.max(joined);
    }
    best
}

/// Whether the byte at `index` and the one before it are always encoded together, when neither is
/// part of a longer token.
fn joins(bytes: &[u8], index: usize) -> bool
{
    let back = |distance: usize| index.checked_sub(distance).and_then(|at| bytes.get(at)).copied();
    let (Some(last), Some(byte)) = (back(1), back(0)) else {
        return false;
    };
    if last == b' ' {
        return byte.is_ascii_alphabetic() || byte.is_ascii_punctuation();
    }
    if !byte.is_ascii_lowercase() {
        return joins_punctuation(last, byte);
    }
    if last.is_ascii_lowercase() {
        // The tokenizer splits after `'s`, `'ll` and the like.
        let is_contraction = back(2) == Some(b'\'') || back(3) == Some(b'\'');
        let is_rare = |letter| matches!(letter, b'j' | b'q' | b'x' | b'z');
        return !is_contraction && !is_rare(last) && !is_rare(byte) && (last, byte) != (b'g', b'k');
    }
    // One sign between a word and the next belongs to the next.
    matches!(last, b'_' | b'-' | b'.' | b'/') && back(2).is_some_and(|byte| byte.is_ascii_alphanumeric())
}

/// Whether two signs in a row are one token. Only those that JSON and Rust text have often.
fn joins_punctuation(last: u8, byte: u8) -> bool
{
    let with: &[u8] = match last {
        b'"' => b"\"',.:;()[]{}\\/<>",
        b':' => b":\"\\/",
        b',' | b'\\' => b"\"\\",
        b'.' => b".\"\\/",
        b'/' => b"/\"\\",
        b'-' => b"->",
        b'=' => b"=>",
        b'{' => b"\"}",
        b'}' => b"\"},])\\",
        b'[' => b"\"{][",
        b']' => b"\",}])\\",
        b'(' => b"\")(",
        b')' => b"\"),;.:\\",
        b'>' => b"\">,:()",
        b'<' => b"</",
        b'\'' => b"\",\\:",
        b';' => b"\\\"",
        b'`' => b"`,",
        _ => b"",
    };
    with.contains(&byte)
}

#[cfg(test)]
mod tests
{
    use super::estimated_tokens;

    #[test]
    fn letters_digits_and_other_bytes_have_their_own_worst_case()
    {
        // `a`, `bc`, `d`: no two neighbours are both of one byte.
        for (text, tokens) in [
            ("", 0),
            ("a", 1),
            ("ab", 1),
            ("abc", 2),
            ("abcd", 3),
            ("qqq", 3),
            ("123", 1),
            ("1234", 2),
            ("\u{7c0}34", 4),
            ("1\u{7c0}34a567", 7),
            (" a", 1),
            ("\u{e9}", 2),
            ("\u{1f980}", 4),
            ("::", 1),
        ] {
            assert_eq!(estimated_tokens(text), tokens, "{text:?}");
        }
    }

    /// Where these are not known to be one token, a report loses more than it has to.
    #[test]
    fn the_signs_of_json_and_rust_go_in_pairs()
    {
        for pair in [
            "\",", "\\\"", ",\"", "::", "..", "//", "->", "=>", "{\"", "},", "[{", "],", "()", ");", ">,", "</", "',",
            ";\"", "`,", " {", " a",
        ] {
            assert_eq!(estimated_tokens(pair), 1, "{pair:?}");
        }
        // One sign goes with the word after it, two go together.
        assert_eq!(estimated_tokens("a_b"), 2);
        assert_eq!(estimated_tokens("a__b"), 4);
    }
}
