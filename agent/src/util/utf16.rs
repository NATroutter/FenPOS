/// Length in UTF-16 code units, the unit every text limit is measured in.
pub fn len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// The longest prefix of `s` that is at most `max` UTF-16 code units.
///
/// A character outside the BMP is two units and is kept or dropped whole, so the prefix never
/// ends in half of a surrogate pair.
pub fn truncate(s: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, ch) in s.char_indices() {
        units += ch.len_utf16();
        if units > max {
            return &s[..index];
        }
    }
    s
}
