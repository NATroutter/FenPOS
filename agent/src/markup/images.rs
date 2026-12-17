//! Where an `<image>` tag's dots come from.
//!
//! There is no image decoder on this side, so the only pictures that can be printed are the ones
//! the server already dithered and synced with the device configuration. Resolution therefore
//! happens while parsing, and an image that was never synced is a markup error at the tag's own
//! column rather than a failure behind a printer.

use super::model::Image;

/// Finds the dots for an image an `<image>` tag names.
///
/// Taken as a trait rather than a device registry so the parser knows nothing about devices and
/// its tests can supply a raster without one. The width is a percentage rather than dots for the
/// same reason: turning a share of the paper into dots needs the device's column count, which is
/// the implementation's business.
///
/// Resolvers are shared across threads, so they must be `Send + Sync`.
pub trait ImageResolver: Send + Sync {
    /// Finds a synced image.
    ///
    /// `name` is exactly as written between the tags and `width_percent` is the share of the
    /// paper's width to print at, 1 to 100. Returns `None` when nothing was synced for that name
    /// at that printed width.
    fn resolve(&self, name: &str, width_percent: u8) -> Option<Image>;
}

/// A resolver holding nothing, for parses with no device in hand.
///
/// It refuses every name rather than failing, so an element naming an image still gets the
/// ordinary "this agent holds no such image" refusal, with a column.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoImages;

impl ImageResolver for NoImages {
    fn resolve(&self, _name: &str, _width_percent: u8) -> Option<Image> {
        None
    }
}

impl<F> ImageResolver for F
where
    F: Fn(&str, u8) -> Option<Image> + Send + Sync,
{
    fn resolve(&self, name: &str, width_percent: u8) -> Option<Image> {
        self(name, width_percent)
    }
}
