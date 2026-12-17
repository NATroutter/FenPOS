//! The images a device can print because the server dithered and synced them to this agent.
//!
//! There is no image decoder here and no fetch path, so a picture prints only if its dots already
//! arrived with a `config.sync`. The link path draws on the same set, which is what stops a logo
//! printing from a job and failing from the console, or the reverse.
//!
//! Only the width the raster was dithered at resolves. The server dithers a stored asset once per
//! paper width, at the full printable width, so `<image width=50>` finds nothing even when
//! `<image>` finds the logo. Shrinking the raster here would resample the dither's own noise.

use std::collections::HashMap;
use std::sync::Arc;

use super::images::printed_width_dots;
use crate::device::settings::Device;
use crate::markup::images::ImageResolver;
use crate::markup::model::{Image, ModelError};

/// Synced rasters keyed by name and by the width in dots each was dithered for.
///
/// Cheap to clone: the rasters are shared, so a resolver can own a copy without holding a borrow
/// of the registry that built it.
#[derive(Debug, Clone, Default)]
pub struct SyncedImages {
    images: Arc<HashMap<String, HashMap<u16, Image>>>,
}

impl SyncedImages {
    /// Holds the given images, each under its name at its own width in dots.
    ///
    /// A later entry for the same name and width replaces an earlier one.
    pub fn new(images: impl IntoIterator<Item = (String, Image)>) -> SyncedImages {
        let mut held: HashMap<String, HashMap<u16, Image>> = HashMap::new();
        for (name, image) in images {
            held.entry(name)
                .or_default()
                .insert(image.width_dots(), image);
        }
        SyncedImages {
            images: Arc::new(held),
        }
    }

    /// Holds rasters given as name, width in dots, height in dots and packed dots.
    ///
    /// Refuses the whole set if any raster's packed length does not match its size, because a
    /// short raster would leave a printer reading the rest of a job as image data.
    pub fn from_rasters<N, P>(
        rasters: impl IntoIterator<Item = (N, u32, u32, P)>,
    ) -> Result<SyncedImages, ModelError>
    where
        N: Into<String>,
        P: Into<Arc<[u8]>>,
    {
        let images = rasters
            .into_iter()
            .map(|(name, width, height, packed)| {
                Image::new(width, height, packed).map(|image| (name.into(), image))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(SyncedImages::new(images))
    }

    /// The raster synced under `name` at exactly `width_dots`, if there is one.
    pub fn get(&self, name: &str, width_dots: u16) -> Option<Image> {
        self.images.get(name)?.get(&width_dots).cloned()
    }

    /// How many rasters are held, counting each width of an image once.
    pub fn len(&self) -> usize {
        self.images.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
    }
}

/// Builds a resolver over what this agent holds for one device.
pub fn for_device(device: &Device, synced: &SyncedImages) -> impl ImageResolver + use<> {
    let columns = device.print.columns();
    let synced = synced.clone();
    move |name: &str, width_percent: u8| {
        u16::try_from(printed_width_dots(width_percent, columns))
            .ok()
            .and_then(|width| synced.get(name, width))
    }
}
