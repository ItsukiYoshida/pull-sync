use std::{fs, io, path::PathBuf, process::Command};

use pull_sync_application::Syncer;
use pull_sync_domain::{Mirror, MirrorPath};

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
    fn sync(&self, mirror: &Mirror, excluded: &[MirrorPath]) -> io::Result<()> {
        let rel = mirror.path.as_str();
        let dir = self.home.join(rel);
        // Only the parent: a wrong path must not leave an empty directory behind.
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let status = Command::new("rsync")
            .args(["-az", "--exclude", "node_modules", "-e", SSH])
            .args(excluded.iter().filter_map(|path| {
                let path = path.below(&mirror.path)?;
                Some(format!("--exclude=/{}", escape(path)))
            }))
            // The remote shell parses the path. Newer versions of rsync would escape it again,
            // and openrsync, macOS's, has no option to send it unparsed.
            .env("RSYNC_OLD_ARGS", "1")
            .arg(format!("{}:{}", mirror.remote, quote(&format!("{rel}/"))))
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

fn quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', r"'\''"))
}

/// Makes an exclude pattern match `path` literally. rsync takes a backslash for an escape only
/// in patterns that contain a wildcard.
fn escape(path: &str) -> String {
    if !path.contains(['*', '?', '[']) {
        return path.to_owned();
    }
    let mut pattern = String::with_capacity(path.len() + 4);
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclude_patterns_are_literal() {
        assert_eq!(escape("a b/c"), "a b/c");
        assert_eq!(escape(r"a\b"), r"a\b");
        assert_eq!(escape(r"a\b/[x]*?"), r"a\\b/\[x]\*\?");
    }
}
