//! How each panel parity and flow-control setting maps onto the platform's port settings.
//!
//! The plans are pure, so every mapping is checked here. Only a real adapter can show that a
//! driver honors them.

#[cfg(target_os = "linux")]
mod linux {
    use fenpos_agent::device::settings::SerialSettings;
    use fenpos_agent::enums::{FlowControl, Parity};
    use fenpos_agent::serial::platform_linux::{TermiosPlan, apply, notice, termios_plan, verify};
    use fenpos_agent::serial::system::ApplyError;
    use nix::sys::termios::{ControlFlags, InputFlags};

    const DSR_DTR: &str =
        "DSR/DTR flow control is not available on Linux, so this printer runs without flow control";

    fn plan(parity: Parity, flow: FlowControl) -> TermiosPlan {
        termios_plan(parity, flow)
    }

    #[test]
    fn mark_parity_sets_parenb_cmspar_and_parodd() {
        let plan = plan(Parity::Mark, FlowControl::None);
        assert!(
            plan.cflag_set
                .contains(ControlFlags::PARENB | ControlFlags::CMSPAR | ControlFlags::PARODD)
        );
    }

    #[test]
    fn space_parity_sets_parenb_and_cmspar_without_parodd() {
        let plan = plan(Parity::Space, FlowControl::None);
        assert!(
            plan.cflag_set
                .contains(ControlFlags::PARENB | ControlFlags::CMSPAR)
        );
        assert!(!plan.cflag_set.contains(ControlFlags::PARODD));
        assert!(plan.cflag_clear.contains(ControlFlags::PARODD));
    }

    #[test]
    fn plain_parities_never_set_cmspar() {
        for parity in [Parity::None, Parity::Odd, Parity::Even] {
            let plan = plan(parity, FlowControl::None);
            assert!(!plan.cflag_set.contains(ControlFlags::CMSPAR), "{parity:?}");
            assert!(
                plan.cflag_clear.contains(ControlFlags::CMSPAR),
                "{parity:?}"
            );
        }
        assert!(
            plan(Parity::None, FlowControl::None)
                .cflag_clear
                .contains(ControlFlags::PARENB)
        );
        assert!(
            plan(Parity::Odd, FlowControl::None)
                .cflag_set
                .contains(ControlFlags::PARENB | ControlFlags::PARODD)
        );
        let even = plan(Parity::Even, FlowControl::None);
        assert!(even.cflag_set.contains(ControlFlags::PARENB));
        assert!(even.cflag_clear.contains(ControlFlags::PARODD));
    }

    #[test]
    fn rts_flow_control_sets_crtscts() {
        let plan = plan(Parity::None, FlowControl::Rts);
        assert!(plan.cflag_set.contains(ControlFlags::CRTSCTS));
        assert!(
            plan.iflag_clear
                .contains(InputFlags::IXON | InputFlags::IXOFF)
        );
    }

    #[test]
    fn cts_flow_control_sets_crtscts() {
        let plan = plan(Parity::None, FlowControl::Cts);
        assert!(plan.cflag_set.contains(ControlFlags::CRTSCTS));
    }

    #[test]
    fn xonxoff_in_sets_ixoff_only() {
        let plan = plan(Parity::None, FlowControl::XonxoffIn);
        assert!(plan.iflag_set.contains(InputFlags::IXOFF));
        assert!(!plan.iflag_set.contains(InputFlags::IXON));
        assert!(plan.iflag_clear.contains(InputFlags::IXON));
        assert!(plan.cflag_clear.contains(ControlFlags::CRTSCTS));
    }

    #[test]
    fn xonxoff_out_sets_ixon_only() {
        let plan = plan(Parity::None, FlowControl::XonxoffOut);
        assert!(plan.iflag_set.contains(InputFlags::IXON));
        assert!(!plan.iflag_set.contains(InputFlags::IXOFF));
        assert!(plan.iflag_clear.contains(InputFlags::IXOFF));
        assert!(plan.cflag_clear.contains(ControlFlags::CRTSCTS));
    }

    #[test]
    fn no_flow_control_clears_every_flow_flag() {
        let plan = plan(Parity::None, FlowControl::None);
        assert!(plan.cflag_clear.contains(ControlFlags::CRTSCTS));
        assert!(
            plan.iflag_clear
                .contains(InputFlags::IXON | InputFlags::IXOFF)
        );
        assert!(plan.iflag_set.is_empty());
    }

    #[test]
    fn dsr_and_dtr_flow_control_run_with_no_flow_flags_on_linux() {
        for flow in [FlowControl::Dsr, FlowControl::Dtr] {
            let plan = plan(Parity::Mark, flow);
            assert!(!plan.cflag_set.contains(ControlFlags::CRTSCTS), "{flow:?}");
            assert!(plan.cflag_clear.contains(ControlFlags::CRTSCTS), "{flow:?}");
            assert!(plan.iflag_set.is_empty(), "{flow:?}");
            assert!(
                plan.iflag_clear
                    .contains(InputFlags::IXON | InputFlags::IXOFF),
                "{flow:?}"
            );
            assert!(
                plan.cflag_set
                    .contains(ControlFlags::PARENB | ControlFlags::CMSPAR | ControlFlags::PARODD),
                "{flow:?}"
            );
        }
    }

    #[test]
    fn only_dsr_and_dtr_carry_a_notice() {
        for flow in [FlowControl::Dsr, FlowControl::Dtr] {
            assert_eq!(notice(&settings(Parity::None, flow)), Some(DSR_DTR));
        }
        for flow in [
            FlowControl::None,
            FlowControl::Rts,
            FlowControl::Cts,
            FlowControl::XonxoffIn,
            FlowControl::XonxoffOut,
        ] {
            assert_eq!(notice(&settings(Parity::None, flow)), None, "{flow:?}");
        }
    }

    #[test]
    fn a_dropped_cmspar_is_reported_by_setting_name() {
        let plan = plan(Parity::Mark, FlowControl::None);
        let applied = ControlFlags::PARENB | ControlFlags::PARODD | ControlFlags::CS8;

        let error = verify(
            &plan,
            applied,
            InputFlags::empty(),
            &settings(Parity::Mark, FlowControl::None),
        )
        .unwrap_err();

        assert_eq!(error, "MARK parity is not supported by this port's driver");
    }

    #[test]
    fn a_dropped_crtscts_is_a_warning_and_the_port_still_opens() {
        let plan = plan(Parity::None, FlowControl::Rts);

        let warning = verify(
            &plan,
            ControlFlags::CS8,
            InputFlags::empty(),
            &settings(Parity::None, FlowControl::Rts),
        )
        .unwrap();

        assert_eq!(
            warning.as_deref(),
            Some(
                "RTS flow control is not supported by this port's driver, so this printer may run without flow control"
            )
        );
    }

    #[test]
    fn a_dropped_software_flow_flag_is_a_warning() {
        let plan = plan(Parity::None, FlowControl::XonxoffOut);

        let warning = verify(
            &plan,
            ControlFlags::CS8,
            InputFlags::empty(),
            &settings(Parity::None, FlowControl::XonxoffOut),
        )
        .unwrap();

        assert!(warning.is_some());
    }

    #[test]
    fn changed_data_bits_or_stop_bits_are_refused() {
        let plan = plan(Parity::None, FlowControl::None);
        let mut seven = settings(Parity::None, FlowControl::None);
        seven.data_bits = 7;
        assert_eq!(
            verify(&plan, ControlFlags::CS8, InputFlags::empty(), &seven).unwrap_err(),
            "7 data bits are not supported by this port's driver"
        );

        let mut two = settings(Parity::None, FlowControl::None);
        two.stop_bits = 2;
        assert_eq!(
            verify(&plan, ControlFlags::CS8, InputFlags::empty(), &two).unwrap_err(),
            "2 stop bits are not supported by this port's driver"
        );
        verify(
            &plan,
            ControlFlags::CS8 | ControlFlags::CSTOPB,
            InputFlags::empty(),
            &two,
        )
        .unwrap();
    }

    fn settings(parity: Parity, flow: FlowControl) -> SerialSettings {
        pty_settings(parity, flow)
    }

    /// A pseudo terminal stands in for a driver: the kernel's pty driver keeps flow-control flags
    /// but always clears PARENB and forces eight data bits, so it shows both paths of the
    /// read-back check on a real kernel.
    fn pty_settings(parity: Parity, flow: FlowControl) -> SerialSettings {
        SerialSettings {
            port: "pty".to_string(),
            connection: fenpos_agent::enums::Connection::Serial,
            baud_rate: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity,
            flow_control: flow,
            auto_connect: false,
            auto_reconnect: false,
            reconnect_delay_seconds: 1,
            write_timeout_ms: 1000,
        }
    }

    fn pty() -> nix::pty::OpenptyResult {
        nix::pty::openpty(None, None).unwrap()
    }

    #[test]
    fn apply_sets_flow_control_flags_a_driver_keeps() {
        let pty = pty();
        for flow in [
            FlowControl::None,
            FlowControl::Rts,
            FlowControl::Cts,
            FlowControl::XonxoffIn,
            FlowControl::XonxoffOut,
        ] {
            assert_eq!(
                apply(&pty.slave, &pty_settings(Parity::None, flow)).unwrap(),
                None,
                "{flow:?}"
            );
            let held = nix::sys::termios::tcgetattr(&pty.slave).unwrap();
            let plan = termios_plan(Parity::None, flow);
            assert!(held.control_flags.contains(plan.cflag_set), "{flow:?}");
            assert!(held.input_flags.contains(plan.iflag_set), "{flow:?}");
            assert!(!held.input_flags.intersects(plan.iflag_clear), "{flow:?}");
        }
    }

    #[test]
    fn apply_reports_parity_a_driver_dropped() {
        let pty = pty();
        for (parity, name) in [(Parity::Mark, "MARK"), (Parity::Space, "SPACE")] {
            assert_eq!(
                apply(&pty.slave, &pty_settings(parity, FlowControl::None)).unwrap_err(),
                ApplyError::Unsupported(format!(
                    "{name} parity is not supported by this port's driver"
                ))
            );
        }
    }

    #[test]
    fn apply_reports_data_bits_a_driver_dropped() {
        let pty = pty();
        let mut seven = pty_settings(Parity::None, FlowControl::None);
        seven.data_bits = 7;
        assert_eq!(
            apply(&pty.slave, &seven).unwrap_err(),
            ApplyError::Unsupported("7 data bits are not supported by this port's driver".into())
        );
    }

    #[test]
    fn apply_opens_dsr_and_dtr_with_no_flow_control() {
        let pty = pty();
        for flow in [FlowControl::Dsr, FlowControl::Dtr] {
            apply(&pty.slave, &pty_settings(Parity::None, FlowControl::Rts)).unwrap();

            assert_eq!(
                apply(&pty.slave, &pty_settings(Parity::None, flow)).unwrap(),
                None,
                "{flow:?}"
            );

            let held = nix::sys::termios::tcgetattr(&pty.slave).unwrap();
            assert!(
                !held.control_flags.contains(ControlFlags::CRTSCTS),
                "{flow:?}"
            );
            assert!(
                !held
                    .input_flags
                    .intersects(InputFlags::IXON | InputFlags::IXOFF),
                "{flow:?}"
            );
        }
    }

    /// A failed system call says nothing about whether the port can carry the settings, so it must
    /// not stop the reconnect loop for good.
    #[test]
    fn a_failed_system_call_is_a_failure_that_can_be_retried() {
        let not_a_tty = std::fs::File::open("/dev/null").unwrap();

        let error = apply(&not_a_tty, &pty_settings(Parity::None, FlowControl::None)).unwrap_err();

        assert!(
            matches!(&error, ApplyError::Failed(reason) if reason.starts_with("Could not read the port settings")),
            "{error:?}"
        );
    }

    #[test]
    fn settings_that_stuck_verify() {
        let plan = plan(Parity::Space, FlowControl::XonxoffOut);

        let warning = verify(
            &plan,
            ControlFlags::PARENB | ControlFlags::CMSPAR | ControlFlags::CS8,
            InputFlags::IXON,
            &settings(Parity::Space, FlowControl::XonxoffOut),
        )
        .unwrap();

        assert_eq!(warning, None);
    }
}

#[cfg(windows)]
mod windows {
    use fenpos_agent::device::settings::SerialSettings;
    use fenpos_agent::enums::{FlowControl, Parity};
    use fenpos_agent::serial::platform_windows::{
        DTR_CONTROL_ENABLE, DTR_CONTROL_HANDSHAKE, DcbPlan, RTS_CONTROL_ENABLE,
        RTS_CONTROL_HANDSHAKE, dcb_plan, notice, set_failure, verify,
    };
    use fenpos_agent::serial::system::ApplyError;
    use windows_sys::Win32::Devices::Communication::{
        DCB, EVENPARITY, MARKPARITY, NOPARITY, ODDPARITY, ONESTOPBIT, SPACEPARITY, TWOSTOPBITS,
    };
    use windows_sys::Win32::Foundation::{ERROR_GEN_FAILURE, ERROR_INVALID_PARAMETER};

    fn flow(flow: FlowControl) -> DcbPlan {
        dcb_plan(Parity::None, flow)
    }

    #[test]
    fn every_parity_maps_to_its_dcb_value() {
        assert_eq!(dcb_plan(Parity::None, FlowControl::None).parity, NOPARITY);
        assert_eq!(dcb_plan(Parity::Odd, FlowControl::None).parity, ODDPARITY);
        assert_eq!(dcb_plan(Parity::Even, FlowControl::None).parity, EVENPARITY);
        assert!(!dcb_plan(Parity::None, FlowControl::None).check_parity);
        assert!(dcb_plan(Parity::Even, FlowControl::None).check_parity);
    }

    #[test]
    fn mark_parity_is_markparity() {
        let plan = dcb_plan(Parity::Mark, FlowControl::None);
        assert_eq!(plan.parity, MARKPARITY);
        assert!(plan.check_parity);
    }

    #[test]
    fn space_parity_is_spaceparity() {
        let plan = dcb_plan(Parity::Space, FlowControl::None);
        assert_eq!(plan.parity, SPACEPARITY);
        assert!(plan.check_parity);
    }

    #[test]
    fn rts_flow_control_is_rts_handshake() {
        let plan = flow(FlowControl::Rts);
        assert_eq!(plan.rts_control, RTS_CONTROL_HANDSHAKE);
        // RTS handshaking pairs with watching CTS, as the line was always configured.
        assert!(plan.out_cts_flow);
        assert_eq!(plan.dtr_control, DTR_CONTROL_ENABLE);
        assert!(!plan.out_dsr_flow);
    }

    #[test]
    fn cts_flow_control_is_cts_output_flow() {
        let plan = flow(FlowControl::Cts);
        assert!(plan.out_cts_flow);
        assert_eq!(plan.rts_control, RTS_CONTROL_ENABLE);
    }

    #[test]
    fn dsr_flow_control_is_dsr_output_flow() {
        let plan = flow(FlowControl::Dsr);
        assert!(plan.out_dsr_flow);
        assert!(plan.dsr_sensitivity);
        assert_eq!(plan.dtr_control, DTR_CONTROL_ENABLE);
    }

    #[test]
    fn dtr_flow_control_is_dtr_handshake() {
        let plan = flow(FlowControl::Dtr);
        assert_eq!(plan.dtr_control, DTR_CONTROL_HANDSHAKE);
        assert!(plan.out_dsr_flow);
        assert_eq!(plan.rts_control, RTS_CONTROL_ENABLE);
        assert!(!plan.out_cts_flow);
    }

    #[test]
    fn xonxoff_in_is_in_x_only() {
        let plan = flow(FlowControl::XonxoffIn);
        assert!(plan.in_x);
        assert!(!plan.out_x);
    }

    #[test]
    fn xonxoff_out_is_out_x_only() {
        let plan = flow(FlowControl::XonxoffOut);
        assert!(plan.out_x);
        assert!(!plan.in_x);
    }

    #[test]
    fn no_flow_control_asserts_the_lines_and_watches_none() {
        let plan = flow(FlowControl::None);
        assert_eq!(plan.rts_control, RTS_CONTROL_ENABLE);
        assert_eq!(plan.dtr_control, DTR_CONTROL_ENABLE);
        assert!(!plan.out_cts_flow && !plan.out_dsr_flow && !plan.dsr_sensitivity);
        assert!(!plan.in_x && !plan.out_x);
    }

    #[test]
    fn the_plan_lands_in_the_dcb_bitfield() {
        // SAFETY: DCB is a plain C struct for which all zero bytes is a valid value.
        let mut dcb: DCB = unsafe { std::mem::zeroed() };
        dcb._bitfield = u32::MAX;

        dcb_plan(Parity::Mark, FlowControl::Dtr).write_into(&mut dcb);

        assert_eq!(dcb.Parity, MARKPARITY);
        let bit = |n: u32| (dcb._bitfield >> n) & 1;
        assert_eq!(bit(0), 1, "fBinary");
        assert_eq!(bit(1), 1, "fParity");
        assert_eq!(bit(2), 0, "fOutxCtsFlow");
        assert_eq!(bit(3), 1, "fOutxDsrFlow");
        assert_eq!(
            (dcb._bitfield >> 4) & 0b11,
            DTR_CONTROL_HANDSHAKE,
            "fDtrControl"
        );
        assert_eq!(bit(6), 1, "fDsrSensitivity");
        assert_eq!(bit(7), 1, "fTXContinueOnXoff");
        assert_eq!(bit(8), 0, "fOutX");
        assert_eq!(bit(9), 0, "fInX");
        assert_eq!(bit(10), 0, "fErrorChar");
        assert_eq!(bit(11), 0, "fNull");
        assert_eq!(
            (dcb._bitfield >> 12) & 0b11,
            RTS_CONTROL_ENABLE,
            "fRtsControl"
        );
        assert_eq!(bit(14), 0, "fAbortOnError");
        assert_eq!(dcb.XonChar, 17);
        assert_eq!(dcb.XoffChar, 19);
    }

    #[test]
    fn the_plan_reads_back_from_a_dcb() {
        // SAFETY: DCB is a plain C struct for which all zero bytes is a valid value.
        let mut dcb: DCB = unsafe { std::mem::zeroed() };
        let plan = dcb_plan(Parity::Space, FlowControl::XonxoffIn);
        plan.write_into(&mut dcb);

        assert_eq!(DcbPlan::read_from(&dcb), plan);
    }

    fn settings(parity: Parity, flow: FlowControl) -> SerialSettings {
        SerialSettings {
            port: "COM3".to_string(),
            connection: fenpos_agent::enums::Connection::Serial,
            baud_rate: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity,
            flow_control: flow,
            auto_connect: false,
            auto_reconnect: false,
            reconnect_delay_seconds: 1,
            write_timeout_ms: 1000,
        }
    }

    /// A DCB holding `settings` exactly as planned, with eight data bits and one stop bit.
    fn applied(settings: &SerialSettings) -> DCB {
        // SAFETY: DCB is a plain C struct for which all zero bytes is a valid value.
        let mut dcb: DCB = unsafe { std::mem::zeroed() };
        dcb_plan(settings.parity, settings.flow_control).write_into(&mut dcb);
        dcb.ByteSize = 8;
        dcb.StopBits = ONESTOPBIT;
        dcb
    }

    #[test]
    fn windows_has_no_notice_for_any_flow_control() {
        for flow in [
            FlowControl::None,
            FlowControl::Rts,
            FlowControl::Cts,
            FlowControl::Dsr,
            FlowControl::Dtr,
            FlowControl::XonxoffIn,
            FlowControl::XonxoffOut,
        ] {
            assert_eq!(notice(&settings(Parity::None, flow)), None, "{flow:?}");
        }
    }

    #[test]
    fn a_driver_refusing_a_parameter_is_unsupported() {
        let error = set_failure(
            &settings(Parity::Mark, FlowControl::Dtr),
            &std::io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32),
        );

        assert!(
            matches!(&error, ApplyError::Unsupported(reason) if reason.starts_with("The port's driver refused MARK parity with DTR flow control")),
            "{error:?}"
        );
    }

    #[test]
    fn any_other_set_comm_state_failure_can_be_retried() {
        let error = set_failure(
            &settings(Parity::None, FlowControl::None),
            &std::io::Error::from_raw_os_error(ERROR_GEN_FAILURE as i32),
        );

        assert!(matches!(error, ApplyError::Failed(_)), "{error:?}");
    }

    #[test]
    fn settings_that_held_verify_without_a_warning() {
        for flow in [
            FlowControl::None,
            FlowControl::Rts,
            FlowControl::Dsr,
            FlowControl::Dtr,
            FlowControl::XonxoffOut,
        ] {
            let wanted = settings(Parity::Space, flow);
            assert_eq!(
                verify(&applied(&wanted), &wanted).unwrap(),
                None,
                "{flow:?}"
            );
        }
    }

    #[test]
    fn a_driver_that_normalises_a_line_no_handshake_uses_still_opens() {
        let wanted = settings(Parity::None, FlowControl::None);
        let mut dcb = applied(&wanted);
        let mut held = DcbPlan::read_from(&dcb);
        held.rts_control = 0;
        held.dtr_control = 0;
        held.write_into(&mut dcb);

        assert_eq!(verify(&dcb, &wanted).unwrap(), None);
    }

    #[test]
    fn a_dropped_handshake_is_a_warning_and_the_port_still_opens() {
        let wanted = settings(Parity::None, FlowControl::Rts);
        let mut dcb = applied(&wanted);
        let mut held = DcbPlan::read_from(&dcb);
        held.rts_control = RTS_CONTROL_ENABLE;
        held.write_into(&mut dcb);

        assert_eq!(
            verify(&dcb, &wanted).unwrap().as_deref(),
            Some(
                "RTS flow control is not supported by this port's driver, so this printer may run without flow control"
            )
        );
    }

    #[test]
    fn changed_parity_data_bits_or_stop_bits_are_refused() {
        let wanted = settings(Parity::Mark, FlowControl::None);

        let mut parity = applied(&wanted);
        parity.Parity = NOPARITY;
        assert_eq!(
            verify(&parity, &wanted).unwrap_err(),
            "MARK parity is not supported by this port's driver"
        );

        let mut bits = applied(&wanted);
        bits.ByteSize = 7;
        assert_eq!(
            verify(&bits, &wanted).unwrap_err(),
            "8 data bits are not supported by this port's driver"
        );

        let mut stop = applied(&wanted);
        stop.StopBits = TWOSTOPBITS;
        assert_eq!(
            verify(&stop, &wanted).unwrap_err(),
            "1 stop bits are not supported by this port's driver"
        );
    }
}
