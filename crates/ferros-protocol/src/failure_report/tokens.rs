//! How many tokens a text can cost at most.
//!
//! The limit of a report is in tokens of `o200k_base`, the measure of the repository's token
//! benchmark. This crate has no tokenizer, and a guess such as "four bytes a token" is wrong by a
//! factor of four for text that is not prose. So [`estimated_tokens`] is an upper bound that
//! follows from how byte-pair encoding works: it joins neighbours until no two neighbouring tokens
//! are together a token of the vocabulary. So where two bytes together are a token, they cannot
//! both be left as tokens of their own. It remains to count the most tokens that allows.
//!
//! The pairs in [`joins`] are facts about the vocabulary. `ferros-tests`
//! (`tests/portable/failure_report.rs`) compares the bound with the tokenizer for every three
//! ASCII characters and for random text.

/// The most `o200k_base` tokens that `text` can have. English prose and Rust output have less than
/// half as many.
#[must_use]
pub fn estimated_tokens(text: &str) -> usize
{
    let bytes = text.as_bytes();
    // The most tokens in the bytes so far; without the last one; and if the last token has more
    // than one byte.
    let (mut best, mut before, mut joined) = (0_usize, 0_usize, 0_usize);
    let mut digits = 0_usize;
    for (index, byte) in bytes.iter().enumerate() {
        if byte.is_ascii_digit() {
            // Digits are split into groups of three, and every group is a token.
            before = best;
            best += usize::from(digits.is_multiple_of(3));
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
