//! How this agent describes itself to the server, when pairing and in every `hello`.
//!
//! The server treats all of it as untrusted display text. It exists so an operator looking at the
//! Agents page can tell which physical machine an agent is, which is the difference between
//! recognising an unexpected pairing and shrugging at it.

use crate::util::text::is_blank;

/// What is reported when the host name cannot be determined.
const UNKNOWN_HOST: &str = "unknown";

/// Product name this agent identifies itself with on the wire.
const USER_AGENT_PRODUCT: &str = "FenPOS-Agent";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentInfo {
    pub agent_version: String,
    /// Operating system and architecture, for example `Linux aarch64`.
    pub platform: String,
    pub hostname: String,
}

impl AgentInfo {
    /// Describes the machine this process runs on, reading `HOSTNAME` from the process
    /// environment.
    pub fn detect() -> AgentInfo {
        AgentInfo::detect_with(&|name| std::env::var(name).ok())
    }

    /// Describes the machine this process runs on, reading environment variables through `env`.
    ///
    /// The host name comes from `HOSTNAME`, then the operating system, then `unknown`. A machine
    /// with no usable name is ordinary (a container without DNS, a broken hosts file) and must not
    /// stop an agent pairing.
    pub fn detect_with(env: &dyn Fn(&str) -> Option<String>) -> AgentInfo {
        let hostname = env("HOSTNAME")
            .filter(|name| !is_blank(name))
            .or_else(os_hostname)
            .filter(|name| !is_blank(name))
            .unwrap_or_else(|| UNKNOWN_HOST.to_string());
        AgentInfo {
            agent_version: crate::VERSION.to_string(),
            platform: platform(),
            hostname,
        }
    }

    /// The `User-Agent` sent on every request, so a reverse proxy's access log says which
    /// product and release was calling.
    pub fn user_agent(&self) -> String {
        format!("{USER_AGENT_PRODUCT}/{}", self.agent_version)
    }
}

fn platform() -> String {
    let os = std::env::consts::OS;
    let mut chars = os.chars();
    let capitalised: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    };
    format!("{capitalised} {}", std::env::consts::ARCH)
}

#[cfg(target_os = "linux")]
fn os_hostname() -> Option<String> {
    nix::unistd::gethostname()
        .ok()
        .and_then(|name| name.into_string().ok())
}

#[cfg(windows)]
fn os_hostname() -> Option<String> {
    use windows_sys::Win32::System::SystemInformation::{
        ComputerNameDnsHostname, GetComputerNameExW,
    };

    let mut len: u32 = 0;
    // SAFETY: a null buffer with a zero length asks only for the required length, which the call
    // writes to `len`.
    unsafe { GetComputerNameExW(ComputerNameDnsHostname, std::ptr::null_mut(), &mut len) };
    if len == 0 {
        return None;
    }
    let mut buffer = vec![0u16; len as usize];
    // SAFETY: `buffer` holds `len` UTF-16 units, the size the previous call asked for, and `len`
    // tells the call so.
    let ok = unsafe { GetComputerNameExW(ComputerNameDnsHostname, buffer.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return None;
    }
    buffer.truncate(len as usize);
    String::from_utf16(&buffer).ok()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn os_hostname() -> Option<String> {
    None
}
