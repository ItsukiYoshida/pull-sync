use std::{
    env,
    fs::{self, File},
    io,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::Command,
};

use pull_sync_application::{MirrorProcesses, Running};
use pull_sync_domain::{Mirror, MirrorPath};
use rustix::{
    fs::{FlockOperation, flock},
    process::{Pid, Signal, geteuid, kill_process_group},
};

/// Hidden subcommand, followed by the remote and the path, that a background process runs.
/// An update restarts a mirror with the arguments of the old version, so they must stay valid.
pub const LOOP_COMMAND: &str = "__mirror-loop";
pub(crate) const NAME: &str = "pull-sync";

/// Finds mirrors by their command line, not a pidfile: a stale pidfile could make stop kill an
/// unrelated process.
pub struct OsProcesses {
    pub home: PathBuf,
    pub log: PathBuf,
    pub claims: PathBuf,
}

impl MirrorProcesses for OsProcesses {
    type Claim = File;

    fn claim(&self, path: &MirrorPath) -> io::Result<Option<File>> {
        // Directories rather than lock files: they nest like the paths, so no two paths share
        // one, except those that differ only in case where the file system ignores it.
        // ponytail: NFS may refuse to lock a directory; use escaped file names if that matters.
        let dir = self.claims.join(path.as_str());
        fs::create_dir_all(&dir)?;
        let claim = File::open(&dir)?;
        match flock(&claim, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(claim)),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(error) => Err(io::Error::other(format!("{}: {error}", dir.display()))),
        }
    }
    fn list(&self) -> io::Result<Vec<Running>> {
        let output = Command::new("ps")
            .args(["-u", &geteuid().as_raw().to_string()])
            .args(["-ww", "-o", "pid=,command="])
            // In other locales ps replaces the non-ASCII characters of a path.
            .env("LC_ALL", "C.UTF-8")
            .output()
            .map_err(|error| io::Error::new(error.kind(), format!("cannot run ps: {error}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(io::Error::other(format!("ps failed: {}", stderr.trim())));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(parse)
            .collect())
    }

    fn spawn(&self, mirror: &Mirror, claim: File) -> io::Result<u32> {
        if let Some(parent) = self.log.parent() {
            fs::create_dir_all(parent)?;
        }
        // ponytail: one log that is never rotated; rotate it if failures ever make it large.
        let log = File::options().create(true).append(true).open(&self.log)?;
        let child = Command::new(env::current_exe()?)
            .arg0(NAME)
            .args([LOOP_COMMAND, mirror.remote.as_str(), mirror.path.as_str()])
            .current_dir(&self.home)
            // Not read, only kept open: the lock lasts as long as the mirror, its rsync, or the
            // version it updates to has this descriptor.
            .stdin(claim)
            .stdout(log.try_clone()?)
            .stderr(log)
            // Its own group: closing the terminal spares it, and stop also ends a running rsync.
            .process_group(0)
            .spawn()?;
        Ok(child.id())
    }

    fn stop(&self, pid: u32) -> io::Result<()> {
        let pid = i32::try_from(pid).ok().and_then(Pid::from_raw);
        let pid = pid.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(kill_process_group(pid, Signal::TERM)?)
    }
}

/// Parses a `ps` line. The path comes last, so it may contain spaces.
fn parse(line: &str) -> Option<Running> {
    let (pid, command) = line.trim_start().split_once(' ')?;
    let args = command
        .strip_prefix(NAME)?
        .strip_prefix(' ')?
        .strip_prefix(LOOP_COMMAND)?
        .strip_prefix(' ')?;
    let (remote, path) = args.split_once(' ')?;
    Some(Running {
        pid: pid.parse().ok()?,
        mirror: Mirror {
            remote: remote.parse().ok()?,
            path: path.parse().ok()?,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirrors_are_recognized_by_their_command_line() {
        let running = parse("  42 pull-sync __mirror-loop me@host repos/日本 語").unwrap();
        assert_eq!(running.pid, 42);
        assert_eq!(running.mirror.remote.as_str(), "me@host");
        assert_eq!(running.mirror.path.as_str(), "repos/日本 語");
    }

    #[test]
    fn other_processes_are_ignored() {
        for line in [
            "42 pull-sync repos/app",
            "42 grep pull-sync __mirror-loop me@host repos/app",
            "42 pull-sync __mirror-loop me@host",
            "42 pull-sync __mirror-loop me@host ../app",
            "",
        ] {
            assert_eq!(parse(line), None, "{line:?}");
        }
    }
}
