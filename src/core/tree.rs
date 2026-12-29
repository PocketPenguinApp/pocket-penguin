//! Removing a guest tree, including the directories a distribution ships read-only.
//!
//! `fs::remove_dir_all` is not enough for a rootfs. A directory's own mode decides whether its
//! entries can be unlinked, and distributions ship directories without write permission —
//! Fedora's `etc/pki/ca-trust/extracted/pem/directory-hash` is `0555`, and there are sixteen more
//! like it in its base image. Owning the files does not help: the kernel checks the directory's
//! write bit, so the removal fails with `EACCES` part way through and leaves the tree behind.
//!
//! That was not academic. A half-extracted Fedora rootfs could not be cleaned up, so the extract
//! that followed hit `EEXIST` on the first symlink inside such a directory and the retry loop ran
//! the same failure 197 times. The destructive switch would have failed the same way, which is
//! worse: a rootfs the user asked to delete would stay on the phone with its directory renamed.
//!
//! Symlinks are removed, never followed. PRoot stores the rootfs with `--link2symlink`, so a guest
//! tree is full of links whose targets are elsewhere in the same tree, and following them during a
//! delete would walk out of the directory being removed.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Remove `path` and everything under it, making directories writable as needed.
///
/// Returns `Ok(())` when the path is already gone, so callers can use it to make sure something is
/// absent rather than to assert it was there.
pub fn remove_tree(path: &Path) -> io::Result<()> {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Ok(()); // Already absent.
    };

    if !metadata.is_dir() {
        // A file or a symlink: unlink it, never follow it.
        return fs::remove_file(path);
    }

    // Make sure this directory's entries can be unlinked before reading it.
    permit_writes(path, metadata.permissions().mode());

    for entry in fs::read_dir(path)? {
        remove_tree(&entry?.path())?;
    }

    fs::remove_dir(path)
}

/// Add the owner's `rwx` bits when they are missing. Ignores failure: an unreadable directory is
/// reported by the `read_dir` that follows, with a path in the error, which is the better message.
fn permit_writes(path: &Path, mode: u32) {
    const OWNER_RWX: u32 = 0o700;
    if mode & OWNER_RWX == OWNER_RWX {
        return;
    }
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | OWNER_RWX));
}

/// Give the owner `rwx` on every directory in the tree, reporting how many had to be changed.
///
/// The app manages the guest from the host side: it writes Firefox's profile, the bwrap shim, the
/// session launchers and the whole overlay into the rootfs with ordinary file calls, as the uid
/// that owns them. Owning a directory is not enough — the kernel checks its write bit — and
/// distributions ship directories without one. Fedora's base image has sixteen, including `/root`
/// and `/usr/bin`, which is exactly where those stages write. Arch's image has none, so this never
/// came up before a second distribution existed.
///
/// Inside PRoot the guest believes it is root and its own tools are unaffected by this. Only
/// symlinks are skipped, never followed, for the reason given above.
pub fn permit_owner_writes(path: &Path) -> io::Result<usize> {
    let mut changed = 0;
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return Ok(0); // Absent: nothing to relax.
    };
    if !metadata.is_dir() {
        return Ok(0);
    }

    const OWNER_RWX: u32 = 0o700;
    let mode = metadata.permissions().mode();
    if mode & OWNER_RWX != OWNER_RWX {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | OWNER_RWX))?;
        changed += 1;
    }

    for entry in fs::read_dir(path)? {
        changed += permit_owner_writes(&entry?.path())?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;

    /// A unique scratch directory. The tests run on the host, where `TMPDIR` is set.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pp-tree-{}-{}", name, std::process::id()));
        let _ = remove_tree(&dir);
        fs::create_dir_all(&dir).expect("the scratch directory must be creatable");
        dir
    }

    #[test]
    fn an_absent_path_is_not_an_error() {
        let dir = scratch("absent");
        let missing = dir.join("never-existed");
        assert!(remove_tree(&missing).is_ok());
        let _ = remove_tree(&dir);
    }

    /// The failure that cost 197 extract attempts: a `0555` directory with entries inside it.
    #[test]
    fn a_read_only_directory_is_still_removed() {
        let dir = scratch("read-only");
        let locked = dir.join("directory-hash");
        fs::create_dir_all(&locked).expect("the directory must be creatable");
        File::create(locked.join("002c0b4f.0")).expect("the file must be creatable");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555))
            .expect("the mode must be settable");

        // The standard library gives up here, which is the whole reason this module exists.
        assert!(fs::remove_dir_all(&locked).is_err());

        remove_tree(&locked).expect("a read-only directory must still be removed");
        assert!(!locked.exists());
        let _ = remove_tree(&dir);
    }

    /// Nested read-only directories, the shape a rootfs actually has.
    #[test]
    fn nested_read_only_directories_are_removed() {
        let dir = scratch("nested");
        let deep = dir.join("usr/lib/games");
        fs::create_dir_all(&deep).expect("the directories must be creatable");
        File::create(deep.join("file")).expect("the file must be creatable");
        for level in ["usr/lib/games", "usr/lib", "usr"] {
            fs::set_permissions(dir.join(level), fs::Permissions::from_mode(0o555))
                .expect("the mode must be settable");
        }

        remove_tree(&dir.join("usr")).expect("nested read-only directories must be removed");
        assert!(!dir.join("usr").exists());
        let _ = remove_tree(&dir);
    }

    /// A symlink is unlinked, and what it points at is left alone — PRoot's `link2symlink` store
    /// means a guest tree is full of links into itself.
    #[test]
    fn symlinks_are_removed_but_never_followed() {
        let dir = scratch("symlinks");
        let keep = dir.join("keep");
        fs::create_dir_all(&keep).expect("the directory must be creatable");
        let target = keep.join("target");
        File::create(&target).expect("the file must be creatable");

        let doomed = dir.join("doomed");
        fs::create_dir_all(&doomed).expect("the directory must be creatable");
        std::os::unix::fs::symlink(&target, doomed.join("link"))
            .expect("the symlink must be creatable");
        std::os::unix::fs::symlink(&keep, doomed.join("dir-link"))
            .expect("the symlink must be creatable");

        remove_tree(&doomed).expect("a tree of symlinks must be removable");

        assert!(!doomed.exists(), "the tree must be gone");
        assert!(target.exists(), "a symlink's target must survive");
        assert!(keep.exists(), "a linked directory must survive");
        let _ = remove_tree(&dir);
    }

    /// The failure that panicked the Firefox stage on the first Fedora start.
    #[test]
    fn owner_writes_are_restored_through_a_tree() {
        let dir = scratch("permit");
        let root_home = dir.join("root");
        let usr_bin = dir.join("usr/bin");
        fs::create_dir_all(&root_home).expect("the directory must be creatable");
        fs::create_dir_all(&usr_bin).expect("the directory must be creatable");
        for locked in [&root_home, &usr_bin] {
            fs::set_permissions(locked, fs::Permissions::from_mode(0o555))
                .expect("the mode must be settable");
        }
        assert!(
            fs::create_dir(root_home.join(".mozilla")).is_err(),
            "the test must start from the failure being fixed"
        );

        let changed = permit_owner_writes(&dir).expect("the tree must be walkable");
        assert!(changed >= 2, "both locked directories must be counted: {changed}");

        fs::create_dir(root_home.join(".mozilla")).expect("the profile directory must be creatable");
        File::create(usr_bin.join("startxfce4-localdesktop")).expect("the shim must be creatable");
        let _ = remove_tree(&dir);
    }

    /// Already-writable trees are left alone, so the count means what it says.
    #[test]
    fn a_writable_tree_is_not_changed() {
        let dir = scratch("already-writable");
        fs::create_dir_all(dir.join("usr/local/bin")).expect("the directories must be creatable");
        File::create(dir.join("usr/local/bin/tool")).expect("the file must be creatable");
        assert_eq!(
            permit_owner_writes(&dir).expect("the tree must be walkable"),
            0
        );
        let _ = remove_tree(&dir);
    }

    /// Removing a file directly, so callers can use one function for both.
    #[test]
    fn a_file_is_removed() {
        let dir = scratch("file");
        let file = dir.join("archive.tar.xz");
        File::create(&file).expect("the file must be creatable");
        remove_tree(&file).expect("a file must be removable");
        assert!(!file.exists());
        let _ = remove_tree(&dir);
    }
}
