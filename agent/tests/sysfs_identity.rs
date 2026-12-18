//! Reading a USB serial adapter's identity from sysfs, as a container without udev sees it.

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use fenpos_agent::enums::Connection;
    use fenpos_agent::serial::sysfs::{UsbIdentity, bound_ttys, usb_identity};
    use fenpos_agent::serial::system::bound_port;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fenpos-sysfs-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, file: &str, value: &str) {
        fs::write(dir.join(file), format!("{value}\n")).unwrap();
    }

    /// `class/tty/<name>/device` links into `devices/...`, as the kernel lays it out.
    fn link_tty(root: &Path, name: &str, device: &Path) {
        let class = root.join("class/tty").join(name);
        fs::create_dir_all(&class).unwrap();
        symlink(device, class.join("device")).unwrap();
    }

    #[test]
    fn reads_vendor_product_serial_and_description_from_the_usb_device() {
        let root = temp_root("usb");
        let usb_device = root.join("devices/pci0000:00/0000:00:14.0/usb1/1-1");
        let tty_device = usb_device.join("1-1:1.0/ttyUSB0");
        fs::create_dir_all(&tty_device).unwrap();
        // The root hub carries an identity too, and must not be the one picked.
        write(
            &root.join("devices/pci0000:00/0000:00:14.0/usb1"),
            "idVendor",
            "1d6b",
        );
        write(
            &root.join("devices/pci0000:00/0000:00:14.0/usb1"),
            "idProduct",
            "0002",
        );
        write(&usb_device, "idVendor", "0403");
        write(&usb_device, "idProduct", "6001");
        write(&usb_device, "serial", "A1B2");
        write(&usb_device, "manufacturer", "FTDI");
        write(&usb_device, "product", "FT232R USB UART");
        link_tty(&root, "ttyUSB0", &tty_device);

        assert_eq!(
            usb_identity(&root, "ttyUSB0"),
            Some(UsbIdentity {
                vendor_id: 0x0403,
                product_id: 0x6001,
                serial: Some("A1B2".to_string()),
                description: "FT232R USB UART".to_string(),
            })
        );
    }

    #[test]
    fn a_cdc_acm_port_is_one_level_below_the_usb_device() {
        let root = temp_root("acm");
        let usb_device = root.join("devices/pci0000:00/usb1/1-2");
        let interface = usb_device.join("1-2:1.0");
        fs::create_dir_all(&interface).unwrap();
        write(&usb_device, "idVendor", "0519");
        write(&usb_device, "idProduct", "2013");
        write(&usb_device, "manufacturer", "Star Micronics");
        link_tty(&root, "ttyACM0", &interface);

        assert_eq!(
            usb_identity(&root, "ttyACM0"),
            Some(UsbIdentity {
                vendor_id: 0x0519,
                product_id: 0x2013,
                serial: None,
                description: "Star Micronics".to_string(),
            })
        );
    }

    #[test]
    fn a_blank_serial_number_counts_as_none() {
        let root = temp_root("blank");
        let usb_device = root.join("devices/usb1/1-3");
        let tty_device = usb_device.join("1-3:1.0/ttyUSB1");
        fs::create_dir_all(&tty_device).unwrap();
        write(&usb_device, "idVendor", "1a86");
        write(&usb_device, "idProduct", "7523");
        write(&usb_device, "serial", "   ");
        link_tty(&root, "ttyUSB1", &tty_device);

        let identity = usb_identity(&root, "ttyUSB1").unwrap();
        assert_eq!(identity.serial, None);
        assert_eq!(identity.description, "");
    }

    #[test]
    fn a_port_with_no_usb_parent_has_no_identity() {
        let root = temp_root("uart");
        let device = root.join("devices/platform/serial8250/tty/ttyS0");
        fs::create_dir_all(&device).unwrap();
        link_tty(&root, "ttyS0", &device);

        assert_eq!(usb_identity(&root, "ttyS0"), None);
    }

    #[test]
    fn an_unknown_or_unsafe_name_has_no_identity() {
        let root = temp_root("names");
        assert_eq!(usb_identity(&root, "ttyUSB9"), None);
        assert_eq!(usb_identity(&root, "../ttyUSB0"), None);
        assert_eq!(usb_identity(&root, ""), None);
    }

    /// sysfs reports every attribute as one page long, and a page is 16 or 64 KiB on some ARM
    /// kernels. The size on disk says nothing about the value, so it must not decide whether the
    /// value is read.
    #[test]
    fn an_attribute_whose_file_is_larger_than_a_page_still_reads() {
        let root = temp_root("bigpage");
        let usb_device = root.join("devices/usb1/1-4");
        let tty_device = usb_device.join("1-4:1.0/ttyUSB2");
        fs::create_dir_all(&tty_device).unwrap();
        let padded = |value: &str| format!("{value}\n{}", "\n".repeat(64 * 1024));
        fs::write(usb_device.join("idVendor"), padded("0403")).unwrap();
        fs::write(usb_device.join("idProduct"), padded("6001")).unwrap();
        fs::write(usb_device.join("serial"), padded("A1B2")).unwrap();
        link_tty(&root, "ttyUSB2", &tty_device);

        let identity = usb_identity(&root, "ttyUSB2").unwrap();
        assert_eq!(identity.vendor_id, 0x0403);
        assert_eq!(identity.product_id, 0x6001);
        assert_eq!(identity.serial.as_deref(), Some("A1B2"));
    }

    /// Onboard UARTs sit on the platform bus on kernels before 6.5, where a scan that only knows
    /// the USB, PCI, PNP and serial-base buses never sees them.
    #[test]
    fn lists_every_tty_a_driver_has_bound_that_has_a_device_node() {
        let root = temp_root("bound");
        let dev = root.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let driver = root.join("bus/platform/drivers/serial8250");
        fs::create_dir_all(&driver).unwrap();

        // An onboard UART with a driver and a node.
        fs::create_dir_all(root.join("devices/platform/serial8250")).unwrap();
        symlink(&driver, root.join("devices/platform/serial8250/driver")).unwrap();
        link_tty(&root, "ttyS0", &root.join("devices/platform/serial8250"));
        fs::write(dev.join("ttyS0"), b"").unwrap();

        // The same, but with no node in this container.
        link_tty(&root, "ttyS1", &root.join("devices/platform/serial8250"));

        // A virtual console has no device at all.
        fs::create_dir_all(root.join("class/tty/tty0")).unwrap();
        fs::write(dev.join("tty0"), b"").unwrap();

        // A device no driver has claimed.
        let unbound = root.join("devices/platform/unbound");
        fs::create_dir_all(&unbound).unwrap();
        link_tty(&root, "ttyS2", &unbound);
        fs::write(dev.join("ttyS2"), b"").unwrap();

        assert_eq!(bound_ttys(&root, &dev), vec!["ttyS0".to_string()]);
    }

    #[test]
    fn no_tty_class_means_no_bound_ttys() {
        let root = temp_root("noclass");
        assert!(bound_ttys(&root, &root.join("dev")).is_empty());
    }

    /// A UART the kernel registered without any hardware behind it reports type 0.
    #[test]
    fn a_uart_whose_type_reads_zero_is_not_listed() {
        let root = temp_root("phantom");
        let dev = root.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let driver = root.join("bus/platform/drivers/serial8250");
        fs::create_dir_all(&driver).unwrap();
        fs::create_dir_all(root.join("devices/platform/serial8250")).unwrap();
        symlink(&driver, root.join("devices/platform/serial8250/driver")).unwrap();

        for (name, kind) in [("ttyS0", "4"), ("ttyS1", "0")] {
            link_tty(&root, name, &root.join("devices/platform/serial8250"));
            write(&root.join("class/tty").join(name), "type", kind);
            fs::write(dev.join(name), b"").unwrap();
        }
        // A tty that has no type file at all is still listed.
        link_tty(&root, "ttyS2", &root.join("devices/platform/serial8250"));
        fs::write(dev.join("ttyS2"), b"").unwrap();

        assert_eq!(
            bound_ttys(&root, &dev),
            vec!["ttyS0".to_string(), "ttyS2".to_string()]
        );
    }

    #[test]
    fn a_usb_adapter_found_by_the_sysfs_pass_keeps_its_identity() {
        let root = temp_root("boundusb");
        let usb_device = root.join("devices/usb1/1-5");
        let tty_device = usb_device.join("1-5:1.0/ttyUSB0");
        fs::create_dir_all(&tty_device).unwrap();
        write(&usb_device, "idVendor", "1a86");
        write(&usb_device, "idProduct", "7523");
        write(&usb_device, "serial", "S9");
        link_tty(&root, "ttyUSB0", &tty_device);

        let port = bound_port(&root, "ttyUSB0".to_string());

        assert_eq!(port.name, "ttyUSB0");
        assert_eq!(port.vendor_id, 0x1a86);
        assert_eq!(port.product_id, 0x7523);
        assert_eq!(port.serial_number.as_deref(), Some("S9"));
        assert_eq!(port.connection, Connection::Serial);
    }

    #[test]
    fn a_port_with_no_usb_parent_is_listed_with_a_blank_identity() {
        let root = temp_root("boundplain");
        let device = root.join("devices/platform/serial8250");
        fs::create_dir_all(&device).unwrap();
        link_tty(&root, "ttyS0", &device);

        let port = bound_port(&root, "ttyS0".to_string());

        assert_eq!((port.vendor_id, port.product_id), (0, 0));
        assert_eq!(port.serial_number, None);
        assert_eq!(port.connection, Connection::Serial);
    }
}
