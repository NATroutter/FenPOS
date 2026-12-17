//! Names and listing entries for Windows USB printers. Pure string work, so it runs everywhere.

use fenpos_agent::enums::Connection;
use fenpos_agent::serial::usb_name::{
    UsbInterface, UsbPrintId, disambiguate, entries_from_interfaces, parse_usbprint_path,
    usb_printer_name,
};

const GUID: &str = "{28d78fad-5a12-11d1-ae5b-0000f803a8c2}";

fn id(vendor_id: u16, product_id: u16, serial: Option<&str>) -> UsbPrintId {
    UsbPrintId {
        vendor_id,
        product_id,
        serial: serial.map(str::to_string),
        instance: None,
    }
}

fn interface(path: &str, description: &str) -> UsbInterface {
    UsbInterface {
        path: path.to_string(),
        description: description.to_string(),
    }
}

#[test]
fn parses_vid_pid_and_serial_from_an_interface_path() {
    let parsed = parse_usbprint_path(
        r"\\?\usb#vid_0416&pid_5011#abc123#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}",
    )
    .unwrap();
    assert_eq!(parsed, id(0x0416, 0x5011, Some("abc123")));
}

#[test]
fn a_generated_instance_id_is_not_a_serial() {
    let parsed = parse_usbprint_path(
        r"\\?\USB#VID_0416&PID_5011&MI_00#7&2a3b1c&0&0000#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}",
    )
    .unwrap();
    assert_eq!(parsed.serial, None);
    assert_eq!(parsed.instance.as_deref(), Some("7&2a3b1c&0&0000"));
}

#[test]
fn a_path_without_vid_and_pid_is_not_a_usb_printer() {
    assert_eq!(
        parse_usbprint_path(r"\\?\root#printer#0000#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"),
        None
    );
    assert_eq!(
        parse_usbprint_path(r"\\?\usb#vid_04&pid_5011#abc#{x}"),
        None
    );
    assert_eq!(parse_usbprint_path(r"\\?\usb#vid_0416#abc#{x}"), None);
    assert_eq!(parse_usbprint_path(""), None);
}

#[test]
fn a_path_with_the_guid_right_after_the_ids_has_no_serial() {
    let parsed = parse_usbprint_path(&format!(r"\\?\usb#vid_0416&pid_5011#{GUID}")).unwrap();
    assert_eq!(parsed.serial, None);
    assert_eq!(parsed.instance, None);
}

#[test]
fn names_carry_vid_pid_and_serial() {
    assert_eq!(
        usb_printer_name(&id(0x0416, 0x5011, Some("abc123"))),
        "USB-0416-5011-abc123"
    );
    assert_eq!(usb_printer_name(&id(0x0416, 0x5011, None)), "USB-0416-5011");
}

#[test]
fn unsafe_serial_characters_are_dropped() {
    assert!(serial_name("AB C/1").starts_with("USB-0416-5011-ABC1-"));
    assert!(serial_name(r"a\b").starts_with("USB-0416-5011-ab-"));
    for name in [
        serial_name("AB C/1"),
        serial_name(r"a\b"),
        serial_name("///"),
    ] {
        assert!(!name.contains([' ', '/', '\\']), "{name}");
    }
}

#[test]
fn a_serial_with_nothing_safe_in_it_is_named_by_its_hash_alone() {
    let name = serial_name("///");
    let hash = name.strip_prefix("USB-0416-5011-").unwrap();
    assert_eq!(hash.len(), 8);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(name, serial_name(r"\\\"));
}

#[test]
fn the_hash_of_a_serial_is_fixed() {
    // Pins the algorithm, since a name saved in a config must come out the same after an update.
    assert_eq!(serial_name("SN.1"), "USB-0416-5011-SN1-77847afd");
}

#[test]
fn a_long_serial_is_cut_to_sixty_four_characters_and_hashed() {
    let name = serial_name(&"x".repeat(100));
    assert!(name.starts_with(&format!("USB-0416-5011-{}-", "x".repeat(64))));
    assert_eq!(name.len(), "USB-0416-5011-".len() + 64 + 1 + 8);
}

fn serial_name(serial: &str) -> String {
    usb_printer_name(&id(0x0416, 0x5011, Some(serial)))
}

#[test]
fn serials_that_differ_only_in_dropped_characters_get_different_names() {
    let dotted = serial_name("SN.1");
    let plain = serial_name("SN1");
    assert_ne!(dotted, plain);
    // A serial that needed no cleaning keeps the plain readable name.
    assert_eq!(plain, "USB-0416-5011-SN1");
    assert!(dotted.starts_with("USB-0416-5011-SN1-"), "{dotted}");
    assert_eq!(dotted, serial_name("SN.1"));
}

#[test]
fn names_for_changed_serials_do_not_depend_on_listing_order() {
    let a = interface(&format!(r"\\?\usb#vid_0416&pid_5011#sn.1#{GUID}"), "");
    let b = interface(&format!(r"\\?\usb#vid_0416&pid_5011#sn1#{GUID}"), "");
    let forward = entries_from_interfaces(&[a.clone(), b.clone()]);
    let backward = entries_from_interfaces(&[b, a]);
    assert_eq!(forward[0].port.name, backward[1].port.name);
    assert_eq!(forward[1].port.name, backward[0].port.name);
    assert_ne!(forward[0].port.name, forward[1].port.name);
}

#[test]
fn serials_sharing_their_first_sixty_four_characters_get_different_names() {
    let first = serial_name(&format!("{}a", "x".repeat(64)));
    let second = serial_name(&format!("{}b", "x".repeat(64)));
    assert_ne!(first, second);
    assert!(first.starts_with(&format!("USB-0416-5011-{}-", "x".repeat(64))));
    assert!(!first.contains(['/', '\\']));
}

#[test]
fn a_serial_of_exactly_sixty_four_clean_characters_gets_no_hash() {
    assert_eq!(
        serial_name(&"y".repeat(64)),
        format!("USB-0416-5011-{}", "y".repeat(64))
    );
}

#[test]
fn a_device_without_a_serial_is_named_by_its_instance() {
    let with_instance = UsbPrintId {
        instance: Some("7&2a3b1c&0&0000".to_string()),
        ..id(0x0416, 0x5011, None)
    };
    assert_eq!(
        usb_printer_name(&with_instance),
        "USB-0416-5011-7-2a3b1c-0-0000"
    );
}

#[test]
fn identical_printers_without_a_serial_get_numbered() {
    let mut names = vec![
        "USB-0416-5011".to_string(),
        "USB-0416-5011".to_string(),
        "USB-1A86-7584".to_string(),
    ];
    disambiguate(&mut names);
    assert_eq!(names, ["USB-0416-5011", "USB-0416-5011-2", "USB-1A86-7584"]);
}

#[test]
fn a_number_that_is_already_a_name_is_skipped() {
    let mut names = vec![
        "USB-0416-5011".to_string(),
        "USB-0416-5011".to_string(),
        "USB-0416-5011-2".to_string(),
        "USB-0416-5011".to_string(),
    ];
    disambiguate(&mut names);
    assert_eq!(
        names,
        [
            "USB-0416-5011",
            "USB-0416-5011-3",
            "USB-0416-5011-2",
            "USB-0416-5011-4"
        ]
    );
}

#[test]
fn a_listing_becomes_ports_in_order_and_skips_malformed_entries() {
    let listing = vec![
        interface(
            &format!(r"\\?\usb#vid_0416&pid_5011#abc123#{GUID}"),
            "Receipt printer",
        ),
        interface(r"\\?\root#printer#0000#{x}", "Not USB"),
        interface(
            &format!(r"\\?\usb#vid_1a86&pid_7584&mi_00#7&2a3b1c&0&0000#{GUID}"),
            "",
        ),
    ];
    let entries = entries_from_interfaces(&listing);
    assert_eq!(entries.len(), 2);

    assert_eq!(entries[0].path, listing[0].path);
    assert_eq!(entries[0].port.name, "USB-0416-5011-abc123");
    assert_eq!(entries[0].port.description, "Receipt printer");
    assert_eq!(entries[0].port.vendor_id, 0x0416);
    assert_eq!(entries[0].port.product_id, 0x5011);
    assert_eq!(entries[0].port.serial_number.as_deref(), Some("abc123"));
    assert_eq!(entries[0].port.connection, Connection::UsbPrinter);

    assert_eq!(entries[1].path, listing[2].path);
    assert_eq!(entries[1].port.name, "USB-1A86-7584-7-2a3b1c-0-0000");
    assert_eq!(entries[1].port.serial_number, None);
    assert_eq!(entries[1].port.vendor_id, 0x1a86);
}

#[test]
fn two_printers_with_one_serial_get_distinct_names_and_their_own_paths() {
    let first = format!(r"\\?\usb#vid_0416&pid_5011#abc123#{GUID}");
    let second = format!(r"\\?\usb#vid_0416&pid_5011#abc123#{GUID}_b");
    let entries = entries_from_interfaces(&[interface(&first, ""), interface(&second, "")]);
    assert_eq!(entries[0].port.name, "USB-0416-5011-abc123");
    assert_eq!(entries[1].port.name, "USB-0416-5011-abc123-2");
    assert_eq!(entries[0].path, first);
    assert_eq!(entries[1].path, second);
}

#[test]
fn no_listed_name_holds_a_path_separator() {
    let listing = vec![interface(
        &format!(r"\\?\usb#vid_0416&pid_5011#a/b\c:d#{GUID}"),
        "",
    )];
    let name = &entries_from_interfaces(&listing)[0].port.name;
    assert!(name.starts_with("USB-0416-5011-abcd-"), "{name}");
    assert!(!name.contains(['/', '\\', ':', '#']));
}

#[test]
fn an_empty_listing_gives_no_ports() {
    assert!(entries_from_interfaces(&[]).is_empty());
}
