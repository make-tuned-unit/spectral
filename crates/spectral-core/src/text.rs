//! Small helpers to read message text eight bytes at a time. They serve the
//! other crates of this workspace and may change with any release.

/// `text.split_once(": ")`, which every message goes through several times,
/// without setting up a substring search.
pub fn split_label(text: &str) -> Option<(&str, &str)> {
    let mut from = 0;
    loop {
        let colon = from + text[from..].find(':')?;
        if text.as_bytes().get(colon + 1) == Some(&b' ') {
            return Some((&text[..colon], &text[colon + 2..]));
        }
        from = colon + 1;
    }
}

/// Up to eight bytes from `at` on, the first one lowest. Zeros follow the end.
#[inline(always)]
pub fn eight(bytes: &[u8], at: usize) -> u64 {
    match bytes.get(at..at + 8).map(<[u8; 8]>::try_from) {
        Some(Ok(eight)) => u64::from_le_bytes(eight),
        _ => fewer(bytes, at),
    }
}

#[inline(never)]
fn fewer(bytes: &[u8], at: usize) -> u64 {
    let left = bytes.len().saturating_sub(at);
    let last = bytes
        .len()
        .checked_sub(8)
        .map(|from| bytes[from..].try_into());
    match last {
        _ if left == 0 => 0,
        Some(Ok(eight)) => u64::from_le_bytes(eight) >> (64 - 8 * left),
        _ => (bytes[at..].iter().rev()).fold(0, |all, &b| (all << 8) | u64::from(b)),
    }
}

const EACH: u64 = 0x0101_0101_0101_0101;

/// The top bit of each of these bytes outside `first..=last`, two of ASCII.
#[inline(always)]
const fn outside(eight: u64, first: u8, last: u8) -> u64 {
    let low = eight & (0x7F * EACH);
    // Neither sum carries into the next byte.
    let reaches = low + (0x80 - first as u64) * EACH;
    let passes = low + (0x7F - last as u64) * EACH;
    (eight | !reaches | passes) & (0x80 * EACH)
}

/// The top bit of each of these bytes that is not a lowercase letter.
#[inline(always)]
pub const fn not_lowercase(eight: u64) -> u64 {
    outside(eight, b'a', b'z')
}

/// The top bit of each of these bytes that is ASCII but no letter or digit.
#[inline(always)]
pub const fn separators(eight: u64) -> u64 {
    not_lowercase(eight | LOWERCASE) & outside(eight, b'0', b'9') & !eight
}

/// The top bit of each of these bytes that is neither an ASCII letter or
/// digit nor an apostrophe.
#[inline(always)]
pub const fn not_in_word(eight: u64) -> u64 {
    not_lowercase(eight | LOWERCASE) & outside(eight, b'0', b'9') & outside(eight, b'\'', b'\'')
}

/// This bit makes an ASCII letter lowercase. A space, a hyphen, an apostrophe
/// and a digit already have it.
pub const LOWERCASE: u64 = 0x2020_2020_2020_2020;

/// A mask over the lowest `count` bytes, or over all eight.
pub const fn low_bytes(count: usize) -> u64 {
    if count >= 8 {
        u64::MAX
    } else {
        (1 << (8 * count)) - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_label_ends_at_the_first_colon_and_space() {
        for text in [
            "",
            ":",
            ": ",
            "a",
            "a:",
            "a: b",
            "a:b: c",
            "a::  b: c",
            "é: ü: x",
            "a:\u{a0}b",
        ] {
            assert_eq!(split_label(text), text.split_once(": "), "{text:?}");
        }
    }

    #[test]
    fn eight_bytes_are_read_and_classified_like_one_at_a_time() {
        let text: Vec<u8> = (0..=255).chain(*b"zebra").collect();
        for len in [0, 1, 3, 7, 8, 9, text.len()] {
            for at in 0..len + 2 {
                let mut expected = [0u8; 8];
                for (i, byte) in expected.iter_mut().enumerate() {
                    *byte = text[..len].get(at + i).copied().unwrap_or(0);
                }
                let read = eight(&text[..len], at);
                assert_eq!(read, u64::from_le_bytes(expected), "{len} {at}");
                let lower = expected.map(|b| u8::from(!b.is_ascii_lowercase()) << 7);
                assert_eq!(not_lowercase(read).to_le_bytes(), lower);
                let word = expected.map(|b| b.is_ascii_alphanumeric() || b == b'\'');
                let word = word.map(|in_word| u8::from(!in_word) << 7);
                assert_eq!(not_in_word(read).to_le_bytes(), word);
                let ends = expected.map(|b| b.is_ascii() && !b.is_ascii_alphanumeric());
                let ends = ends.map(|separates| u8::from(separates) << 7);
                assert_eq!(separators(read).to_le_bytes(), ends);
            }
        }
        assert_eq!(
            [low_bytes(0), low_bytes(1), low_bytes(7)],
            [0, 0xFF, u64::MAX >> 8]
        );
        assert_eq!([low_bytes(8), low_bytes(90)], [u64::MAX; 2]);
    }
}
