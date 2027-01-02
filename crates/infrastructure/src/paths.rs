use std::{
    io,
    path::{Component, Path, PathBuf},
};

/// Resolves `input` to an absolute path without symlinks. Its end may not exist yet.
pub fn resolve(cwd: &Path, input: &str) -> io::Result<PathBuf> {
    let mut dir = PathBuf::new();
    for part in cwd.join(input).components() {
        if part == Component::ParentDir {
            dir.pop();
            continue;
        }
        dir.push(part);
        match dir.canonicalize() {
            Ok(real) => dir = real,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound && dir.symlink_metadata().is_err() => {}
            // Such as a dangling link, which rsync would replace with a directory.
            Err(error) => {
                let message = format!("{}: {error}", dir.display());
                return Err(io::Error::new(error.kind(), message));
            }
        }
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, os::unix::fs::symlink, process};

    #[test]
    fn links_are_followed_and_missing_ends_are_kept() {
        let root = env::temp_dir().join(format!("pull-sync-paths-{}", process::id()));
        fs::create_dir_all(root.join("real/sub")).unwrap();
        let root = root.canonicalize().unwrap();
        symlink("real/sub", root.join("link")).unwrap();
        symlink("nowhere", root.join("dangling")).unwrap();

        for (input, expected) in [
            ("real/sub", "real/sub"),
            ("link", "real/sub"),
            ("link/new/dir", "real/sub/new/dir"),
            // The parent of what the link points to, as the kernel sees it.
            ("link/../other", "real/other"),
            ("new/../real/./sub/", "real/sub"),
        ] {
            assert_eq!(
                resolve(&root, input).unwrap(),
                root.join(expected),
                "{input}"
            );
        }
        assert_eq!(resolve(Path::new("/"), "..").unwrap(), Path::new("/"));
        assert!(resolve(&root, "dangling").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
