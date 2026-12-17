//! Reading a USB serial adapter's identity from sysfs, as a container without udev sees it.

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};

    use fenpos_agent::serial::sysfs::{UsbIdentity, usb_identity};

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
}
