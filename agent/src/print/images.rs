//! Every image this agent can print: the ones the server synced, and the one it was built with.
//!
//! One resolver rather than two because the compile path takes one, and because the test page has
//! to ask exactly what the compile will ask. When the page's presence check and the compile that
//! follows consult different resolvers, the page can write a tag that then fails to resolve.
//!
//! Bundled first, synced second. The server refuses to create an asset under the bundled name, so
//! nothing legitimate arrives over the link under it. This order is the second lock: something
//! arriving under that name anyway cannot replace the picture on the test page. The bundled
//! resolver answers for one name only, so every other name falls straight through to the synced
//! set.

use super::bundled;
use super::synced::{self, SyncedImages};
use crate::device::settings::Device;
use crate::markup::images::ImageResolver;

/// Horizontal dots per character column at normal width.
///
/// Mirrors `DOTS_PER_COLUMN` in the server's markup blocks. The server keys a synced raster by the
/// width it computed and this looks it up by computing the same number, so a disagreement is a
/// lookup that misses rather than a slightly wrong picture.
const DOTS_PER_COLUMN: u32 = 12;

/// How wide an image prints, in dots, at least one.
///
/// Mirrors the server's `printedWidthDots`, rounding half up included: this is a lookup key and
/// both sides must produce the same integer. Integer arithmetic gives the same answer as rounding
/// the quotient half up in floating point, because the quotient is a whole number of hundredths
/// and only an exact half could round differently, which both round up.
pub(crate) fn printed_width_dots(width_percent: u8, columns: u16) -> u32 {
    let paper = u32::from(columns) * DOTS_PER_COLUMN;
    ((paper * u32::from(width_percent) + 50) / 100).max(1)
}

/// Builds the resolver the compile path uses for one device.
pub fn for_device(device: &Device, synced: &SyncedImages) -> impl ImageResolver + use<> {
    let bundled = bundled::for_device(device);
    let synced = synced::for_device(device, synced);
    move |name: &str, width_percent: u8| {
        bundled
            .resolve(name, width_percent)
            .or_else(|| synced.resolve(name, width_percent))
    }
}
