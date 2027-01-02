//! Use cases, and the ports they need from the outside world.

use std::{
    io, thread,
    time::{Duration, Instant},
};

use pull_sync_domain::{Mirror, MirrorPath, Version};

const INTERVAL: Duration = Duration::from_secs(5);
const UPDATE_INTERVAL: Duration = Duration::from_secs(60 * 60);
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

pub trait Syncer {
    /// Copies the remote directory over the local one once, except for the paths in `excluded`.
    fn sync(&self, mirror: &Mirror, excluded: &[MirrorPath]) -> io::Result<()>;
}

/// Which process may write where, across all pull-sync processes of this user.
pub trait Claims {
    /// The exclusive right to mirror a path, released when its last owner exits or drops it.
    type Claim;
    /// A running pass, over when it is dropped and its rsync has exited.
    type Pass;

    /// Returns `None` while another process holds the claim.
    fn claim(&self, path: &MirrorPath) -> io::Result<Option<Self::Claim>>;
    /// The outermost claimed paths inside of `path`.
    fn claimed_below(&self, path: &MirrorPath) -> io::Result<Vec<MirrorPath>>;
    /// Waits until no other pass of `path` runs.
    fn begin_pass(&self, path: &MirrorPath) -> io::Result<Self::Pass>;
    /// Waits for the pass of `path` that runs now, if any.
    fn wait_for_pass(&self, path: &MirrorPath) -> io::Result<()>;
}

pub trait MirrorProcesses {
    type Claim;

    fn list(&self) -> io::Result<Vec<Running>>;
    /// Starts a background process that runs [`run`], outlives this one and owns `claim`.
    fn spawn(&self, mirror: &Mirror, claim: Self::Claim) -> io::Result<u32>;
    fn stop(&self, pid: u32) -> io::Result<()>;
}

pub trait Updater {
    /// Whether the user wants automatic updates.
    fn enabled(&self) -> io::Result<bool>;
    fn latest(&self) -> io::Result<Version>;
    /// Installs `version` and continues this process as it. Returns only on failure.
    fn switch_to(&self, version: Version) -> io::Error;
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

pub fn start<C: Claims>(
    syncer: &impl Syncer,
    claims: &C,
    processes: &impl MirrorProcesses<Claim = C::Claim>,
    mirror: &Mirror,
) -> io::Result<Started> {
    // Before looking for a running mirror: one that starts in between is then either found or
    // still holds the claim.
    let claim = claims.claim(&mirror.path)?;
    if let Some(running) = find(processes, &mirror.path)?.into_iter().next() {
        return Ok(Started::Already(running));
    }
    let Some(claim) = claim else {
        return Err(io::Error::other(format!(
            "another pull-sync is starting or stopping {}",
            mirror.path
        )));
    };
    // Mirrors around this one exclude it from now on, except for passes that began before.
    for ancestor in mirror.path.ancestors() {
        claims.wait_for_pass(&ancestor)?;
    }
    // First pass in the foreground, so a wrong path or dead connection fails here, not in a log.
    pass(syncer, claims, mirror)?;
    processes.spawn(mirror, claim).map(Started::New)
}

/// Returns whether a mirror of `path` was running. Once it returns, that mirror writes no more,
/// and a mirror around it includes `path` again.
pub fn stop(
    claims: &impl Claims,
    processes: &impl MirrorProcesses,
    path: &MirrorPath,
) -> io::Result<bool> {
    let running = find(processes, path)?;
    for Running { pid, .. } in &running {
        processes.stop(*pid)?;
    }
    if running.is_empty() {
        return Ok(false);
    }
    let deadline = Instant::now() + STOP_TIMEOUT;
    while claims.claim(path)?.is_none() {
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!("still stopping: {path}")));
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(true)
}

/// Syncs until the process is stopped, or replaced by a newer version of itself. Failures are
/// temporary: a later pass retries.
pub fn run(
    syncer: &impl Syncer,
    claims: &impl Claims,
    updater: &impl Updater,
    current: Version,
    mirror: &Mirror,
) -> ! {
    let mut updated: Option<Instant> = None;
    loop {
        thread::sleep(INTERVAL);
        // Between passes, never beside one: the switch would orphan a running rsync.
        if updated.is_none_or(|at| at.elapsed() >= UPDATE_INTERVAL) {
            if let Err(error) = update(updater, current) {
                eprintln!("update: {error}");
            }
            updated = Some(Instant::now());
        }
        if let Err(error) = pass(syncer, claims, mirror) {
            eprintln!("{}: {error}", mirror.path);
        }
    }
}

fn pass(syncer: &impl Syncer, claims: &impl Claims, mirror: &Mirror) -> io::Result<()> {
    // Begun before looking: a path claimed after the look then waits for this pass.
    let _pass = claims.begin_pass(&mirror.path)?;
    syncer.sync(mirror, &claims.claimed_below(&mirror.path)?)
}

fn update(updater: &impl Updater, current: Version) -> io::Result<()> {
    if updater.enabled()? {
        let latest = updater.latest()?;
        if latest > current {
            return Err(updater.switch_to(latest));
        }
    }
    Ok(())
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
        claimed: bool,
        running: RefCell<Vec<Running>>,
        log: RefCell<Vec<String>>,
    }

    impl Syncer for Fake {
        fn sync(&self, mirror: &Mirror, excluded: &[MirrorPath]) -> io::Result<()> {
            let excluded: Vec<_> = excluded.iter().map(MirrorPath::as_str).collect();
            let line = format!("sync {} without {excluded:?}", mirror.path);
            self.log.borrow_mut().push(line);
            if self.reachable {
                Ok(())
            } else {
                Err(io::Error::other("unreachable"))
            }
        }
    }

    impl Claims for Fake {
        type Claim = ();
        type Pass = ();

        fn claim(&self, path: &MirrorPath) -> io::Result<Option<()>> {
            self.log.borrow_mut().push(format!("claim {path}"));
            Ok((!self.claimed).then_some(()))
        }
        fn claimed_below(&self, path: &MirrorPath) -> io::Result<Vec<MirrorPath>> {
            self.log.borrow_mut().push(format!("look below {path}"));
            Ok(path.child("nested").into_iter().collect())
        }
        fn begin_pass(&self, path: &MirrorPath) -> io::Result<()> {
            self.log.borrow_mut().push(format!("begin {path}"));
            Ok(())
        }
        fn wait_for_pass(&self, path: &MirrorPath) -> io::Result<()> {
            self.log.borrow_mut().push(format!("wait {path}"));
            Ok(())
        }
    }

    impl MirrorProcesses for Fake {
        type Claim = ();
        fn list(&self) -> io::Result<Vec<Running>> {
            Ok(self.running.borrow().clone())
        }
        fn spawn(&self, mirror: &Mirror, (): ()) -> io::Result<u32> {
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

    struct Releases {
        enabled: bool,
        latest: &'static str,
    }

    impl Updater for Releases {
        fn enabled(&self) -> io::Result<bool> {
            Ok(self.enabled)
        }
        fn latest(&self) -> io::Result<Version> {
            assert!(self.enabled, "looked for a release although disabled");
            Ok(self.latest.parse().unwrap())
        }
        fn switch_to(&self, version: Version) -> io::Error {
            io::Error::other(format!("switched to {version}"))
        }
    }

    #[test]
    fn only_a_newer_release_is_installed_and_only_when_enabled() {
        for (enabled, latest, switches) in [
            (true, "0.2.1", true),
            (true, "0.2.0", false),
            (true, "0.1.9", false),
            (false, "0.2.1", false),
        ] {
            let result = update(&Releases { enabled, latest }, "0.2.0".parse().unwrap());
            assert_eq!(result.is_err(), switches, "{enabled} {latest}");
        }
    }

    fn fake(reachable: bool) -> Fake {
        Fake {
            reachable,
            claimed: false,
            running: RefCell::default(),
            log: RefCell::default(),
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
        assert_eq!(
            start(&fake, &fake, &fake, &mirror("a")).unwrap(),
            Started::New(1)
        );
        assert!(matches!(
            start(&fake, &fake, &fake, &mirror("a")).unwrap(),
            Started::Already(Running { pid: 1, .. })
        ));
        assert_eq!(
            start(&fake, &fake, &fake, &mirror("a/b")).unwrap(),
            Started::New(2)
        );
    }

    #[test]
    fn nothing_is_left_running_when_the_first_pass_fails() {
        let fake = fake(false);
        assert!(start(&fake, &fake, &fake, &mirror("a")).is_err());
        assert!(fake.running.borrow().is_empty());
    }

    /// The order is what keeps a nested mirror and the one around it from writing to the same
    /// place; any other leaves a gap.
    #[test]
    fn a_nested_start_claims_then_waits_and_a_pass_begins_then_looks() {
        let fake = fake(true);
        start(&fake, &fake, &fake, &mirror("a/b/c")).unwrap();
        assert_eq!(
            *fake.log.borrow(),
            [
                "claim ~/a/b/c",
                "wait ~/a/b",
                "wait ~/a",
                "begin ~/a/b/c",
                "look below ~/a/b/c",
                "sync ~/a/b/c without [\"a/b/c/nested\"]",
            ]
        );
    }

    #[test]
    fn nothing_is_written_while_another_process_holds_the_path() {
        let fake = Fake {
            claimed: true,
            ..fake(true)
        };
        let error = start(&fake, &fake, &fake, &mirror("a")).unwrap_err();
        assert!(error.to_string().starts_with("another pull-sync"));
        assert_eq!(*fake.log.borrow(), ["claim ~/a"]);
        assert!(fake.running.borrow().is_empty());
    }

    #[test]
    fn stop_ends_only_the_given_path() {
        let fake = fake(true);
        start(&fake, &fake, &fake, &mirror("a")).unwrap();
        start(&fake, &fake, &fake, &mirror("b")).unwrap();
        assert!(stop(&fake, &fake, &mirror("a").path).unwrap());
        assert!(!stop(&fake, &fake, &mirror("a").path).unwrap());
        assert_eq!(fake.running.borrow()[0].mirror, mirror("b"));
    }
}
