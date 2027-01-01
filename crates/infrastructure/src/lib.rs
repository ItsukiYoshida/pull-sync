//! Adapters for the application's ports: rsync over SSH, and OS processes.

mod processes;
mod rsync;

pub use processes::{LOOP_COMMAND, OsProcesses};
pub use rsync::Rsync;
