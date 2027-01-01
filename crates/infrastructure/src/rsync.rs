use std::{fs, io, path::PathBuf, process::Command};

use pull_sync_application::Syncer;
use pull_sync_domain::Mirror;

/// rsync's "some source files vanished": the remote changed mid-pass, and the next one catches up.
const VANISHED: i32 = 24;

/// ClearAllForwardings: a LocalForward in the SSH config collides with an open session's.
/// ServerAliveInterval: without it a connection lost mid-pass, as on sleep, blocks the mirror.
const SSH: &str = "ssh -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 \
                   -o ClearAllForwardings=yes";

pub struct Rsync {
    pub home: PathBuf,
}

impl Syncer for Rsync {
    fn sync(&self, mirror: &Mirror) -> io::Result<()> {
        let rel = mirror.path.as_str();
        let dir = self.home.join(rel);
        // Only the parent: a wrong path must not leave an empty directory behind.
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let status = Command::new("rsync")
            .args(["-az", "--exclude", "node_modules", "-e", SSH])
            .arg(format!("{}:{rel}/", mirror.remote))
            .arg(dir.join(""))
            .status()
            .map_err(|error| io::Error::new(error.kind(), format!("cannot run rsync: {error}")))?;
        if status.success() || status.code() == Some(VANISHED) {
            Ok(())
        } else {
            Err(io::Error::other(format!("rsync failed ({status})")))
        }
    }
}
