pub mod agent;
pub mod console;
pub mod device;
pub mod diagnostics;
pub mod encoding;
pub mod enums;
pub mod link;
pub mod logging;
pub mod markup;
pub mod net;
pub mod pair;
pub mod print;
pub mod serial;
pub mod store;
pub mod util;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
