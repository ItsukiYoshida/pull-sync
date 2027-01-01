//! Adapters for the application's ports: rsync over SSH, OS processes, and GitHub releases.

mod processes;
mod rsync;
mod updater;

pub use processes::{LOOP_COMMAND, OsProcesses};
pub use rsync::Rsync;
pub use updater::GitHubUpdater;
