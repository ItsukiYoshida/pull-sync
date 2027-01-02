//! Adapters for the application's ports: rsync over SSH, file locks, OS processes, and GitHub
//! releases.

mod claims;
mod paths;
mod processes;
mod rsync;
mod updater;

pub use claims::FlockClaims;
pub use paths::resolve;
pub use processes::{LOOP_COMMAND, OsProcesses};
pub use rsync::Rsync;
pub use updater::GitHubUpdater;
