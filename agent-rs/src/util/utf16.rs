/// Length in UTF-16 code units, the unit every text limit is measured in.
pub fn len(s: &str) -> usize {
    s.encode_utf16().count()
}
