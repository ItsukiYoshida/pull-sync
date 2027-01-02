use std::{
    fs::{self, File},
    io,
    path::PathBuf,
};

use pull_sync_application::Claims;
use pull_sync_domain::MirrorPath;
use rustix::{
    fs::{FlockOperation, flock},
    io::{Errno, FdFlags, fcntl_setfd},
};

/// Locks on directories below `root`, which the kernel releases when their last owner exits.
///
/// Directories rather than lock files: they nest like the paths they stand for, so no two paths
/// share one.
// ponytail: NFS may refuse to lock a directory; use escaped file names if that matters.
pub struct FlockClaims {
    pub root: PathBuf,
}

impl FlockClaims {
    /// Serializes claiming and looking for claims: a look locks for a moment what it looks at,
    /// which a simultaneous claim would take for another owner.
    fn guard(&self) -> io::Result<File> {
        let dir = self.root.join("claims");
        fs::create_dir_all(&dir)?;
        let guard = File::open(dir)?;
        flock(&guard, FlockOperation::LockExclusive)?;
        Ok(guard)
    }

    fn claim_dir(&self, path: &MirrorPath) -> PathBuf {
        self.root.join("claims").join(path.as_str())
    }

    fn pass_dir(&self, path: &MirrorPath) -> PathBuf {
        self.root.join("passes").join(path.as_str())
    }
}

impl Claims for FlockClaims {
    type Claim = File;
    type Pass = File;

    fn claim(&self, path: &MirrorPath) -> io::Result<Option<File>> {
        let _guard = self.guard()?;
        let dir = self.claim_dir(path);
        fs::create_dir_all(&dir)?;
        let claim = File::open(dir)?;
        Ok(try_lock(&claim, FlockOperation::NonBlockingLockExclusive)?.then_some(claim))
    }

    fn claimed_below(&self, path: &MirrorPath) -> io::Result<Vec<MirrorPath>> {
        let _guard = self.guard()?;
        let mut claimed = Vec::new();
        let mut unvisited = vec![path.clone()];
        while let Some(parent) = unvisited.pop() {
            let entries = match fs::read_dir(self.claim_dir(&parent)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                entries => entries?,
            };
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let Some(child) = name.to_str().and_then(|name| parent.child(name)) else {
                    continue;
                };
                let dir = File::open(entry.path())?;
                if try_lock(&dir, FlockOperation::NonBlockingLockShared)? {
                    unvisited.push(child);
                } else {
                    claimed.push(child);
                }
            }
        }
        Ok(claimed)
    }

    fn begin_pass(&self, path: &MirrorPath) -> io::Result<File> {
        let dir = self.pass_dir(path);
        fs::create_dir_all(&dir)?;
        let pass = File::open(dir)?;
        flock(&pass, FlockOperation::LockExclusive)?;
        // Inherited by rsync, so that the pass lasts as long as it even if this process is killed.
        fcntl_setfd(&pass, FdFlags::empty())?;
        Ok(pass)
    }

    fn wait_for_pass(&self, path: &MirrorPath) -> io::Result<()> {
        let pass = match File::open(self.pass_dir(path)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            pass => pass?,
        };
        if !try_lock(&pass, FlockOperation::NonBlockingLockShared)? {
            eprintln!("waiting for the current pass of {path}, which may still write here");
            flock(&pass, FlockOperation::LockShared)?;
        }
        Ok(())
    }
}

/// Returns whether `file` could be locked without waiting.
fn try_lock(file: &File, operation: FlockOperation) -> io::Result<bool> {
    match flock(file, operation) {
        Ok(()) => Ok(true),
        Err(Errno::WOULDBLOCK) => Ok(false),
        Err(error) => Err(error.into()),
    }
}
