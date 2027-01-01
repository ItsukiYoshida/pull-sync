//! Use cases, and the ports they need from the outside world.

use std::{io, thread, time::Duration};

use pull_sync_domain::{Mirror, MirrorPath};

const INTERVAL: Duration = Duration::from_secs(5);

pub trait Syncer {
    /// Copies the remote directory over the local one once.
    fn sync(&self, mirror: &Mirror) -> io::Result<()>;
}

pub trait MirrorProcesses {
    fn list(&self) -> io::Result<Vec<Running>>;
    /// Starts a background process that runs [`run`] and outlives this one.
    fn spawn(&self, mirror: &Mirror) -> io::Result<u32>;
    fn stop(&self, pid: u32) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub pid: u32,
    pub mirror: Mirror,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Started {
    New(u32),
    Already(Running),
}

pub fn start(
    syncer: &impl Syncer,
    processes: &impl MirrorProcesses,
    mirror: &Mirror,
) -> io::Result<Started> {
    if let Some(running) = find(processes, &mirror.path)?.into_iter().next() {
        return Ok(Started::Already(running));
    }
    // First pass in the foreground, so a wrong path or dead connection fails here, not in a log.
    syncer.sync(mirror)?;
    processes.spawn(mirror).map(Started::New)
}

/// Returns whether a mirror of `path` was running.
pub fn stop(processes: &impl MirrorProcesses, path: &MirrorPath) -> io::Result<bool> {
    let running = find(processes, path)?;
    for Running { pid, .. } in &running {
        processes.stop(*pid)?;
    }
    Ok(!running.is_empty())
}

/// Syncs until the process is stopped. Failures are temporary: the next pass retries.
pub fn run(syncer: &impl Syncer, mirror: &Mirror) -> ! {
    loop {
        thread::sleep(INTERVAL);
        if let Err(error) = syncer.sync(mirror) {
            eprintln!("{}: {error}", mirror.path);
        }
    }
}

fn find(processes: &impl MirrorProcesses, path: &MirrorPath) -> io::Result<Vec<Running>> {
    let mut running = processes.list()?;
    running.retain(|running| running.mirror.path == *path);
    Ok(running)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        reachable: bool,
        running: RefCell<Vec<Running>>,
    }

    impl Syncer for Fake {
        fn sync(&self, _: &Mirror) -> io::Result<()> {
            if self.reachable {
                Ok(())
            } else {
                Err(io::Error::other("unreachable"))
            }
        }
    }

    impl MirrorProcesses for Fake {
        fn list(&self) -> io::Result<Vec<Running>> {
            Ok(self.running.borrow().clone())
        }
        fn spawn(&self, mirror: &Mirror) -> io::Result<u32> {
            let mut running = self.running.borrow_mut();
            let pid = running.len() as u32 + 1;
            running.push(Running {
                pid,
                mirror: mirror.clone(),
            });
            Ok(pid)
        }
        fn stop(&self, pid: u32) -> io::Result<()> {
            self.running.borrow_mut().retain(|r| r.pid != pid);
            Ok(())
        }
    }

    fn fake(reachable: bool) -> Fake {
        Fake {
            reachable,
            running: RefCell::default(),
        }
    }

    fn mirror(path: &str) -> Mirror {
        Mirror {
            remote: "host".parse().unwrap(),
            path: path.parse().unwrap(),
        }
    }

    #[test]
    fn a_path_is_mirrored_by_one_process() {
        let fake = fake(true);
        assert_eq!(start(&fake, &fake, &mirror("a")).unwrap(), Started::New(1));
        assert!(matches!(
            start(&fake, &fake, &mirror("a")).unwrap(),
            Started::Already(Running { pid: 1, .. })
        ));
        assert_eq!(
            start(&fake, &fake, &mirror("a/b")).unwrap(),
            Started::New(2)
        );
    }

    #[test]
    fn nothing_is_left_running_when_the_first_pass_fails() {
        let fake = fake(false);
        assert!(start(&fake, &fake, &mirror("a")).is_err());
        assert!(fake.running.borrow().is_empty());
    }

    #[test]
    fn stop_ends_only_the_given_path() {
        let fake = fake(true);
        start(&fake, &fake, &mirror("a")).unwrap();
        start(&fake, &fake, &mirror("b")).unwrap();
        assert!(stop(&fake, &mirror("a").path).unwrap());
        assert!(!stop(&fake, &mirror("a").path).unwrap());
        assert_eq!(fake.running.borrow()[0].mirror, mirror("b"));
    }
}
