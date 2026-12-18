//! The operating system's printer ports: listing the serial ports and USB printers, and opening
//! one. A serial port is opened with every setting applied, a USB printer has no such settings.
//!
//! The handler and the connection manager reach ports only through [`PortProvider`], so their
//! behavior can be tested against a scripted provider with no hardware attached.

use std::fmt;
use std::io;

use crate::device::settings::SerialSettings;
use crate::enums::{Connection, Parity};
use crate::serial::chunked::CHUNK_BYTES;

/// One serial port or USB printer as the system reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// The short name: `ttyUSB0` on Linux (never `/dev/ttyUSB0`), `COM3` on Windows. A USB
    /// printer is `usb/lp0` on Linux and `USB-0416-5011-<serial>` on Windows. Device configs hold
    /// this form because the panel's port picker is filled from a scan.
    pub name: String,
    pub description: String,
    /// USB vendor id, 0 for a port that is not USB.
    pub vendor_id: i32,
    /// USB product id, 0 for a port that is not USB.
    pub product_id: i32,
    pub serial_number: Option<String>,
    /// How the port is attached.
    pub connection: Connection,
}

/// An open port, reduced to what printing needs.
pub trait RawPort {
    /// Writes some of `buf`, returning how much was accepted.
    ///
    /// A write that hits the port's timeout either returns a short count or fails with
    /// [`io::ErrorKind::TimedOut`]. Any other error means the device is gone.
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>;

    /// A setting the driver did not keep but printing can do without, such as a flow-control
    /// mode. Returned once, by the first call after opening, so it is reported once per open.
    fn take_warning(&mut self) -> Option<String> {
        None
    }

    /// The most bytes to hand to [RawPort::write] at once. A port whose timeout bounds one
    /// write as a whole sizes this so a healthy write finishes inside it.
    fn chunk_bytes(&self) -> usize {
        CHUNK_BYTES
    }
}

/// Why the platform could not finish setting up a port that opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    /// The port cannot carry a configured setting. The text names it and is shown to the
    /// operator. Retrying cannot help.
    Unsupported(String),
    /// A call to the system failed, which says nothing about the settings. Retrying may help.
    Failed(String),
}

impl From<ApplyError> for OpenError {
    fn from(error: ApplyError) -> OpenError {
        match error {
            ApplyError::Unsupported(reason) => OpenError::Unsupported(reason),
            ApplyError::Failed(reason) => OpenError::Failed(reason),
        }
    }
}

/// What the operator should know about running `settings` on this platform, said once each time
/// a device's port is set up. `None` when there is nothing to say.
pub fn notice(settings: &SerialSettings) -> Option<&'static str> {
    // A USB printer has no serial settings for a platform to run differently.
    if settings.connection == Connection::UsbPrinter {
        return None;
    }
    platform::notice(settings)
}

/// Why a listed port could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The port disappeared between listing and opening.
    NotFound,
    /// The port exists but could not be opened, usually because another process holds it. The
    /// text is the system's reason, for diagnosis.
    Busy(String),
    /// The port opened but a system call while setting it up failed, so it was closed again. The
    /// text is the reason and is shown to the operator. Retrying may help.
    Failed(String),
    /// The port opened but cannot carry a configured setting, so it was closed again. The text
    /// names the setting and is shown to the operator. Retrying cannot help.
    Unsupported(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::NotFound => f.write_str("the port no longer exists"),
            OpenError::Busy(reason)
            | OpenError::Failed(reason)
            | OpenError::Unsupported(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for OpenError {}

/// Lists and opens serial ports and USB printers.
pub trait PortProvider: Send + Sync {
    /// Every serial port and USB printer the system reports right now.
    fn list(&self) -> Vec<PortInfo>;

    /// Opens the listed `port`. A serial port gets every setting in `settings` applied. A USB
    /// printer takes none of them except the write timeout.
    ///
    /// `port` is always an entry from [`PortProvider::list`], never built from a configured
    /// string, so a config cannot steer the open at an arbitrary path. Its
    /// [`connection`](PortInfo::connection) decides how it is opened.
    fn open(
        &self,
        port: &PortInfo,
        settings: &SerialSettings,
    ) -> Result<Box<dyn RawPort + Send>, OpenError>;

    /// Whether the listed `port` is still attached. Cheap and never a full scan, because the idle
    /// check asks it for every connected port every few seconds.
    fn present(&self, port: &PortInfo) -> bool;
}

/// Whether a configured port names the listed port `listed`.
///
/// Configs hold the short name, as a scan reports it. The full `/dev/<name>` form names the same
/// device node, so it is accepted too. That does not widen the check: the port must still be in
/// the list, and the listed name is what gets opened. Names compare case for case, exactly as the
/// system reports them. udev alias paths such as `/dev/thermal-kitchen` are not matched.
pub fn port_matches(configured: &str, listed: &str) -> bool {
    if listed.is_empty() {
        return false;
    }
    configured == listed || configured.strip_prefix("/dev/") == Some(listed)
}

/// The real serial ports and USB printers of this machine.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemPorts;

impl SystemPorts {
    pub fn new() -> SystemPorts {
        SystemPorts
    }
}

impl PortProvider for SystemPorts {
    fn list(&self) -> Vec<PortInfo> {
        list_system_ports()
    }

    fn present(&self, port: &PortInfo) -> bool {
        port_present(port)
    }

    fn open(
        &self,
        info: &PortInfo,
        settings: &SerialSettings,
    ) -> Result<Box<dyn RawPort + Send>, OpenError> {
        if info.connection == Connection::UsbPrinter {
            return open_usb_printer(info, settings);
        }
        let name = info.name.as_str();
        let data_bits = match settings.data_bits {
            5 => serialport::DataBits::Five,
            6 => serialport::DataBits::Six,
            7 => serialport::DataBits::Seven,
            8 => serialport::DataBits::Eight,
            other => {
                return Err(OpenError::Unsupported(format!(
                    "{other} data bits are not supported"
                )));
            }
        };
        let stop_bits = match settings.stop_bits {
            1 => serialport::StopBits::One,
            2 => serialport::StopBits::Two,
            other => {
                return Err(OpenError::Unsupported(format!(
                    "{other} stop bits are not supported"
                )));
            }
        };
        // The crate cannot express MARK, SPACE or most flow-control modes, so it opens with the
        // nearest plain settings and the platform module then sets parity and flow control in
        // full. Settings the platform refuses outright are checked first, so a port that can
        // never carry them is not even opened.
        let parity = match settings.parity {
            Parity::Odd => serialport::Parity::Odd,
            Parity::Even => serialport::Parity::Even,
            Parity::None | Parity::Mark | Parity::Space => serialport::Parity::None,
        };
        platform::check(settings).map_err(OpenError::Unsupported)?;

        let port = serialport::new(os_path(name), settings.baud_rate)
            .data_bits(data_bits)
            .stop_bits(stop_bits)
            .parity(parity)
            .flow_control(serialport::FlowControl::None)
            .timeout(settings.write_timeout())
            // Printers wired for DSR/DTR wait for DTR before they accept data, so it is raised
            // whenever it is not being used for handshaking.
            .dtr_on_open(true)
            .open_native()
            .map_err(open_error)?;

        // Dropping the port on failure closes it again.
        let warning = platform::apply(&port, settings).map_err(OpenError::from)?;
        native_port(port, settings, warning)
    }
}

#[cfg(target_os = "linux")]
fn port_present(port: &PortInfo) -> bool {
    use std::path::Path;

    super::sysfs::node_present(
        Path::new("/sys"),
        Path::new("/dev"),
        &port.name,
        port.connection,
    )
}

#[cfg(windows)]
fn port_present(port: &PortInfo) -> bool {
    match port.connection {
        Connection::Serial => super::usb_windows::com_port_present(&port.name),
        Connection::UsbPrinter => super::usb_windows::usb_printer_present(&port.name),
    }
}

/// Platforms the agent does not ship for have no cheap check, so a port is assumed to stay.
#[cfg(not(any(target_os = "linux", windows)))]
fn port_present(_port: &PortInfo) -> bool {
    true
}

/// A USB printer ignores every serial setting except the write timeout.
#[cfg(target_os = "linux")]
fn open_usb_printer(
    info: &PortInfo,
    settings: &SerialSettings,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    super::usb_linux::open_lp(
        std::path::Path::new(&os_path(&info.name)),
        settings.write_timeout(),
    )
}

/// The interface path is looked up from the listing by the listed name, so only a printer the
/// system reports can be opened.
#[cfg(windows)]
fn open_usb_printer(
    info: &PortInfo,
    settings: &SerialSettings,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    super::usb_windows::open_usb_printer(&info.name, settings.write_timeout())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn open_usb_printer(
    _info: &PortInfo,
    _settings: &SerialSettings,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    Err(OpenError::Unsupported(
        "USB printers are not supported on this platform".to_string(),
    ))
}

/// On Linux every chunk is written through a nonblocking descriptor and drained out of the
/// kernel's output queue, so a write counts only once its bytes have left the port. The write
/// timeout bounds how long the port may go without progress, not the whole chunk, so a slow
/// link still finishes.
#[cfg(target_os = "linux")]
fn native_port(
    port: serialport::TTYPort,
    settings: &SerialSettings,
    warning: Option<String>,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    use std::os::fd::{AsRawFd, BorrowedFd};

    // SAFETY: the descriptor belongs to `port`, which is alive for this whole call.
    let fd = unsafe { BorrowedFd::borrow_raw(port.as_raw_fd()) };
    platform::set_nonblocking(fd)
        .map_err(|e| OpenError::Failed(format!("Could not make the port nonblocking: {e}")))?;
    Ok(Box::new(DrainedPort {
        port,
        timeout: settings.write_timeout(),
        warning,
    }))
}

#[cfg(target_os = "linux")]
struct DrainedPort {
    port: serialport::TTYPort,
    timeout: std::time::Duration,
    warning: Option<String>,
}

#[cfg(target_os = "linux")]
impl RawPort for DrainedPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use std::os::fd::{AsRawFd, BorrowedFd};

        // SAFETY: the descriptor belongs to `self.port`, which outlives this call.
        let fd = unsafe { BorrowedFd::borrow_raw(self.port.as_raw_fd()) };
        super::bounded::write_within(&mut platform::FdQueue::new(fd), buf, self.timeout)
    }

    fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }
}

/// On Windows the write timeout is the port's own and bounds each chunk as a whole: a write that
/// runs out of time returns the count that went out, and the driver sends nothing more of it.
/// Nothing is flushed afterwards, so a write returns as soon as the driver has taken the bytes.
/// The chunk is sized from the port's speed so that a healthy chunk fits inside that timeout.
#[cfg(not(target_os = "linux"))]
fn native_port<P: io::Write + Send + 'static>(
    port: P,
    settings: &SerialSettings,
    warning: Option<String>,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    Ok(Box::new(NativePort {
        port,
        warning,
        chunk: super::chunked::chunk_bytes_for(settings),
    }))
}

#[cfg(not(target_os = "linux"))]
struct NativePort<P> {
    port: P,
    warning: Option<String>,
    chunk: usize,
}

#[cfg(not(target_os = "linux"))]
impl<P: io::Write> RawPort for NativePort<P> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.port.write(buf)
    }

    fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    fn chunk_bytes(&self) -> usize {
        self.chunk
    }
}

fn open_error(error: serialport::Error) -> OpenError {
    match error.kind() {
        serialport::ErrorKind::Io(io::ErrorKind::NotFound) => OpenError::NotFound,
        _ => OpenError::Busy(error.to_string()),
    }
}

#[cfg(target_os = "linux")]
fn os_path(name: &str) -> String {
    format!("/dev/{name}")
}

#[cfg(not(target_os = "linux"))]
fn os_path(name: &str) -> String {
    name.to_string()
}

/// The last path component, which is the name a scan reports on Linux.
fn short_name(port_name: &str) -> &str {
    port_name.rsplit('/').next().unwrap_or(port_name)
}

fn clamp_id(id: u16) -> i32 {
    i32::from(id)
}

/// Identity the crate itself found for a port, used when sysfs has none.
fn crate_identity(info: &serialport::SerialPortInfo) -> (String, i32, i32, Option<String>) {
    match &info.port_type {
        serialport::SerialPortType::UsbPort(usb) => (
            usb.product
                .clone()
                .or_else(|| usb.manufacturer.clone())
                .unwrap_or_default(),
            clamp_id(usb.vid),
            clamp_id(usb.pid),
            usb.serial_number
                .clone()
                .filter(|serial| !serial.trim().is_empty()),
        ),
        _ => (String::new(), 0, 0, None),
    }
}

#[cfg(target_os = "linux")]
fn list_system_ports() -> Vec<PortInfo> {
    use std::path::Path;

    // Without udev the crate scans /sys/class/tty and panics when that directory is missing, as
    // it is in some sandboxes. A missing directory means there are no serial ports to report,
    // though USB printers are found by a different route and are still listed.
    let mut listed = if Path::new("/sys/class/tty").is_dir() {
        list_serial_ports()
    } else {
        Vec::new()
    };
    for name in super::sysfs::usb_printers(Path::new("/sys"), Path::new("/dev")) {
        let short = name.strip_prefix("usb/").unwrap_or(&name);
        let identity = super::sysfs::usb_identity_in(Path::new("/sys"), "usbmisc", short);
        listed.push(match identity {
            Some(usb) => PortInfo {
                name,
                description: usb.description,
                vendor_id: clamp_id(usb.vendor_id),
                product_id: clamp_id(usb.product_id),
                serial_number: usb.serial,
                connection: Connection::UsbPrinter,
            },
            None => PortInfo {
                name,
                description: String::new(),
                vendor_id: 0,
                product_id: 0,
                serial_number: None,
                connection: Connection::UsbPrinter,
            },
        });
    }
    listed
}

#[cfg(target_os = "linux")]
fn list_serial_ports() -> Vec<PortInfo> {
    use std::path::Path;

    let sys = Path::new("/sys");
    let ports = serialport::available_ports().unwrap_or_default();
    let mut listed: Vec<PortInfo> = ports
        .iter()
        // A UART the kernel registered with no hardware behind it opens but never carries data.
        .filter(|info| !super::sysfs::is_phantom_uart(sys, short_name(&info.port_name)))
        .map(|info| {
            let name = short_name(&info.port_name).to_string();
            match super::sysfs::usb_identity(Path::new("/sys"), &name) {
                Some(usb) => PortInfo {
                    name,
                    description: usb.description,
                    vendor_id: clamp_id(usb.vendor_id),
                    product_id: clamp_id(usb.product_id),
                    serial_number: usb.serial,
                    connection: Connection::Serial,
                },
                None => {
                    let (description, vendor_id, product_id, serial_number) = crate_identity(info);
                    PortInfo {
                        name,
                        description,
                        vendor_id,
                        product_id,
                        serial_number,
                        connection: Connection::Serial,
                    }
                }
            }
        })
        .collect();
    // The crate recognises only some buses. On kernels before 6.5 the onboard UARTs (ttyS*,
    // ttyAMA*, ttymxc*) sit on the platform bus, which it skips, so every other tty a driver has
    // claimed is added here as a port that is not USB.
    for name in super::sysfs::bound_ttys(sys, Path::new("/dev")) {
        if !listed.iter().any(|port| port.name == name) {
            listed.push(bound_port(sys, name));
        }
    }
    listed
}

/// A tty the sysfs pass found. The crate did not list it, so its USB identity comes from sysfs
/// when it has one, and an onboard UART has none.
#[cfg(target_os = "linux")]
pub fn bound_port(sys_root: &std::path::Path, name: String) -> PortInfo {
    match super::sysfs::usb_identity(sys_root, &name) {
        Some(usb) => PortInfo {
            name,
            description: usb.description,
            vendor_id: clamp_id(usb.vendor_id),
            product_id: clamp_id(usb.product_id),
            serial_number: usb.serial,
            connection: Connection::Serial,
        },
        None => PortInfo {
            name,
            description: String::new(),
            vendor_id: 0,
            product_id: 0,
            serial_number: None,
            connection: Connection::Serial,
        },
    }
}

#[cfg(not(target_os = "linux"))]
fn list_system_ports() -> Vec<PortInfo> {
    let ports = serialport::available_ports().unwrap_or_default();
    let serial = ports.iter().map(|info| {
        let (description, vendor_id, product_id, serial_number) = crate_identity(info);
        PortInfo {
            name: short_name(&info.port_name).to_string(),
            description,
            vendor_id,
            product_id,
            serial_number,
            connection: Connection::Serial,
        }
    });
    #[cfg(windows)]
    {
        serial
            .chain(super::usb_windows::list_usb_printers())
            .collect()
    }
    #[cfg(not(windows))]
    {
        serial.collect()
    }
}

#[cfg(target_os = "linux")]
use super::platform_linux as platform;

#[cfg(windows)]
use super::platform_windows as platform;

/// Platforms the agent does not ship for can carry only what the crate sets itself.
#[cfg(not(any(target_os = "linux", windows)))]
mod platform {
    use super::ApplyError;
    use crate::device::settings::SerialSettings;
    use crate::enums::{FlowControl, Parity};
    use crate::serial::chunked::CHUNK_BYTES;

    pub fn check(settings: &SerialSettings) -> Result<(), String> {
        if matches!(settings.parity, Parity::Mark | Parity::Space)
            || settings.flow_control != FlowControl::None
        {
            return Err("These serial settings are not supported on this platform".to_string());
        }
        Ok(())
    }

    pub fn notice(_settings: &SerialSettings) -> Option<&'static str> {
        None
    }

    pub fn apply<P>(_port: &P, settings: &SerialSettings) -> Result<Option<String>, ApplyError> {
        check(settings).map_err(ApplyError::Unsupported)?;
        Ok(None)
    }
}
