//! USB printer-class devices on Windows, found through SetupAPI and written with overlapped I/O.
//!
//! The printer class driver exposes each device as a device interface. The interface path is what
//! `CreateFile` opens, and it carries the ids the port name is built from. The device is opened
//! for overlapped I/O so a printer that stops taking data is caught by the write deadline instead
//! of holding the writer forever.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SPDRP_DEVICEDESC, SPDRP_FRIENDLYNAME,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, SetupDiGetDeviceRegistryPropertyW,
};
use windows_sys::Win32::Foundation::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_OPERATION_ABORTED,
    ERROR_SUCCESS, GENERIC_WRITE, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegEnumValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows_sys::core::GUID;

use super::overlapped::{Finished, OverlappedWrite, write_with_deadline};
use super::system::{OpenError, PortInfo, RawPort};
use super::usb_name::{UsbInterface, entries_from_interfaces};

/// `GUID_DEVINTERFACE_USBPRINT`, the interface class of USB printer-class devices.
const USBPRINT: GUID = GUID::from_u128(0x28d78fad_5a12_11d1_ae5b_0000f803a8c2);

/// The size `SetupDiGetDeviceInterfaceDetailW` expects in `cbSize`. It is the size of the fixed
/// part of the structure as the C compiler lays it out, which is 8 on 64-bit targets and 6 on
/// 32-bit ones, not what the padded Rust struct measures on 32-bit.
const DETAIL_CB_SIZE: u32 = if cfg!(target_pointer_width = "64") {
    8
} else {
    6
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn decode(units: &[u16]) -> String {
    let end = units
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// A SetupAPI device information set, destroyed when dropped.
struct DeviceInfoSet(isize);

impl DeviceInfoSet {
    fn printers() -> Option<DeviceInfoSet> {
        // SAFETY: the class guid is a valid constant and the other pointers may be null for this
        // query. The returned handle is checked before use.
        let set = unsafe {
            SetupDiGetClassDevsW(
                &USBPRINT,
                null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        };
        (set as isize != INVALID_HANDLE_VALUE as isize).then_some(DeviceInfoSet(set as isize))
    }
}

impl Drop for DeviceInfoSet {
    fn drop(&mut self) {
        // SAFETY: the handle came from SetupDiGetClassDevsW and is destroyed exactly once.
        unsafe { SetupDiDestroyDeviceInfoList(self.0 as _) };
    }
}

/// The interface path of one enumerated interface, and the device node it belongs to.
fn interface_path(
    set: &DeviceInfoSet,
    data: &SP_DEVICE_INTERFACE_DATA,
) -> Option<(String, SP_DEVINFO_DATA)> {
    let mut required = 0u32;
    // SAFETY: a null detail buffer with size 0 asks only for the required size, which is written
    // to `required`. `data` is a valid interface entry of `set`.
    unsafe {
        SetupDiGetDeviceInterfaceDetailW(set.0 as _, data, null_mut(), 0, &mut required, null_mut())
    };
    let path_offset = std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    if (required as usize) <= path_offset {
        return None;
    }
    // Eight-byte units so the buffer is aligned for the detail structure.
    let mut buffer = vec![0u64; (required as usize).div_ceil(8)];
    let detail = buffer
        .as_mut_ptr()
        .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    // SAFETY: `buffer` is at least `required` bytes and aligned for the structure.
    unsafe { (*detail).cbSize = DETAIL_CB_SIZE };
    // SAFETY: SP_DEVINFO_DATA is a plain C struct for which all zero bytes is a valid value.
    let mut devinfo: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
    devinfo.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
    // SAFETY: `detail` points at `required` writable bytes with `cbSize` set, and `devinfo` is a
    // valid writable SP_DEVINFO_DATA with `cbSize` set.
    let filled = unsafe {
        SetupDiGetDeviceInterfaceDetailW(
            set.0 as _,
            data,
            detail,
            required,
            null_mut(),
            &mut devinfo,
        )
    };
    if filled == 0 {
        return None;
    }
    let units = (required as usize - path_offset) / 2;
    // SAFETY: the path starts `path_offset` bytes into the buffer and the call filled it, with
    // `units` UTF-16 units available before the end of the allocation. The offset is even, so the
    // pointer is aligned for u16.
    let path = unsafe {
        let start = buffer.as_ptr().cast::<u8>().add(path_offset).cast::<u16>();
        decode(std::slice::from_raw_parts(start, units))
    };
    Some((path, devinfo))
}

/// A string property of a device node, `None` when it has none.
fn device_property(
    set: &DeviceInfoSet,
    devinfo: &SP_DEVINFO_DATA,
    property: u32,
) -> Option<String> {
    let mut buffer = vec![0u16; 256];
    loop {
        let mut required = 0u32;
        // SAFETY: `buffer` is writable for the byte size passed, `devinfo` is a valid device node
        // of `set`, and the registry data type pointer may be null.
        let read = unsafe {
            SetupDiGetDeviceRegistryPropertyW(
                set.0 as _,
                devinfo,
                property,
                null_mut(),
                buffer.as_mut_ptr().cast::<u8>(),
                (buffer.len() * 2) as u32,
                &mut required,
            )
        };
        if read != 0 {
            let text = decode(&buffer);
            return (!text.trim().is_empty()).then(|| text.trim().to_string());
        }
        // SAFETY: reads the calling thread's last error code.
        let error = unsafe { GetLastError() };
        if error == ERROR_INSUFFICIENT_BUFFER && required as usize > buffer.len() * 2 {
            buffer.resize((required as usize).div_ceil(2), 0);
        } else {
            return None;
        }
    }
}

/// Every present printer interface. Descriptions cost a registry lookup each, so a caller that
/// needs only the paths leaves them out.
fn interfaces(with_descriptions: bool) -> Vec<UsbInterface> {
    let Some(set) = DeviceInfoSet::printers() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut index = 0;
    loop {
        // SAFETY: SP_DEVICE_INTERFACE_DATA is a plain C struct for which all zero bytes is valid.
        let mut data: SP_DEVICE_INTERFACE_DATA = unsafe { std::mem::zeroed() };
        data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        // SAFETY: `set` is a live information set and `data` is a writable structure with
        // `cbSize` set.
        let more =
            unsafe { SetupDiEnumDeviceInterfaces(set.0 as _, null(), &USBPRINT, index, &mut data) };
        if more == 0 {
            break;
        }
        index += 1;
        let Some((path, devinfo)) = interface_path(&set, &data) else {
            continue;
        };
        let description = if with_descriptions {
            device_property(&set, &devinfo, SPDRP_FRIENDLYNAME)
                .or_else(|| device_property(&set, &devinfo, SPDRP_DEVICEDESC))
                .unwrap_or_default()
        } else {
            String::new()
        };
        found.push(UsbInterface { path, description });
    }
    found
}

/// The USB printers attached right now.
pub fn list_usb_printers() -> Vec<PortInfo> {
    entries_from_interfaces(&interfaces(true))
        .into_iter()
        .map(|entry| entry.port)
        .collect()
}

/// Whether a printer named `name` is attached. Only interface paths are read, so this is cheap
/// enough to ask every few seconds.
pub fn usb_printer_present(name: &str) -> bool {
    entries_from_interfaces(&interfaces(false))
        .iter()
        .any(|entry| entry.port.name == name)
}

/// Opens the attached printer named `name`.
///
/// The interface path comes from a fresh listing, never from the caller, so only a device the
/// system reports can be opened. A printer that is no longer listed is
/// [`OpenError::NotFound`].
pub fn open_usb_printer(
    name: &str,
    timeout: Duration,
) -> Result<Box<dyn RawPort + Send>, OpenError> {
    let entries = entries_from_interfaces(&interfaces(false));
    let entry = entries
        .iter()
        .find(|entry| entry.port.name == name)
        .ok_or(OpenError::NotFound)?;
    open_overlapped(&entry.path, timeout).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => OpenError::NotFound,
        _ => OpenError::Busy(error.to_string()),
    })
}

/// Opens `path` for overlapped writing, shared with other readers and writers.
///
/// Public for the tests, which stand a file and a pipe in for a printer.
#[doc(hidden)]
pub fn open_overlapped(path: &str, timeout: Duration) -> io::Result<Box<dyn RawPort + Send>> {
    let wide_path = wide(path);
    // SAFETY: `wide_path` is a nul-terminated UTF-16 string that outlives the call. The security
    // attributes and template handle may be null.
    let raw = unsafe {
        CreateFileW(
            wide_path.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `raw` is a handle just returned by CreateFileW that nothing else owns.
    let file = unsafe { OwnedHandle::from_raw_handle(raw as RawHandle) };
    // SAFETY: a manual-reset, initially unsignalled event with no name and default security.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `event` is a handle just returned by CreateEventW that nothing else owns.
    let event = unsafe { OwnedHandle::from_raw_handle(event as RawHandle) };
    Ok(Box::new(OverlappedPort {
        file,
        event,
        timeout,
        position: 0,
    }))
}

struct OverlappedPort {
    file: OwnedHandle,
    event: OwnedHandle,
    timeout: Duration,
    /// Where the next write lands. A device or pipe ignores it, a file needs it so each write
    /// follows the last instead of starting at the beginning.
    position: u64,
}

impl RawPort for OverlappedPort {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut op = Pending {
            file: self.file.as_raw_handle() as HANDLE,
            event: self.event.as_raw_handle() as HANDLE,
            overlapped: Box::new(
                // SAFETY: OVERLAPPED is a plain C struct for which all zero bytes is a valid value.
                unsafe { std::mem::zeroed::<OVERLAPPED>() },
            ),
            data: Box::default(),
            position: self.position,
        };
        let written = write_with_deadline(&mut op, buf, self.timeout)?;
        self.position += written as u64;
        Ok(written)
    }
}

/// One overlapped write in flight. The data is copied into `data` and the `OVERLAPPED` is boxed,
/// so both stay put while the system holds them and can be leaked if the write is abandoned.
///
/// Only [`write_with_deadline`] drives a `Pending`. It never returns before the write has ended
/// unless it abandons it, so neither allocation is freed while the system may still use it.
struct Pending {
    file: HANDLE,
    event: HANDLE,
    overlapped: Box<OVERLAPPED>,
    data: Box<[u8]>,
    position: u64,
}

impl OverlappedWrite for Pending {
    fn start(&mut self, buf: &[u8]) -> io::Result<()> {
        self.overlapped.Anonymous.Anonymous.Offset = self.position as u32;
        self.overlapped.Anonymous.Anonymous.OffsetHigh = (self.position >> 32) as u32;
        self.overlapped.hEvent = self.event;
        let length = buf.len().min(u32::MAX as usize);
        self.data = buf[..length].into();
        // SAFETY: `event` is a live event handle.
        unsafe { ResetEvent(self.event) };
        // SAFETY: `file` is an open handle for overlapped I/O and `data` holds `length` readable
        // bytes. This relies on `Pending` being driven only through `write_with_deadline`, which
        // collects the write before it returns or abandons it, so `data` and the boxed OVERLAPPED
        // are neither freed nor moved while the system may still use them.
        let started = unsafe {
            WriteFile(
                self.file,
                self.data.as_ptr(),
                length as u32,
                null_mut(),
                &mut *self.overlapped,
            )
        };
        if started == 0 {
            // SAFETY: reads the calling thread's last error code.
            let error = unsafe { GetLastError() };
            if error != ERROR_IO_PENDING {
                return Err(io::Error::from_raw_os_error(error as i32));
            }
        }
        Ok(())
    }

    fn wait(&mut self, timeout: Duration) -> io::Result<bool> {
        let millis = timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        // SAFETY: `event` is a live event handle.
        match unsafe { WaitForSingleObject(self.event, millis) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn cancel(&mut self) {
        // SAFETY: `file` is an open handle and the OVERLAPPED is the one the write was started
        // with. A write that already ended makes this fail harmlessly.
        unsafe { CancelIoEx(self.file, &*self.overlapped) };
    }

    fn finish(&mut self, block: bool) -> io::Result<Finished> {
        let mut moved = 0u32;
        // SAFETY: `file` is an open handle, the OVERLAPPED is the one the write was started with,
        // and `moved` is writable.
        let ok = unsafe {
            GetOverlappedResult(self.file, &*self.overlapped, &mut moved, i32::from(block))
        };
        if ok != 0 {
            return Ok(Finished::Bytes(moved as usize));
        }
        // SAFETY: reads the calling thread's last error code.
        let error = unsafe { GetLastError() };
        if error == ERROR_OPERATION_ABORTED {
            return Ok(if moved > 0 {
                Finished::Bytes(moved as usize)
            } else {
                Finished::Aborted
            });
        }
        Err(io::Error::from_raw_os_error(error as i32))
    }

    fn abandon(&mut self) {
        // SAFETY: OVERLAPPED is a plain C struct for which all zero bytes is a valid value.
        let fresh = Box::new(unsafe { std::mem::zeroed::<OVERLAPPED>() });
        Box::leak(std::mem::replace(&mut self.overlapped, fresh));
        Box::leak(std::mem::take(&mut self.data));
    }
}

/// An open registry key, closed when dropped.
struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by RegOpenKeyExW and is closed exactly once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// The registry hives a lookup may start from. The tests use the current user's, where they may
/// write.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    LocalMachine,
    CurrentUser,
}

/// Whether the key `subkey` under `hive` holds a string value equal to `wanted`, ignoring ASCII
/// case. The value names are not looked at, only their text.
#[doc(hidden)]
pub fn registry_string_present(hive: Hive, subkey: &str, wanted: &str) -> bool {
    let root = match hive {
        Hive::LocalMachine => HKEY_LOCAL_MACHINE,
        Hive::CurrentUser => HKEY_CURRENT_USER,
    };
    let subkey = wide(subkey);
    let mut key: HKEY = null_mut();
    // SAFETY: `subkey` is nul-terminated and outlives the call, and `key` is writable.
    if unsafe { RegOpenKeyExW(root, subkey.as_ptr(), 0, KEY_READ, &mut key) } != ERROR_SUCCESS {
        return false;
    }
    let key = RegistryKey(key);
    for index in 0.. {
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut data = [0u16; 256];
        let mut data_len = (data.len() * 2) as u32;
        let mut kind = 0u32;
        // SAFETY: the name and data buffers are writable for the lengths passed, and the
        // reserved argument must be null.
        let status = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null_mut(),
                &mut kind,
                data.as_mut_ptr().cast::<u8>(),
                &mut data_len,
            )
        };
        match status {
            ERROR_SUCCESS => {
                if kind == REG_SZ {
                    let units = (data_len as usize / 2).min(data.len());
                    if decode(&data[..units]).eq_ignore_ascii_case(wanted) {
                        return true;
                    }
                }
            }
            // A value too long to be a port name cannot be the one asked for.
            ERROR_MORE_DATA => {}
            _ => return false,
        }
    }
    false
}

/// Whether a COM port named `name` is currently registered by a serial driver.
pub fn com_port_present(name: &str) -> bool {
    registry_string_present(Hive::LocalMachine, r"HARDWARE\DEVICEMAP\SERIALCOMM", name)
}
