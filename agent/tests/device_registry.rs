//! The translation from the wire's device set to the agent's, and the
//! synced image set held beside it.

use std::sync::Arc;
use std::time::Duration;

use fenpos_agent::device::registry::DeviceRegistry;
use fenpos_agent::device::settings::{Device, LimitSettings};
use fenpos_agent::enums::{Codepage, Connection, FlowControl, Parity};
use fenpos_agent::link::frames::{AssetRaster, DeviceConfig};

fn wire(
    name: &str,
    port: &str,
    reconnect_delay_seconds: u32,
    write_timeout_ms: u32,
) -> DeviceConfig {
    DeviceConfig {
        name: name.to_string(),
        port: port.to_string(),
        baud_rate: 19200,
        data_bits: 8,
        stop_bits: 1,
        parity: Parity::None,
        flow_control: FlowControl::None,
        write_timeout_ms,
        auto_connect: true,
        auto_reconnect: true,
        reconnect_delay_seconds,
        columns: 32,
        codepage: Codepage::Cp858,
        paused: false,
        max_queue_depth: 7,
        connection: Connection::Serial,
    }
}

fn device(name: &str) -> DeviceConfig {
    wire(name, "COM3", 5, 5000)
}

/// One raster of the given width, one dot tall.
fn raster(name: &str, width_dots: u32) -> AssetRaster {
    let data: Arc<[u8]> = vec![0u8; width_dots.div_ceil(8) as usize].into();
    AssetRaster {
        name: name.to_string(),
        width_dots,
        height_dots: 1,
        data,
    }
}

#[test]
fn translates_the_wire_units_into_durations() {
    let device = Device::try_from(wire("kitchen", "COM3", 100, 7500)).unwrap();

    assert_eq!(Duration::from_secs(100), device.serial.reconnect_delay());
    assert_eq!(Duration::from_millis(7500), device.serial.write_timeout());
}

#[test]
fn carries_every_serial_setting_through_unchanged() {
    let device = Device::try_from(wire("kitchen", "/dev/ttyUSB0", 5, 5000)).unwrap();

    let serial = &device.serial;
    assert_eq!("/dev/ttyUSB0", serial.port);
    assert_eq!(19200, serial.baud_rate);
    assert_eq!(8, serial.data_bits);
    assert_eq!(1, serial.stop_bits);
    assert_eq!(Parity::None, serial.parity);
    assert_eq!(FlowControl::None, serial.flow_control);
    assert!(serial.auto_connect);
    assert!(serial.auto_reconnect);
}

#[test]
fn carries_the_connection_type_into_the_serial_settings() {
    let mut config = wire("lp", "usb/lp0", 5, 5000);
    config.connection = Connection::UsbPrinter;

    let device = Device::try_from(config).unwrap();

    assert_eq!(Connection::UsbPrinter, device.serial.connection);
}

#[test]
fn takes_only_the_queue_depth_from_the_wire_and_keeps_its_own_ceilings() {
    let device = Device::try_from(wire("kitchen", "COM3", 5, 5000)).unwrap();

    assert_eq!(7, device.limits.max_queue_depth);
    assert_eq!(
        LimitSettings::DEFAULTS.max_line_chars,
        device.limits.max_line_chars
    );
    assert_eq!(
        LimitSettings::DEFAULTS.max_total_chars,
        device.limits.max_total_chars
    );
    assert_eq!(
        LimitSettings::DEFAULTS.max_output_lines,
        device.limits.max_output_lines
    );
}

#[test]
fn starts_empty_so_an_unpaired_agent_has_no_devices() {
    let registry = DeviceRegistry::new();

    assert_eq!(0, registry.size());
    assert!(registry.all().is_empty());
    assert!(registry.device("kitchen").is_none());
}

#[test]
fn keeps_the_order_the_server_sent_and_indexes_by_name() {
    let registry = DeviceRegistry::new();

    registry.apply(vec![
        wire("bar", "COM1", 5, 5000),
        wire("kitchen", "COM3", 5, 5000),
    ]);

    assert_eq!(vec!["bar", "kitchen"], registry.names());
    assert_eq!("COM3", registry.device("kitchen").unwrap().serial.port);
}

#[test]
fn replaces_the_whole_set_rather_than_merging_into_it() {
    let registry = DeviceRegistry::new();
    registry.apply(vec![
        wire("bar", "COM1", 5, 5000),
        wire("kitchen", "COM3", 5, 5000),
    ]);

    registry.apply(vec![wire("kitchen", "COM9", 5, 5000)]);

    assert_eq!(1, registry.size());
    assert!(registry.device("bar").is_none());
    assert_eq!("COM9", registry.device("kitchen").unwrap().serial.port);
}

#[test]
fn applying_the_same_snapshot_twice_produces_equal_devices() {
    let registry = DeviceRegistry::new();
    let snapshot = vec![wire("kitchen", "COM3", 5, 5000)];

    registry.apply(snapshot.clone());
    let first = registry.device("kitchen").unwrap();
    registry.apply(snapshot);

    assert_eq!(first, registry.device("kitchen").unwrap());
}

#[test]
fn an_empty_snapshot_leaves_no_devices() {
    let registry = DeviceRegistry::new();
    registry.apply(vec![wire("kitchen", "COM3", 5, 5000)]);

    registry.apply(vec![]);

    assert_eq!(0, registry.size());
}

#[test]
fn holds_a_raster_under_its_name_and_width() {
    let registry = DeviceRegistry::new();

    registry.apply_rasters(vec![raster("logo", 384), raster("logo", 504)]);

    assert_eq!(384, registry.raster("logo", 384).unwrap().width_dots);
    assert_eq!(504, registry.raster("logo", 504).unwrap().width_dots);
}

#[test]
fn has_no_raster_for_a_width_it_was_not_sent() {
    let registry = DeviceRegistry::new();
    registry.apply_rasters(vec![raster("logo", 384)]);

    assert!(registry.raster("logo", 252).is_none());
    assert!(registry.raster("stamp", 384).is_none());
}

#[test]
fn replaces_the_whole_image_set_rather_than_merging_into_it() {
    let registry = DeviceRegistry::new();
    registry.apply_rasters(vec![raster("logo", 384), raster("stamp", 384)]);

    registry.apply_rasters(vec![raster("logo", 384)]);

    assert_eq!(1, registry.raster_count());
    assert!(registry.raster("stamp", 384).is_none());
}

#[test]
fn an_empty_snapshot_leaves_no_images_either() {
    let registry = DeviceRegistry::new();
    registry.apply(vec![wire("kitchen", "COM3", 5, 5000)]);
    registry.apply_rasters(vec![raster("logo", 384)]);

    registry.apply(vec![]);
    registry.apply_rasters(vec![]);

    assert_eq!(0, registry.raster_count());
    assert!(registry.raster("logo", 384).is_none());
}

#[test]
fn reports_a_device_name_that_appeared_twice() {
    let registry = DeviceRegistry::new();

    let collapsed = registry.apply(vec![device("kitchen"), device("bar"), device("kitchen")]);

    assert_eq!(vec!["kitchen"], collapsed);
    assert_eq!(2, registry.size());
}

#[test]
fn reports_nothing_when_every_name_is_distinct() {
    let registry = DeviceRegistry::new();

    assert!(
        registry
            .apply(vec![device("kitchen"), device("bar")])
            .is_empty()
    );
}

#[test]
fn carries_the_paused_flag_the_operator_set() {
    assert!(
        !Device::try_from(wire("kitchen", "COM3", 5, 5000))
            .unwrap()
            .paused
    );
    let mut paused = wire("kitchen", "COM3", 5, 5000);
    paused.paused = true;
    assert!(Device::try_from(paused).unwrap().paused);
}

#[test]
fn the_last_entry_for_a_name_wins() {
    let registry = DeviceRegistry::new();

    registry.apply(vec![
        wire("kitchen", "COM1", 5, 5000),
        wire("kitchen", "COM2", 5, 5000),
    ]);

    assert_eq!("COM2", registry.device("kitchen").unwrap().serial.port);
}

/// The last entry for a name wins even when it is the broken one, so the device is dropped rather
/// than kept with settings the server has since replaced.
#[test]
fn a_broken_later_entry_for_a_name_drops_the_earlier_one() {
    let registry = DeviceRegistry::new();
    let mut broken = wire("kitchen", "COM2", 5, 5000);
    broken.columns = 0;

    let dropped = registry.apply(vec![
        wire("kitchen", "COM1", 5, 5000),
        device("bar"),
        broken,
    ]);

    assert_eq!(vec!["kitchen"], dropped);
    assert!(registry.device("kitchen").is_none());
    assert_eq!(vec!["bar"], registry.names());
}

/// A good entry after a broken one for the same name brings the device back, in the place the
/// name first appeared.
#[test]
fn a_good_entry_after_a_broken_one_for_a_name_wins() {
    let registry = DeviceRegistry::new();
    let mut broken = wire("kitchen", "COM2", 5, 5000);
    broken.columns = 0;

    let dropped = registry.apply(vec![
        wire("kitchen", "COM1", 5, 5000),
        broken,
        device("bar"),
        wire("kitchen", "COM3", 5, 5000),
    ]);

    assert_eq!(vec!["kitchen"], dropped);
    assert_eq!("COM3", registry.device("kitchen").unwrap().serial.port);
    assert_eq!(vec!["kitchen", "bar"], registry.names());
}

#[test]
fn a_device_with_no_columns_is_dropped_and_reported() {
    let registry = DeviceRegistry::new();
    let mut broken = wire("bar", "COM1", 5, 5000);
    broken.columns = 0;

    let dropped = registry.apply(vec![broken, device("kitchen")]);

    assert_eq!(vec!["bar"], dropped);
    assert_eq!(vec!["kitchen"], registry.names());
}

#[test]
fn a_later_raster_for_the_same_name_and_width_wins() {
    let registry = DeviceRegistry::new();
    let mut second = raster("logo", 384);
    second.height_dots = 2;
    second.data = vec![0u8; 96].into();

    registry.apply_rasters(vec![raster("logo", 384), second]);

    assert_eq!(1, registry.raster_count());
    assert_eq!(2, registry.raster("logo", 384).unwrap().height_dots);
}

#[test]
fn synced_resolves_the_current_rasters_and_stays_a_point_in_time_view() {
    let registry = DeviceRegistry::new();
    registry.apply_rasters(vec![raster("logo", 384)]);

    let view = registry.synced();
    registry.apply_rasters(vec![]);

    assert!(view.get("logo", 384).is_some());
    assert!(registry.synced().get("logo", 384).is_none());
}

#[test]
fn synced_is_empty_before_any_sync() {
    assert!(DeviceRegistry::new().synced().is_empty());
}
