//! Parity and flow control on Windows, set in the port's DCB after it opens.
//!
//! The crate offers only none, odd and even parity and one hardware and one software flow mode,
//! and it leaves DTR and RTS low when they are not handshaking. The panel offers MARK and SPACE
//! parity and each handshake line on its own, and printers are used to seeing DTR and RTS raised,
//! so the DCB fields those settings decide are all written here.

use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Devices::Communication::{
    DCB, EVENPARITY, GetCommState, MARKPARITY, NOPARITY, ODDPARITY, ONESTOPBIT, SPACEPARITY,
    SetCommState, TWOSTOPBITS,
};
use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, HANDLE};

use crate::device::settings::SerialSettings;
use crate::enums::{FlowControl, Parity};
use crate::serial::system::ApplyError;

pub const DTR_CONTROL_DISABLE: u32 = 0;
pub const DTR_CONTROL_ENABLE: u32 = 1;
pub const DTR_CONTROL_HANDSHAKE: u32 = 2;
pub const RTS_CONTROL_DISABLE: u32 = 0;
pub const RTS_CONTROL_ENABLE: u32 = 1;
pub const RTS_CONTROL_HANDSHAKE: u32 = 2;

const XON: i8 = 17;
const XOFF: i8 = 19;
const XON_LIMIT: u16 = 2048;
const XOFF_LIMIT: u16 = 512;

// Bit positions of the DCB flag fields, in the order the C struct declares them.
const F_BINARY: u32 = 0;
const F_PARITY: u32 = 1;
const F_OUTX_CTS_FLOW: u32 = 2;
const F_OUTX_DSR_FLOW: u32 = 3;
const F_DTR_CONTROL: u32 = 4;
const F_DSR_SENSITIVITY: u32 = 6;
const F_TX_CONTINUE_ON_XOFF: u32 = 7;
const F_OUT_X: u32 = 8;
const F_IN_X: u32 = 9;
const F_ERROR_CHAR: u32 = 10;
const F_NULL: u32 = 11;
const F_RTS_CONTROL: u32 = 12;
const F_ABORT_ON_ERROR: u32 = 14;

/// The DCB fields one set of panel settings decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DcbPlan {
    /// The `Parity` byte: one of `NOPARITY`, `ODDPARITY`, `EVENPARITY`, `MARKPARITY`,
    /// `SPACEPARITY`.
    pub parity: u8,
    /// `fParity`.
    pub check_parity: bool,
    /// `fRtsControl`.
    pub rts_control: u32,
    /// `fDtrControl`.
    pub dtr_control: u32,
    /// `fOutxCtsFlow`: output waits while CTS is low.
    pub out_cts_flow: bool,
    /// `fOutxDsrFlow`: output waits while DSR is low.
    pub out_dsr_flow: bool,
    /// `fDsrSensitivity`.
    pub dsr_sensitivity: bool,
    /// `fOutX`: output pauses on XOFF from the printer.
    pub out_x: bool,
    /// `fInX`: XOFF is sent when the input buffer fills.
    pub in_x: bool,
}

/// Works out the DCB fields for `parity` and `flow`.
///
/// RTS handshaking also watches CTS, and DTR handshaking also watches DSR, because a handshake
/// line is only useful with its partner. A line that is not handshaking is held high, which is
/// what a printer waiting for its host to be ready looks for.
pub fn dcb_plan(parity: Parity, flow: FlowControl) -> DcbPlan {
    let parity_byte = match parity {
        Parity::None => NOPARITY,
        Parity::Odd => ODDPARITY,
        Parity::Even => EVENPARITY,
        Parity::Mark => MARKPARITY,
        Parity::Space => SPACEPARITY,
    };
    let rts_handshake = flow == FlowControl::Rts;
    let dtr_handshake = flow == FlowControl::Dtr;
    let watch_dsr = flow == FlowControl::Dsr || dtr_handshake;
    DcbPlan {
        parity: parity_byte,
        check_parity: parity != Parity::None,
        rts_control: if rts_handshake {
            RTS_CONTROL_HANDSHAKE
        } else {
            RTS_CONTROL_ENABLE
        },
        dtr_control: if dtr_handshake {
            DTR_CONTROL_HANDSHAKE
        } else {
            DTR_CONTROL_ENABLE
        },
        out_cts_flow: flow == FlowControl::Cts || rts_handshake,
        out_dsr_flow: watch_dsr,
        dsr_sensitivity: watch_dsr,
        out_x: flow == FlowControl::XonxoffOut,
        in_x: flow == FlowControl::XonxoffIn,
    }
}

fn set_bit(field: &mut u32, bit: u32, on: bool) {
    if on {
        *field |= 1 << bit;
    } else {
        *field &= !(1 << bit);
    }
}

fn set_two_bits(field: &mut u32, at: u32, value: u32) {
    *field = (*field & !(0b11 << at)) | ((value & 0b11) << at);
}

fn bit(field: u32, bit: u32) -> bool {
    field & (1 << bit) != 0
}

impl DcbPlan {
    /// Writes the plan into `dcb`, leaving baud rate, byte size and stop bits as the crate set
    /// them.
    pub fn write_into(&self, dcb: &mut DCB) {
        let flags = &mut dcb._bitfield;
        set_bit(flags, F_BINARY, true);
        set_bit(flags, F_PARITY, self.check_parity);
        set_bit(flags, F_OUTX_CTS_FLOW, self.out_cts_flow);
        set_bit(flags, F_OUTX_DSR_FLOW, self.out_dsr_flow);
        set_two_bits(flags, F_DTR_CONTROL, self.dtr_control);
        set_bit(flags, F_DSR_SENSITIVITY, self.dsr_sensitivity);
        set_bit(flags, F_TX_CONTINUE_ON_XOFF, true);
        set_bit(flags, F_OUT_X, self.out_x);
        set_bit(flags, F_IN_X, self.in_x);
        set_bit(flags, F_ERROR_CHAR, false);
        set_bit(flags, F_NULL, false);
        set_two_bits(flags, F_RTS_CONTROL, self.rts_control);
        set_bit(flags, F_ABORT_ON_ERROR, false);
        dcb.Parity = self.parity;
        dcb.XonChar = XON;
        dcb.XoffChar = XOFF;
        dcb.XonLim = XON_LIMIT;
        dcb.XoffLim = XOFF_LIMIT;
    }

    /// The plan fields as `dcb` holds them.
    pub fn read_from(dcb: &DCB) -> DcbPlan {
        let flags = dcb._bitfield;
        DcbPlan {
            parity: dcb.Parity,
            check_parity: bit(flags, F_PARITY),
            rts_control: (flags >> F_RTS_CONTROL) & 0b11,
            dtr_control: (flags >> F_DTR_CONTROL) & 0b11,
            out_cts_flow: bit(flags, F_OUTX_CTS_FLOW),
            out_dsr_flow: bit(flags, F_OUTX_DSR_FLOW),
            dsr_sensitivity: bit(flags, F_DSR_SENSITIVITY),
            out_x: bit(flags, F_OUT_X),
            in_x: bit(flags, F_IN_X),
        }
    }
}

/// Windows can apply every panel setting, so nothing is refused before opening.
pub fn check(_settings: &SerialSettings) -> Result<(), String> {
    Ok(())
}

/// Windows can carry every panel setting, so there is nothing to tell the operator.
pub fn notice(_settings: &SerialSettings) -> Option<&'static str> {
    None
}

fn read_dcb(handle: HANDLE) -> Option<DCB> {
    // SAFETY: DCB is a plain C struct for which all zero bytes is a valid value.
    let mut dcb: DCB = unsafe { std::mem::zeroed() };
    dcb.DCBlength = size_of::<DCB>() as u32;
    // SAFETY: `handle` is an open comm handle and `dcb` is a valid, writable DCB.
    if unsafe { GetCommState(handle, &mut dcb) } == 0 {
        return None;
    }
    Some(dcb)
}

/// Writes the plan for `settings` into the open port's DCB, then reads it back to make sure the
/// driver kept it. Returns a warning for a flow-control setting the driver did not keep.
///
/// A failed system call is [`ApplyError::Failed`], because it says nothing about whether the port
/// can carry the settings and the next attempt may well succeed.
pub fn apply(
    port: &impl AsRawHandle,
    settings: &SerialSettings,
) -> Result<Option<String>, ApplyError> {
    let plan = dcb_plan(settings.parity, settings.flow_control);
    let handle: HANDLE = port.as_raw_handle();
    let mut dcb = read_dcb(handle).ok_or_else(|| {
        ApplyError::Failed(format!(
            "Could not read the port settings: {}",
            std::io::Error::last_os_error()
        ))
    })?;
    plan.write_into(&mut dcb);
    // SAFETY: `handle` is an open comm handle and `dcb` is a valid DCB.
    if unsafe { SetCommState(handle, &dcb) } == 0 {
        return Err(set_failure(settings, &std::io::Error::last_os_error()));
    }
    let applied = read_dcb(handle).ok_or_else(|| {
        ApplyError::Failed(format!(
            "Could not read the port settings back: {}",
            std::io::Error::last_os_error()
        ))
    })?;
    verify(&applied, settings).map_err(ApplyError::Unsupported)
}

/// What a refused `SetCommState` means.
///
/// A driver that cannot do a setting refuses the whole DCB with `ERROR_INVALID_PARAMETER`, so that
/// one names what was unusual and is not retried. Any other error is the device or the system
/// failing, which a later attempt may get past.
pub fn set_failure(settings: &SerialSettings, error: &std::io::Error) -> ApplyError {
    if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
        ApplyError::Unsupported(format!(
            "The port's driver refused {} parity with {} flow control: {error}",
            settings.parity.wire(),
            settings.flow_control.wire()
        ))
    } else {
        ApplyError::Failed(format!("Could not apply the port settings: {error}"))
    }
}

/// Checks the DCB read back from the port against `settings`.
///
/// Bytes framed differently from what the printer expects come out as garbage, so changed parity,
/// data bits or stop bits are an error naming the setting. A printer still works without flow
/// control, so a flow-control field the driver did not keep only returns a warning to pass on.
/// Only the fields the chosen mode relies on are compared: a driver that normalises a line no
/// handshake uses has changed nothing that matters.
pub fn verify(applied: &DCB, settings: &SerialSettings) -> Result<Option<String>, String> {
    let plan = dcb_plan(settings.parity, settings.flow_control);
    let held = DcbPlan::read_from(applied);
    if held.parity != plan.parity || held.check_parity != plan.check_parity {
        return Err(format!(
            "{} parity is not supported by this port's driver",
            settings.parity.wire()
        ));
    }
    if applied.ByteSize != settings.data_bits {
        return Err(format!(
            "{} data bits are not supported by this port's driver",
            settings.data_bits
        ));
    }
    let stop_bits = if settings.stop_bits == 2 {
        TWOSTOPBITS
    } else {
        ONESTOPBIT
    };
    if applied.StopBits != stop_bits {
        return Err(format!(
            "{} stop bits are not supported by this port's driver",
            settings.stop_bits
        ));
    }
    if !flow_held(&plan, &held, settings.flow_control) {
        return Ok(Some(format!(
            "{} flow control is not supported by this port's driver, so this printer may run without flow control",
            settings.flow_control.wire()
        )));
    }
    Ok(None)
}

/// Whether the fields `flow` relies on hold what the plan set.
///
/// Whether output waits, on a line or on XOFF, matters for every mode, including none. The
/// handshake setting of RTS or DTR matters only to the mode that drives that line.
fn flow_held(plan: &DcbPlan, held: &DcbPlan, flow: FlowControl) -> bool {
    let waits_held = held.out_cts_flow == plan.out_cts_flow
        && held.out_dsr_flow == plan.out_dsr_flow
        && held.out_x == plan.out_x
        && held.in_x == plan.in_x;
    let lines_held = match flow {
        FlowControl::Rts => held.rts_control == plan.rts_control,
        FlowControl::Dtr => {
            held.dtr_control == plan.dtr_control && held.dsr_sensitivity == plan.dsr_sensitivity
        }
        FlowControl::Dsr => held.dsr_sensitivity == plan.dsr_sensitivity,
        FlowControl::None | FlowControl::Cts | FlowControl::XonxoffIn | FlowControl::XonxoffOut => {
            true
        }
    };
    waits_held && lines_held
}
