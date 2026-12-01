//! The byte range of a request for one widget file, read the same way by
//! every host that serves widget files.

use std::ops::Range;

/// The single byte range a `Range` header asks for, before the size of the
/// file is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WantedRange {
    From(u64),
    /// First and last byte, both included.
    Span(u64, u64),
    Last(u64),
}

fn number(value: &str) -> Option<u64> {
    let value = value.trim();
    (!value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

impl WantedRange {
    /// Reads a `Range` header value. Several ranges, a unit other than bytes
    /// and a malformed value all read as no range, which a host answers with
    /// the whole file.
    pub fn parse(value: &str) -> Option<Self> {
        let (unit, spec) = value.split_once('=')?;
        if !unit.trim().eq_ignore_ascii_case("bytes") || spec.contains(',') {
            return None;
        }
        let (first, last) = spec.split_once('-')?;
        match (first.trim().is_empty(), last.trim().is_empty()) {
            (true, false) => number(last).map(Self::Last),
            (false, true) => number(first).map(Self::From),
            (false, false) => {
                let (first, last) = (number(first)?, number(last)?);
                (first <= last).then_some(Self::Span(first, last))
            }
            (true, true) => None,
        }
    }

    /// The bytes of a `size` byte file the range covers, or `None` when it
    /// lies outside the file.
    pub fn within(self, size: u64) -> Option<Range<u64>> {
        match self {
            Self::From(first) => (first < size).then_some(first..size),
            Self::Span(first, last) => {
                (first < size).then(|| first..last.saturating_add(1).min(size))
            }
            Self::Last(count) => (count > 0 && size > 0).then(|| size.saturating_sub(count)..size),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_byte_ranges_are_read_and_laid_over_the_file() {
        for (value, size, bytes) in [
            ("bytes=0-9", 100, Some(0..10)),
            ("bytes=10-", 100, Some(10..100)),
            ("bytes=-5", 100, Some(95..100)),
            ("bytes=-500", 100, Some(0..100)),
            ("bytes=5-100000000", 100, Some(5..100)),
            (" Bytes = 7 - 7 ", 100, Some(7..8)),
            ("bytes=99-", 100, Some(99..100)),
            ("bytes=100-", 100, None),
            ("bytes=100-200", 100, None),
            ("bytes=-0", 100, None),
            ("bytes=0-", 0, None),
            ("bytes=-5", 0, None),
            ("bytes=0-18446744073709551615", 100, Some(0..100)),
        ] {
            let wanted = WantedRange::parse(value).unwrap_or_else(|| panic!("{value}"));
            assert_eq!(wanted.within(size), bytes, "{value} of {size}");
        }
    }

    #[test]
    fn anything_else_reads_as_no_range() {
        for value in [
            "bytes=0-1,5-6",
            "items=0-5",
            "bytes=5-2",
            "bytes=abc-",
            "bytes=+1-2",
            "bytes=1-+2",
            "bytes=-",
            "bytes=",
            "bytes",
            "",
            "bytes=1.5-2",
            "bytes=0-99999999999999999999999",
        ] {
            assert_eq!(WantedRange::parse(value), None, "{value}");
        }
    }
}
