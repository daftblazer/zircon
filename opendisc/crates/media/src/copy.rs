//! Copying folders onto or off removable media.

use std::io;
use std::path::{Path, PathBuf};

/// Copies the contents of `from` into `to` (created if missing), following symlinks: a link is
/// copied as the file or folder it points to. Media formats like exFAT can't hold symlinks, and a
/// core package's `libfoo.so.1 -> libfoo.so.1.2` must still be there after the copy. A broken
/// link or a link back to a folder being copied is an error, never skipped silently.
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let mut ancestors = vec![std::fs::canonicalize(from)?];
    std::fs::create_dir_all(to)?;
    copy_dir(from, to, &mut ancestors)
}

/// A disc's files are readable by everyone (`docs/disc-format.md`, "Layout of a game disc"):
/// a source with private modes (0700) would otherwise be unreadable to a player's other user.
fn readable_by_all(path: &Path, bits: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut p = std::fs::metadata(path)?.permissions();
    if p.mode() & bits != bits {
        p.set_mode(p.mode() | bits);
        std::fs::set_permissions(path, p)?;
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path, ancestors: &mut Vec<PathBuf>) -> io::Result<()> {
    for e in std::fs::read_dir(from)? {
        let src = e?.path();
        let target = to.join(src.file_name().expect("read_dir entry has a name"));
        // `metadata` follows symlinks.
        let meta = std::fs::metadata(&src)
            .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", src.display())))?;
        if meta.is_dir() {
            let real = std::fs::canonicalize(&src)?;
            if ancestors.contains(&real) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} links back to a folder being copied", src.display()),
                ));
            }
            std::fs::create_dir_all(&target)?;
            readable_by_all(&target, 0o555)?;
            ancestors.push(real);
            copy_dir(&src, &target, ancestors)?;
            ancestors.pop();
        } else if meta.is_file() {
            std::fs::copy(&src, &target)?;
            readable_by_all(&target, 0o444)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn follows_symlinks() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("pkg");
        std::fs::create_dir_all(src.join("lib/sub")).unwrap();
        std::fs::write(src.join("lib/libfoo.so.1.2"), "lib").unwrap();
        symlink("libfoo.so.1.2", src.join("lib/libfoo.so.1")).unwrap();
        std::fs::write(src.join("lib/sub/data"), "d").unwrap();
        symlink("lib/sub", src.join("data")).unwrap();
        let out = t.path().join("out");
        copy_tree(&src, &out).unwrap();
        let link = out.join("lib/libfoo.so.1");
        assert!(!link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(link).unwrap(), "lib");
        assert_eq!(std::fs::read_to_string(out.join("data/data")).unwrap(), "d");
    }

    #[test]
    fn broken_and_looping_links_are_errors() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("pkg");
        std::fs::create_dir_all(src.join("a")).unwrap();
        symlink("..", src.join("a/up")).unwrap();
        let err = copy_tree(&src, &t.path().join("o1")).unwrap_err();
        assert!(err.to_string().contains("links back"), "{err}");

        std::fs::remove_file(src.join("a/up")).unwrap();
        symlink("missing", src.join("a/gone")).unwrap();
        let err = copy_tree(&src, &t.path().join("o2")).unwrap_err();
        assert!(err.to_string().contains("gone"), "{err}");
    }
}
