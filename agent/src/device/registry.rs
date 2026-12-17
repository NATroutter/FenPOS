//! The device set and image rasters the server last pushed.
//!
//! `config.sync` is always a whole snapshot rather than a delta, so replacing is wholesale and
//! idempotent: an agent that missed changes while disconnected converges on reconnect without
//! either side tracking what the other has seen. The registry starts empty and is replaced
//! whenever a sync arrives, so everything downstream copes with devices appearing and
//! disappearing while it runs.
//!
//! Each replacement builds a new immutable snapshot and swaps it in whole. A reader clones the
//! `Arc` under a brief read lock and then works on a snapshot that can never change under it, so
//! it never sees a half-applied sync and never waits on the link thread applying one.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use super::settings::Device;
use crate::link::frames::{AssetRaster, DeviceConfig};
use crate::markup::model::Image;
use crate::print::synced::SyncedImages;

/// Devices in the order the server sent them, indexed by name.
#[derive(Debug, Default)]
struct DeviceSnapshot {
    ordered: Vec<Device>,
    by_name: HashMap<String, usize>,
}

/// Rasters keyed by name and the width in dots each was dithered for, with the resolver set built
/// from them once so reading it costs a reference count.
#[derive(Debug, Default)]
struct RasterSnapshot {
    rasters: HashMap<(String, u32), AssetRaster>,
    synced: SyncedImages,
}

/// The device set and synced images, replaced whole by each `config.sync`.
#[derive(Debug, Default)]
pub struct DeviceRegistry {
    devices: RwLock<Arc<DeviceSnapshot>>,
    rasters: RwLock<Arc<RasterSnapshot>>,
}

impl DeviceRegistry {
    /// An empty registry, which is what an unpaired agent has.
    pub fn new() -> DeviceRegistry {
        DeviceRegistry::default()
    }

    /// Replaces the whole device set.
    ///
    /// Returns every name that was dropped, in the order first seen: a name that appeared more
    /// than once, and a device whose settings cannot describe a working printer. The snapshot is
    /// authoritative so the last entry for a name wins, even when that entry is the broken one,
    /// and a device keeps the place its name first had among the working ones. A device that
    /// vanishes is something to report now rather than discover later from a job that will not
    /// print.
    pub fn apply(&self, configs: Vec<DeviceConfig>) -> Vec<String> {
        let mut slots: Vec<Option<Device>> = Vec::with_capacity(configs.len());
        let mut slot_of: HashMap<String, usize> = HashMap::with_capacity(configs.len());
        let mut dropped: Vec<String> = Vec::new();

        for config in configs {
            let name = config.name.clone();
            let device = Device::try_from(config).ok();
            let repeated = slot_of.contains_key(&name);
            if (device.is_none() || repeated) && !dropped.contains(&name) {
                dropped.push(name.clone());
            }
            match slot_of.get(&name) {
                Some(&slot) => slots[slot] = device,
                // A broken first entry takes no place, so the name lands where it first works.
                None if device.is_none() => {}
                None => {
                    slot_of.insert(name, slots.len());
                    slots.push(device);
                }
            }
        }

        let ordered: Vec<Device> = slots.into_iter().flatten().collect();
        let by_name = ordered
            .iter()
            .enumerate()
            .map(|(index, device)| (device.name.clone(), index))
            .collect();
        let snapshot = Arc::new(DeviceSnapshot { ordered, by_name });
        *self.devices.write().unwrap_or_else(PoisonError::into_inner) = snapshot;
        dropped
    }

    /// Replaces the whole set of synced images.
    ///
    /// Separate from [`apply`](Self::apply) because the two have different consequences: adopting
    /// devices reopens serial ports and rebuilds print queues, while adopting rasters is a swap.
    /// Both are driven by the same frame and neither is a delta.
    ///
    /// A later entry for a name and width wins over an earlier one.
    pub fn apply_rasters(&self, rasters: Vec<AssetRaster>) {
        let mut held: HashMap<(String, u32), AssetRaster> = HashMap::with_capacity(rasters.len());
        for raster in rasters {
            held.insert((raster.name.clone(), raster.width_dots), raster);
        }

        let synced = SyncedImages::new(held.values().filter_map(|raster| {
            Image::new(raster.width_dots, raster.height_dots, raster.data.clone())
                .ok()
                .map(|image| (raster.name.clone(), image))
        }));

        let snapshot = Arc::new(RasterSnapshot {
            rasters: held,
            synced,
        });
        *self.rasters.write().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    /// The raster synced under `name` at exactly `width_dots`, or `None` when this agent was not
    /// sent one. A width nobody synced is a miss rather than something to resize.
    pub fn raster(&self, name: &str, width_dots: u32) -> Option<AssetRaster> {
        self.raster_snapshot()
            .rasters
            .get(&(name.to_string(), width_dots))
            .cloned()
    }

    /// How many synced images this agent holds, counting each width separately.
    pub fn raster_count(&self) -> usize {
        self.raster_snapshot().rasters.len()
    }

    /// The device named `name`, if this agent has one.
    pub fn device(&self, name: &str) -> Option<Device> {
        let snapshot = self.device_snapshot();
        let index = *snapshot.by_name.get(name)?;
        snapshot.ordered.get(index).cloned()
    }

    /// Every device, in the order the server sent them.
    pub fn all(&self) -> Vec<Device> {
        self.device_snapshot().ordered.clone()
    }

    /// Every device name, in the order the server sent them.
    pub fn names(&self) -> Vec<String> {
        self.device_snapshot()
            .ordered
            .iter()
            .map(|device| device.name.clone())
            .collect()
    }

    /// How many devices this agent knows about.
    pub fn size(&self) -> usize {
        self.device_snapshot().ordered.len()
    }

    /// The images held right now, for `print::synced::for_device`.
    ///
    /// A point-in-time view: build one per compile and do not keep it across a config sync.
    pub fn synced(&self) -> SyncedImages {
        self.raster_snapshot().synced.clone()
    }

    fn device_snapshot(&self) -> Arc<DeviceSnapshot> {
        Arc::clone(&self.devices.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn raster_snapshot(&self) -> Arc<RasterSnapshot> {
        Arc::clone(&self.rasters.read().unwrap_or_else(PoisonError::into_inner))
    }
}
