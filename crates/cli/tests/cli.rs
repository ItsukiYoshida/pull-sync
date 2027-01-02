//! Runs the real binary and the real rsync; only ssh, by a local shell, and gh are replaced.

use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{self, Command, Output},
    thread,
    time::{Duration, Instant},
};

const SSH: &str = r#"#!/bin/sh
home=$FAKE_REMOTE_HOME
while [ "$1" != rsync ]; do
  case $1 in inner | *@inner) home=$FAKE_REMOTE_HOME/inner-host ;; esac
  shift
done
echo pass >> "$FAKE_REMOTE_HOME/passes"
while [ -e "$FAKE_REMOTE_HOME/hold" ]; do sleep 0.1; done
cd "$home" && exec sh -c "$*"
"#;

const GH: &str = r#"#!/bin/sh
if [ "$1" = api ]; then echo v9.9.9; exit; fi
while [ $# -gt 0 ]; do
  case $1 in --pattern) archive=$2 ;; --dir) dir=$2 ;; esac
  shift
done
tar -czf "$dir/$archive" -C "$HOME/release" pull-sync
"#;

/// Stands in for a newer version: records how it was started, and keeps running.
const NEW_RELEASE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo pull-sync 9.9.9; exit; fi
echo "$$ $*" > "$HOME/new-release.tmp" && mv "$HOME/new-release.tmp" "$HOME/new-release"
exec sleep 30
"#;

struct Machines {
    root: PathBuf,
    /// Unique, because the listing covers every mirror of this user.
    path: String,
}

impl Machines {
    fn new(name: &str) -> Self {
        let id = format!("{name}-{}", process::id());
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(&id);
        let path = format!("repos/{id}-日本");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::create_dir_all(root.join("local")).unwrap();
        fs::create_dir_all(root.join("remote").join(&path).join("node_modules")).unwrap();
        // A link, so that an update replaces this name and not the binary under test.
        fs::hard_link(env!("CARGO_BIN_EXE_pull-sync"), root.join("bin/pull-sync")).unwrap();
        let machines = Self { root, path };
        machines.script("bin/ssh", SSH);
        machines.script("bin/gh", GH);
        fs::write(machines.remote("node_modules/x"), "").unwrap();
        machines
    }

    fn script(&self, file: &str, text: &str) {
        let file = self.root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn config(&self, text: &str) {
        let dir = self.root.join("local/.config/pull-sync");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    fn local(&self, file: &str) -> PathBuf {
        self.root.join("local").join(&self.path).join(file)
    }

    fn remote(&self, file: &str) -> PathBuf {
        self.root.join("remote").join(&self.path).join(file)
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(&self.root.join("bin/pull-sync"), args)
            .output()
            .unwrap()
    }

    fn command(&self, exe: &Path, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap();
        let mut command = Command::new(exe);
        command
            .args(args)
            .current_dir(self.root.join("local"))
            .env("HOME", self.root.join("local"))
            .env("PATH", format!("{}/bin:{path}", self.root.display()))
            .env("FAKE_REMOTE_HOME", self.root.join("remote"))
            .env_remove("PULL_SYNC_REMOTE");
        command
    }

    /// Creates `dir` inside of the mirrored one on both remotes, with a file that tells them apart.
    fn nested(&self, dir: &str) -> String {
        let path = format!("{}/{dir}", self.path);
        for (home, text) in [("remote", "outer"), ("remote/inner-host", "from inner")] {
            let dir = self.root.join(home).join(&path);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("f"), text).unwrap();
        }
        path
    }

    fn passes(&self) -> usize {
        fs::read_to_string(self.root.join("remote/passes")).map_or(0, |text| text.lines().count())
    }

    fn listed(&self) -> bool {
        stdout(&self.run(&[])).contains(&format!("  ~/{}  me@host\n", self.path))
    }
}

impl Drop for Machines {
    fn drop(&mut self) {
        // Not bin/pull-sync, which an update may have replaced.
        let exe = Path::new(env!("CARGO_BIN_EXE_pull-sync"));
        let _ = self.command(exe, &["-s", &self.path]).output();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn mirrors_until_stopped() {
    let machines = Machines::new("mirror");
    fs::write(machines.remote("a"), "1").unwrap();

    let started = machines.run(&["-r", "me@host", &machines.path]);
    assert!(started.status.success(), "{started:?}");
    assert_eq!(fs::read_to_string(machines.local("a")).unwrap(), "1");
    assert!(!machines.local("node_modules").exists());
    assert!(machines.listed());

    let again = machines.run(&["-r", "me@host", &machines.path]);
    assert!(again.status.success());
    assert!(stdout(&again).starts_with("already running: "));

    fs::write(machines.local("mine"), "").unwrap();
    fs::write(machines.remote("a"), "22").unwrap();
    eventually("background pass", || {
        fs::read_to_string(machines.local("a")).unwrap() == "22"
    });
    assert!(machines.local("mine").exists());

    assert!(machines.run(&["-s", &machines.path]).status.success());
    assert!(!machines.listed());
    let stopped = machines.run(&["-s", &machines.path]);
    assert_eq!(stopped.status.code(), Some(1));
    let restarted = machines.run(&["-r", "me@host", &machines.path]);
    assert!(stdout(&restarted).starts_with("started: "), "{restarted:?}");
}

#[test]
fn concurrent_starts_of_a_path_have_one_writer() {
    let machines = Machines::new("race");
    let hold = machines.root.join("remote/hold");
    fs::write(&hold, "").unwrap();

    thread::scope(|scope| {
        let first = scope.spawn(|| machines.run(&["-r", "me@host", &machines.path]));
        eventually("first pass", || machines.passes() == 1);
        let second = machines
            .command(
                &machines.root.join("bin/pull-sync"),
                &["-r", "other", &machines.path],
            )
            .stdout(process::Stdio::piped())
            .stderr(process::Stdio::piped())
            .spawn()
            .unwrap();
        // Released on a timer, so that a second writer fails the test instead of hanging it.
        thread::sleep(Duration::from_secs(1));
        let passes = machines.passes();
        fs::remove_file(&hold).unwrap();

        let second = second.wait_with_output().unwrap();
        assert_eq!(passes, 1);
        assert_eq!(second.status.code(), Some(1), "{second:?}");
        assert!(first.join().unwrap().status.success());
    });
    let list = stdout(&machines.run(&[]));
    let mirrors = list.matches(&format!("  ~/{}  ", machines.path)).count();
    assert_eq!(mirrors, 1, "{list}");
    assert!(machines.listed());
}

#[test]
fn a_nested_mirror_is_left_out_of_the_one_around_it() {
    let machines = Machines::new("nested");
    // As a pattern instead of a literal name it would match the sibling, too.
    // The remote shell must not take it for anything but a name either.
    let nested = machines.nested("x/b [1]*'$x");
    fs::create_dir_all(machines.remote("x/b 1'$x")).unwrap();
    let inner = machines.local("x/b [1]*'$x/f");
    let read = |file: &Path| fs::read_to_string(file).unwrap_or_default();

    let outer = machines.run(&["-r", "me@host", &machines.path]);
    assert!(outer.status.success(), "{outer:?}");
    assert_eq!(read(&inner), "outer");
    let started = machines.run(&["-r", "me@inner", &nested]);
    assert!(started.status.success(), "{started:?}");
    assert_eq!(read(&inner), "from inner");

    for text in ["1", "22"] {
        fs::write(machines.remote("x/b 1'$x/f"), text).unwrap();
        eventually("outer pass", || {
            assert_eq!(read(&inner), "from inner");
            read(&machines.local("x/b 1'$x/f")) == text
        });
    }
    assert!(machines.run(&["-s", &nested]).status.success());
    eventually("the outer mirror takes over", || read(&inner) == "outer");
}

#[test]
fn a_nested_start_waits_for_the_pass_around_it() {
    let machines = Machines::new("barrier");
    let nested = machines.nested("b");
    let hold = machines.root.join("remote/hold");
    fs::write(&hold, "").unwrap();

    thread::scope(|scope| {
        let outer = scope.spawn(|| machines.run(&["-r", "me@host", &machines.path]));
        eventually("outer pass", || machines.passes() == 1);
        let inner = scope.spawn(|| machines.run(&["-r", "me@inner", &nested]));
        // Released on a timer, so that a start that does not wait fails instead of hanging.
        thread::sleep(Duration::from_secs(1));
        let passes = machines.passes();
        fs::remove_file(&hold).unwrap();

        assert!(outer.join().unwrap().status.success());
        let inner = inner.join().unwrap();
        assert!(inner.status.success(), "{inner:?}");
        assert_eq!(passes, 1);
    });
    let text = fs::read_to_string(machines.local("b/f")).unwrap();
    machines.run(&["-s", &nested]);
    assert_eq!(text, "from inner");
}

#[test]
fn a_link_stands_for_the_directory_it_points_to() {
    let machines = Machines::new("link");
    fs::create_dir_all(machines.local("")).unwrap();
    symlink(&machines.path, machines.root.join("local/link")).unwrap();
    symlink("/tmp", machines.root.join("local/outside")).unwrap();

    let started = machines.run(&["-r", "me@host", "link"]);
    assert!(started.status.success(), "{started:?}");
    assert!(machines.listed());
    let again = machines.run(&["-r", "me@host", &machines.path]);
    assert!(stdout(&again).starts_with("already running: "), "{again:?}");
    assert!(machines.run(&["-s", "link"]).status.success());
    assert!(!machines.listed());

    let outside = machines.run(&["-r", "me@host", "outside/x"]);
    assert_eq!(outside.status.code(), Some(2), "{outside:?}");
}

#[test]
fn a_missing_remote_directory_starts_nothing() {
    let machines = Machines::new("missing");
    fs::remove_dir_all(machines.remote("")).unwrap();

    let output = machines.run(&["-r", "me@host", &machines.path]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!machines.listed());
}

#[test]
fn a_running_mirror_continues_as_the_new_release() {
    let machines = Machines::new("update");
    machines.script("local/release/pull-sync", NEW_RELEASE);
    machines.config("auto-update = true");

    let started = machines.run(&["-r", "me@host", &machines.path]);
    assert!(started.status.success(), "{started:?}");
    let marker = machines.root.join("local/new-release");
    eventually("update", || marker.exists());

    let marker = fs::read_to_string(marker).unwrap();
    let (pid, args) = marker.trim().split_once(' ').unwrap();
    assert!(stdout(&started).contains(&format!("(PID {pid},")));
    assert_eq!(args, format!("__mirror-loop me@host {}", machines.path));
    assert_eq!(stdout(&machines.run(&["--version"])), "pull-sync 9.9.9\n");

    // The stand-in is not listed as a mirror, so only the claim it inherited prevents a second.
    let exe = Path::new(env!("CARGO_BIN_EXE_pull-sync"));
    let again = machines
        .command(exe, &["-r", "me@host", &machines.path])
        .output()
        .unwrap();
    Command::new("kill").arg(pid).status().unwrap();
    assert_eq!(again.status.code(), Some(1), "{again:?}");
}

#[test]
fn a_mistake_in_the_config_starts_nothing() {
    let machines = Machines::new("config");
    machines.config("auto_update = true");

    let output = machines.run(&["-r", "me@host", &machines.path]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(!machines.listed());
}

#[test]
fn bad_usage_exits_with_2() {
    let machines = Machines::new("usage");
    for args in [
        &["-r", "me@host", "."][..],
        &["-r", "me@host", "/tmp"],
        &["-r", "-oProxyCommand=x", "a"],
        &["a"],
        &["-r", "me@host", ""],
        &["-s"],
    ] {
        assert_eq!(machines.run(args).status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn help_is_a_command_and_a_flag() {
    let machines = Machines::new("help");
    for arg in ["help", "--help", "-h"] {
        let output = machines.run(&[arg]);
        assert!(output.status.success(), "{arg}");
        assert!(stdout(&output).contains("Usage: pull-sync"), "{arg}");
    }
}
