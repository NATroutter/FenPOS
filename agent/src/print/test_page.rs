//! A page that exercises a printer's configuration.
//!
//! It answers the questions that come up when a printer misbehaves: is the paper width right,
//! does the codepage carry the characters this site needs, and do the style commands take effect.
//! The column ruler makes a wrong `columns` setting visible at a glance.
//!
//! Composed on the agent rather than the server, because a test page exists to prove what the
//! printer does with the settings this agent holds. Compiled from the server's copy it would
//! still pass if the two had diverged, which is the fault someone reaches for a test page to find.
//!
//! The logo is printed only if the resolver holds it at this device's paper width. The check asks
//! the same resolver the compile will use, so a page this builds always compiles, one block
//! fewer on paper nobody bundled for.
//!
//! There is no `<drawer>` here and no way to add one: the tag does not exist in the markup this
//! agent parses, so a printer alignment check can never pop the till.

use super::bundled;
use crate::device::settings::Device;
use crate::encoding::codepage;
use crate::markup::images::ImageResolver;

/// Characters worth checking, of which only the representable ones are printed.
const CANDIDATES: &str = "ABC abc 123 .,:;!? #%&*()[] +-=/ ÄÖÅäöå éèü ñ ç £ € §";

/// Payload for the barcode. Code 39's alphabet is digits, uppercase, space and `-.$/+%`.
const BARCODE_CONTENT: &str = "FENPOS";

/// Payload for the QR code: short enough to stay a low version at the default module size.
const QR_CONTENT: &str = "https://natroutter.fi";

/// Payload for the PDF417 symbol.
const PDF417_CONTENT: &str = "FENPOS TEST";

/// The width the logo is asked for, and the width the presence check asks about.
///
/// A hundred is what a bare `<image>` means, so the two must be the same number or the page could
/// include a tag that then fails to resolve.
const LOGO_WIDTH_PERCENT: u8 = 100;

/// Builds the request body for a device's test page.
///
/// `images` decides whether the logo is printed. Pass the same resolver the compile will use.
pub fn body_for(device: &Device, images: &dyn ImageResolver) -> String {
    let columns = device.print.columns();
    let mut lines: Vec<String> = Vec::new();

    lines.push("<align to=center><bold>FenPOS test page</bold></align>".to_string());
    lines.push("<hr>".to_string());
    lines.push(format!("Device:   {}", device.name));
    lines.push(format!("Columns:  {columns}"));
    lines.push(format!("Codepage: {}", device.print.codepage().wire()));
    lines.push("<hr>".to_string());

    lines.push("Width ruler (should end exactly here):".to_string());
    lines.push(ruler(columns));

    lines.push("<hr>".to_string());
    lines.push(
        "<bold>bold</bold> <underline>underline</underline> <invert>invert</invert>".to_string(),
    );
    lines.push("<size width=2 height=2>Double</size>".to_string());
    lines.push("<align to=left>left</align>".to_string());
    lines.push("<align to=center>center</align>".to_string());
    lines.push("<align to=right>right</align>".to_string());

    lines.push("<hr>".to_string());
    lines.push("Codepage sample:".to_string());
    lines.push(sample_for(device));

    lines.push("<hr>".to_string());
    lines.push("Blocks:".to_string());
    lines.push(format!("<align to=center><qr>{QR_CONTENT}</qr></align>"));
    lines.push(format!(
        "<align to=center><barcode type=CODE39>{BARCODE_CONTENT}</barcode></align>"
    ));
    lines.push(format!(
        "<align to=center><pdf417>{PDF417_CONTENT}</pdf417></align>"
    ));
    if images.resolve(bundled::NAME, LOGO_WIDTH_PERCENT).is_some() {
        lines.push(format!(
            "<align to=center><image>{}</image></align>",
            bundled::NAME
        ));
    }

    lines.push("<feed lines=3>".to_string());
    lines.push("<cut>".to_string());

    let data = serde_json::Value::String(lines.join("\n"));
    format!("{{\"data\":{data}}}")
}

/// A ruler marking every tenth column, so a miscount is obvious on paper.
fn ruler(columns: u16) -> String {
    (1..=columns)
        .map(|column| {
            if column % 10 == 0 {
                char::from(b'0' + ((column / 10) % 10) as u8)
            } else if column % 5 == 0 {
                '+'
            } else {
                '.'
            }
        })
        .collect()
}

/// The candidate characters the device's codepage can represent.
///
/// Anything else would make the device's own unsupported-character policy reject the test page,
/// which would say nothing useful about the printer.
fn sample_for(device: &Device) -> String {
    let codepage = device.print.codepage();
    CANDIDATES
        .chars()
        .filter(|&character| codepage::can_encode(codepage, character))
        .collect()
}
