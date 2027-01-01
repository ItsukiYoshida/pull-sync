//! What a mirror is and which ones are allowed. No I/O.

use std::{fmt, str::FromStr};

/// A directory below the home directory, relative to it: the same path on both machines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MirrorPath(String);

/// The SSH destination to pull from, such as `user@host` or an SSH config alias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote(String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mirror {
    pub remote: Remote,
    pub path: MirrorPath,
}

/// A release, as major, minor and patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u64, u64, u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    Path,
    Remote,
    Version,
}

impl MirrorPath {
    /// Resolves `input`, absolute or relative to `cwd`, without following symlinks.
    pub fn resolve(home: &str, cwd: &str, input: &str) -> Result<Self, Invalid> {
        if input.is_empty() || input.contains(char::is_control) {
            return Err(Invalid::Path);
        }
        let absolute = if input.starts_with('/') {
            input
        } else {
            &format!("{cwd}/{input}")
        };
        let dir = normalize(absolute);
        // Never the home directory itself: that would overwrite local dotfiles and SSH keys.
        match dir.strip_prefix(normalize(home).as_slice()) {
            Some(rel) if !rel.is_empty() => Ok(Self(rel.join("/"))),
            _ => Err(Invalid::Path),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for MirrorPath {
    type Err = Invalid;

    /// Parses a path that is already relative to the home directory.
    fn from_str(rel: &str) -> Result<Self, Invalid> {
        let path = Self::resolve("/", "/", rel)?;
        if path.0 == rel {
            Ok(path)
        } else {
            Err(Invalid::Path)
        }
    }
}

fn normalize(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts
}

impl Remote {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Remote {
    type Err = Invalid;

    fn from_str(remote: &str) -> Result<Self, Invalid> {
        // rsync would read a leading '-' as an option, and ':' or '/' as part of a path.
        let bad = |c: char| c.is_whitespace() || c.is_control() || c == ':' || c == '/';
        if remote.is_empty() || remote.starts_with('-') || remote.contains(bad) {
            return Err(Invalid::Remote);
        }
        Ok(Self(remote.to_owned()))
    }
}

impl FromStr for Version {
    type Err = Invalid;

    fn from_str(version: &str) -> Result<Self, Invalid> {
        let mut parts = version.split('.').map(|part| part.parse().ok());
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(major)), Some(Some(minor)), Some(Some(patch)), None) => {
                Ok(Self(major, minor, patch))
            }
            _ => Err(Invalid::Version),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl fmt::Display for MirrorPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "~/{}", self.0)
    }
}

impl fmt::Display for Remote {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Path => "PATH must be below the home directory",
            Self::Remote => "the remote must be an SSH destination such as user@host",
            Self::Version => "a version must look like 1.2.3",
        })
    }
}

impl std::error::Error for Invalid {}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn resolve(input: &str) -> Option<String> {
        MirrorPath::resolve("/home/me", "/home/me/repos", input)
            .ok()
            .map(|path| path.0)
    }

    #[test]
    fn paths_below_home_are_relative_to_it() {
        assert_eq!(resolve("app").as_deref(), Some("repos/app"));
        assert_eq!(resolve(".").as_deref(), Some("repos"));
        assert_eq!(resolve("../docs//x/./").as_deref(), Some("docs/x"));
        assert_eq!(resolve("/home/me/日本 語/").as_deref(), Some("日本 語"));
    }

    #[test]
    fn home_itself_and_paths_outside_it_are_rejected() {
        for input in [
            "",
            "..",
            "/",
            "/home/me",
            "/home/me/",
            "/home/me/a/..",
            "../../other",
            "/home/me2/app",
            "a\nb",
        ] {
            assert_eq!(resolve(input), None, "{input:?}");
        }
    }

    #[test]
    fn remotes_are_plain_ssh_destinations() {
        for ok in ["agent@host", "alias", "me@10.0.0.1"] {
            assert!(ok.parse::<Remote>().is_ok(), "{ok:?}");
        }
        for bad in ["", "-oProxyCommand=x", "host:dir", "a b", "./dir"] {
            assert!(bad.parse::<Remote>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn versions_are_ordered_by_number() {
        let version = |version: &str| version.parse::<Version>();
        assert!(version("0.10.0").unwrap() > version("0.9.9").unwrap());
        assert!(version("1.0.0").unwrap() > version("0.10.1").unwrap());
        for bad in ["", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.2.3-rc1"] {
            assert_eq!(version(bad), Err(Invalid::Version), "{bad:?}");
        }
    }

    proptest! {
        #[test]
        fn accepted_paths_stay_below_home(input in "/?((\\.|\\.\\.|home|me|a b|é|)/){0,8}(a|\\.\\.)?") {
            if let Ok(path) = MirrorPath::resolve("/home/me", "/home/me/repos", &input) {
                prop_assert!(!path.0.is_empty());
                prop_assert!(path.0.split('/').all(|part| !matches!(part, "" | "." | "..")));
                prop_assert_eq!(path.0.parse::<MirrorPath>(), Ok(path));
            }
        }
    }
}
