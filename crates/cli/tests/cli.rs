//! Runs the real binary and the real rsync; only ssh, by a local shell, and gh are replaced.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{self, Command, Output},
    thread,
    time::{Duration, Instant},
};

const SSH: &str = r#"#!/bin/sh
while [ "$1" != rsync ]; do shift; done
cd "$FAKE_REMOTE_HOME" && exec sh -c "$*"
"#;

const GH: &str = r#"#!/bin/sh
if [ "$1" = api ]; then echo v9.9.9; exit; fi
while [ $# -gt 0 ]; do
  case $1 in --pattern) archive=$2 ;; --dir) dir=$2 ;; esac
  shift
done
tar -czf "$dir/$archive" -C "$HOME/release" pull-sync
"#;

/// Stands in for a newer version: records how it was started.
const NEW_RELEASE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then echo pull-sync 9.9.9; exit; fi
echo "$$ $*" > "$HOME/new-release.tmp" && mv "$HOME/new-release.tmp" "$HOME/new-release"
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
        let path = std::env::var("PATH").unwrap();
        Command::new(self.root.join("bin/pull-sync"))
            .args(args)
            .current_dir(self.root.join("local"))
            .env("HOME", self.root.join("local"))
            .env("PATH", format!("{}/bin:{path}", self.root.display()))
            .env("FAKE_REMOTE_HOME", self.root.join("remote"))
            .env_remove("PWD")
            .env_remove("PULL_SYNC_REMOTE")
            .output()
            .unwrap()
    }

    fn listed(&self) -> bool {
        stdout(&self.run(&[])).contains(&format!("  ~/{}  me@host\n", self.path))
    }
}

impl Drop for Machines {
    fn drop(&mut self) {
        self.run(&["-s", &self.path]);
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
    eventually("stop", || !machines.listed());
    let stopped = machines.run(&["-s", &machines.path]);
    assert_eq!(stopped.status.code(), Some(1));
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
