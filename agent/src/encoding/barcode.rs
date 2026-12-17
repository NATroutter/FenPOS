//! What each linear symbology accepts, and the `GS k` function that prints it.
//!
//! The patterns are those escpos-coffee checked content against. Each symbology keeps two
//! forms: the library's own pattern text, because the refusal quotes it and the message has
//! to read the same as before, and an equivalent written for the `regex` crate. They differ
//! in spelling only. Java's `\d` and `\p{Upper}` are ASCII-only, where the `regex` crate's
//! `\d` and `\p{Lu}` take in all of Unicode, so the Rust forms spell out `[0-9]` and `[A-Z]`.
//! `String.matches` demands the whole input, so every Rust form is anchored at both ends and
//! uses `$` without the multi-line flag, which never matches before a trailing newline.

use std::sync::LazyLock;

use regex::Regex;

use crate::enums::BarcodeSystem;

/// The highest function number that ends its data with NUL rather than declaring a length.
const LAST_FUNCTION_A: u8 = 6;

macro_rules! pattern {
    ($name:ident, $source:literal) => {
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($source).expect("barcode pattern compiles"));
    };
}

pattern!(UPCA, r"^[0-9]{11,12}$");
pattern!(UPCE, r"^(?:[0-9]{6}|0[0-9]{6,7}|0[0-9]{10,11})$");
pattern!(EAN13, r"^[0-9]{12,13}$");
pattern!(EAN8, r"^[0-9]{7,8}$");
pattern!(CODE39, r"^[0-9A-Z $%*+\-./]+$");
pattern!(ITF, r"^(?:[0-9]{2})+$");
pattern!(CODABAR, r"^[A-Da-d][0-9$+\-./:]*[A-Da-d]$");
pattern!(CODE93, r"^[\x00-\x7F]+$");
pattern!(CODE128, r"^\{[A-C][\x00-\x7F]+$");

/// The `m` of `GS k m`. Function A is used wherever the symbology has one, because cheap
/// printers implement it most reliably. Code 93 and Code 128 have only function B.
pub fn function(system: BarcodeSystem) -> u8 {
    match system {
        BarcodeSystem::Upca => 0,
        BarcodeSystem::Upce => 1,
        BarcodeSystem::Ean13 => 2,
        BarcodeSystem::Ean8 => 3,
        BarcodeSystem::Code39 => 4,
        BarcodeSystem::Itf => 5,
        BarcodeSystem::Codabar => 6,
        BarcodeSystem::Code93 => 72,
        BarcodeSystem::Code128 => 73,
    }
}

/// Whether the command declares its data length in one byte rather than ending with NUL.
pub fn declares_length(system: BarcodeSystem) -> bool {
    function(system) > LAST_FUNCTION_A
}

/// The pattern as escpos-coffee wrote it, for the refusal message.
pub fn library_pattern(system: BarcodeSystem) -> &'static str {
    match system {
        BarcodeSystem::Upca => r"\d{11,12}$",
        BarcodeSystem::Upce => r"^\d{6}$|^0{1}\d{6,7}$|^0{1}\d{10,11}$",
        BarcodeSystem::Ean13 => r"^\d{12,13}$",
        BarcodeSystem::Ean8 => r"^\d{7,8}$",
        BarcodeSystem::Code39 => r"^[\d\p{Upper}\ \$\%\*\+\-\.\/]+$",
        BarcodeSystem::Itf => r"^([\d]{2})+$",
        BarcodeSystem::Codabar => r"^[A-Da-d][\d\$\+\-\.\/\:]*[A-Da-d]$",
        BarcodeSystem::Code93 => r"^[\x00-\x7F]+$",
        BarcodeSystem::Code128 => r"^\{[A-C][\x00-\x7F]+$",
    }
}

/// Whether the symbology can carry `data`, already escaped where the symbology needs it.
pub fn accepts(system: BarcodeSystem, data: &str) -> bool {
    let pattern: &Regex = match system {
        BarcodeSystem::Upca => &UPCA,
        BarcodeSystem::Upce => &UPCE,
        BarcodeSystem::Ean13 => &EAN13,
        BarcodeSystem::Ean8 => &EAN8,
        BarcodeSystem::Code39 => &CODE39,
        BarcodeSystem::Itf => &ITF,
        BarcodeSystem::Codabar => &CODABAR,
        BarcodeSystem::Code93 => &CODE93,
        BarcodeSystem::Code128 => &CODE128,
    };
    pattern.is_match(data)
}
