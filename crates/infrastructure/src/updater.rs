use std::{
    env, fs, io,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use pull_sync_application::Updater;
use pull_sync_domain::Version;
use serde::Deserialize;

use crate::processes::NAME;

const INSTALLER: &str = include_str!("../../../install.sh");

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "kebab-case")]
struct Config {
    auto_update: bool,
}

/// Updates this binary from the GitHub releases, if the config file says so.
pub struct GitHubUpdater {
    config: PathBuf,
    exe: PathBuf,
}

impl GitHubUpdater {
    pub fn new(config: PathBuf) -> io::Result<Self> {
        // Resolved up front: once the file is replaced, Linux reports it as "(deleted)".
        let exe = env::current_exe()?.canonicalize()?;
        Ok(Self { config, exe })
    }
}

impl Updater for GitHubUpdater {
    fn enabled(&self) -> io::Result<bool> {
        let text = match fs::read_to_string(&self.config) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            text => text,
        };
        text.and_then(|text| parse(&text))
            .map(|config| config.auto_update)
            .map_err(|error| {
                io::Error::new(error.kind(), format!("{}: {error}", self.config.display()))
            })
    }

    fn latest(&self) -> io::Result<Version> {
        let tag = output(Command::new("gh").args([
            "api",
            "repos/ItsukiYoshida/pull-sync/releases/latest",
            "--jq",
            ".tag_name",
        ]))?;
        tag.strip_prefix('v')
            .and_then(|version| version.parse().ok())
            .ok_or_else(|| io::Error::other(format!("not a release tag: {tag:?}")))
    }

    fn switch_to(&self, version: Version) -> io::Error {
        match install(&self.exe, version) {
            // The same PID and arguments, so the mirror stays the one that list and stop know.
            Ok(()) => Command::new(&self.exe)
                .arg0(NAME)
                .args(env::args_os().skip(1))
                .exec(),
            Err(error) => error,
        }
    }
}

fn parse(config: &str) -> io::Result<Config> {
    toml::from_str(config).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn install(exe: &Path, version: Version) -> io::Result<()> {
    let bin = exe.parent().ok_or(io::ErrorKind::NotFound)?;
    output(
        Command::new("sh")
            .args(["-c", INSTALLER, "install.sh", &format!("v{version}")])
            .env("PULL_SYNC_BIN_DIR", bin),
    )?;
    // A binary that still reports another version would be updated again and again.
    let installed = output(Command::new(exe).arg("--version"))?;
    if installed != format!("{NAME} {version}") {
        return Err(io::Error::other(format!(
            "{} is {installed:?} after installing v{version}",
            exe.display()
        )));
    }
    Ok(())
}

fn output(command: &mut Command) -> io::Result<String> {
    let name = command.get_program().display().to_string();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("cannot run {name}: {error}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!(
            "{name} failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_are_opt_in() {
        for (config, enabled) in [
            ("", false),
            ("auto-update = false", false),
            ("# on\nauto-update = true\n", true),
        ] {
            assert_eq!(parse(config).unwrap().auto_update, enabled, "{config:?}");
        }
    }

    #[test]
    fn mistakes_in_the_config_are_errors() {
        for config in ["auto_update = true", "auto-update = \"yes\"", "auto-update"] {
            assert!(parse(config).is_err(), "{config:?}");
        }
    }
}
