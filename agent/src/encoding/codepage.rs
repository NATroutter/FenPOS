//! Narrowing Unicode text to the single-byte table a printer is switched to.

use super::tables;
use crate::enums::Codepage;

fn lookup(cp: Codepage, unit: u16) -> Option<u8> {
    let table = tables::table(cp);
    table
        .binary_search_by_key(&unit, |&(code, _)| code)
        .ok()
        .map(|i| table[i].1)
}

/// Whether the table has a byte for `c`. Anything above the BMP never does.
pub fn can_encode(cp: Codepage, c: char) -> bool {
    u16::try_from(c as u32).is_ok_and(|unit| lookup(cp, unit).is_some())
}

/// Encodes `s`, writing `?` for each code point the table cannot represent. A surrogate
/// pair counts once, which is what `String.getBytes` does with a charset's replacement.
pub fn encode(cp: Codepage, s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| {
            u16::try_from(c as u32)
                .ok()
                .and_then(|unit| lookup(cp, unit))
                .unwrap_or(b'?')
        })
        .collect()
}
