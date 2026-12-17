//! How each panel parity and flow-control setting maps onto the platform's port settings.
//!
//! The plans are pure, so every mapping is checked here. Only a real adapter can show that a
//! driver honors them.

#[cfg(target_os = "linux")]
mod linux {
    use fenpos_agent::device::settings::SerialSettings;
    use fenpos_agent::enums::{FlowControl, Parity};
    use fenpos_agent::serial::platform_linux::{TermiosPlan, apply, termios_plan};
    use nix::sys::termios::{ControlFlags, InputFlags};

    const DSR_DTR: &str = "DSR/DTR flow control is only available on Windows";

    fn plan(parity: Parity, flow: FlowControl) -> TermiosPlan {
        termios_plan(parity, flow).unwrap()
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
    fn dsr_flow_control_is_refused_on_linux() {
        assert_eq!(
            termios_plan(Parity::None, FlowControl::Dsr).unwrap_err(),
            DSR_DTR
        );
    }

    #[test]
    fn dtr_flow_control_is_refused_on_linux() {
        assert_eq!(
            termios_plan(Parity::Mark, FlowControl::Dtr).unwrap_err(),
            DSR_DTR
        );
    }

    #[test]
    fn a_dropped_cmspar_is_reported_by_setting_name() {
        use fenpos_agent::serial::platform_linux::verify;
        let plan = plan(Parity::Mark, FlowControl::None);
        let applied = ControlFlags::PARENB | ControlFlags::PARODD;

        let error = verify(
            &plan,
            applied,
            InputFlags::empty(),
            Parity::Mark,
            FlowControl::None,
        )
        .unwrap_err();

        assert_eq!(error, "MARK parity is not supported by this port's driver");
    }

    #[test]
    fn a_dropped_crtscts_is_reported_by_setting_name() {
        use fenpos_agent::serial::platform_linux::verify;
        let plan = plan(Parity::None, FlowControl::Rts);

        let error = verify(
            &plan,
            ControlFlags::empty(),
            InputFlags::empty(),
            Parity::None,
            FlowControl::Rts,
        )
        .unwrap_err();

        assert_eq!(
            error,
            "RTS flow control is not supported by this port's driver"
        );
    }

    /// A pseudo terminal stands in for a driver: the kernel's pty driver keeps flow-control flags
    /// but always clears PARENB, so it shows both paths of the read-back check on a real kernel.
    fn pty_settings(parity: Parity, flow: FlowControl) -> SerialSettings {
        SerialSettings {
            port: "pty".to_string(),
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
            apply(&pty.slave, &pty_settings(Parity::None, flow)).unwrap();
            let held = nix::sys::termios::tcgetattr(&pty.slave).unwrap();
            let plan = termios_plan(Parity::None, flow).unwrap();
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
                format!("{name} parity is not supported by this port's driver")
            );
        }
    }

    #[test]
    fn apply_refuses_dsr_and_dtr_without_touching_the_port() {
        let pty = pty();
        let before = nix::sys::termios::tcgetattr(&pty.slave).unwrap();
        for flow in [FlowControl::Dsr, FlowControl::Dtr] {
            assert_eq!(
                apply(&pty.slave, &pty_settings(Parity::None, flow)).unwrap_err(),
                DSR_DTR
            );
        }
        let after = nix::sys::termios::tcgetattr(&pty.slave).unwrap();
        assert_eq!(before.control_flags, after.control_flags);
        assert_eq!(before.input_flags, after.input_flags);
    }

    #[test]
    fn settings_that_stuck_verify() {
        use fenpos_agent::serial::platform_linux::verify;
        let plan = plan(Parity::Space, FlowControl::XonxoffOut);

        verify(
            &plan,
            ControlFlags::PARENB | ControlFlags::CMSPAR | ControlFlags::CS8,
            InputFlags::IXON,
            Parity::Space,
            FlowControl::XonxoffOut,
        )
        .unwrap();
    }
}

#[cfg(windows)]
mod windows {
    use fenpos_agent::enums::{FlowControl, Parity};
    use fenpos_agent::serial::platform_windows::{
        DTR_CONTROL_ENABLE, DTR_CONTROL_HANDSHAKE, DcbPlan, RTS_CONTROL_ENABLE,
        RTS_CONTROL_HANDSHAKE, dcb_plan,
    };
    use windows_sys::Win32::Devices::Communication::{
        DCB, EVENPARITY, MARKPARITY, NOPARITY, ODDPARITY, SPACEPARITY,
    };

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
}
