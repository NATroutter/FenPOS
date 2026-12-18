use fenpos_agent::enums::*;

macro_rules! round_trips {
    ($name:ident, $ty:ident) => {
        #[test]
        fn $name() {
            for variant in $ty::ALL {
                assert_eq!(Some(*variant), $ty::parse_wire(variant.wire()));
                assert_eq!(Some(*variant), $ty::parse_loose(variant.wire()));
                assert_eq!(
                    Some(*variant),
                    $ty::parse_loose(&format!(" {} ", variant.wire().to_lowercase()))
                );
            }
            assert_eq!(None, $ty::parse_wire(""));
            assert_eq!(None, $ty::parse_loose("  "));
            assert_eq!(None, $ty::parse_loose("nope"));
        }
    };
}

round_trips!(align_round_trips, Align);
round_trips!(barcode_system_round_trips, BarcodeSystem);
round_trips!(codepage_round_trips, Codepage);
round_trips!(connection_round_trips, Connection);
round_trips!(connection_status_round_trips, ConnectionStatus);
round_trips!(cut_mode_round_trips, CutMode);
round_trips!(flow_control_round_trips, FlowControl);
round_trips!(font_round_trips, Font);
round_trips!(job_state_round_trips, JobState);
round_trips!(linefeed_round_trips, Linefeed);
round_trips!(log_level_round_trips, LogLevel);
round_trips!(parity_round_trips, Parity);
round_trips!(unsupported_policy_round_trips, UnsupportedPolicy);

#[test]
fn parse_wire_is_exact_and_parse_loose_ignores_case() {
    assert_eq!(None, Codepage::parse_wire("cp437"));
    assert_eq!(None, Codepage::parse_wire(" CP437"));
    assert_eq!(Some(Codepage::Cp437), Codepage::parse_loose("cp437"));
}

#[test]
fn wire_names_are_the_documented_constants() {
    assert_eq!("ISO8859_7", Codepage::Iso8859_7.wire());
    assert_eq!("NO_DEVICE", ConnectionStatus::NoDevice.wire());
    assert_eq!(
        "FAILED_TO_CONNECT",
        ConnectionStatus::FailedToConnect.wire()
    );
    assert_eq!("XONXOFF_OUT", FlowControl::XonxoffOut.wire());
    assert_eq!("CODE128", BarcodeSystem::Code128.wire());
    assert_eq!("UPCA", BarcodeSystem::Upca.wire());
}

#[test]
fn each_codepage_selects_its_escpos_table() {
    let expected = [
        (Codepage::Cp437, 0),
        (Codepage::Cp850, 2),
        (Codepage::Cp860, 3),
        (Codepage::Cp863, 4),
        (Codepage::Cp865, 5),
        (Codepage::Cp857, 13),
        (Codepage::Iso8859_7, 15),
        (Codepage::Cp1252, 16),
        (Codepage::Cp866, 17),
        (Codepage::Cp852, 18),
        (Codepage::Cp858, 19),
        (Codepage::Cp1250, 45),
        (Codepage::Cp1251, 46),
    ];
    assert_eq!(expected.len(), Codepage::ALL.len());
    for (codepage, table) in expected {
        assert_eq!(table, codepage.escpos_table(), "{codepage:?}");
    }
}

#[test]
fn connection_wires_and_labels() {
    let wires: Vec<&str> = Connection::ALL.iter().map(|c| c.wire()).collect();
    assert_eq!(vec!["SERIAL", "USB_PRINTER"], wires);
    assert_eq!("serial", Connection::Serial.label());
    assert_eq!("USB printer", Connection::UsbPrinter.label());
}

#[test]
fn connection_status_labels_and_usability() {
    assert_eq!("Connected", ConnectionStatus::Connected.label());
    assert_eq!("Disconnected", ConnectionStatus::Disconnected.label());
    assert_eq!("Device not found", ConnectionStatus::NoDevice.label());
    assert_eq!(
        "Connection failed",
        ConnectionStatus::FailedToConnect.label()
    );
    assert!(ConnectionStatus::Connected.is_usable());
    assert!(!ConnectionStatus::Disconnected.is_usable());
    assert!(!ConnectionStatus::NoDevice.is_usable());
    assert!(!ConnectionStatus::FailedToConnect.is_usable());
}

#[test]
fn linefeed_bytes() {
    assert_eq!(&[0x0A][..], Linefeed::Lf.bytes());
    assert_eq!(&[0x0D, 0x0A][..], Linefeed::Crlf.bytes());
    assert!(Linefeed::None.bytes().is_empty());
}

#[test]
fn job_state_terminal() {
    assert!(!JobState::Queued.is_terminal());
    assert!(!JobState::Printing.is_terminal());
    assert!(JobState::Completed.is_terminal());
    assert!(JobState::Failed.is_terminal());
    assert!(JobState::Cancelled.is_terminal());
}
