//! Tidying of the guest's files that the app does before PRoot starts.
//!
//! Dependency-free, so it can be tested on any PC (`rustc --edition 2021 --test guest_tidy.rs`).

use std::fs;
use std::io;
use std::path::Path;

/// The prefix of the files in which older builds of PRoot (`-0`/`--root-id` without the identity
/// mode of `patches/build-proot-android`) kept fake owners and modes, one next to each file.
const META_PREFIX: &str = ".proot-meta-file.";

/// Deletes every PRoot meta file under `root`. Today's PRoot neither reads nor writes them, nor
/// removes the one next to a file it deletes; left behind, they keep directories from being
/// removed (`Directory not empty`), which broke pacman's database on upgrade. Symlinks are not
/// followed. Unreadable directories are skipped. Returns how many files were deleted.
pub fn remove_proot_meta_files(root: &Path) -> usize {
    let mut removed = 0;
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if entry.file_name().to_string_lossy().starts_with(META_PREFIX)
                && fs::remove_file(entry.path()).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}

/// Removes the empty entries of pacman's installed-package database (`<DBPath>/local`). pacman
/// lists an entry by its directory alone, so an empty one (left by an upgrade that couldn't
/// remove it) is a second copy of the package without its `desc`, and every later transaction
/// fails with "duplicated database entry" and "invalid or corrupted package". An entry that
/// holds anything is kept. Returns the names removed.
pub fn remove_empty_pacman_entries(local_db: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(local_db) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|it| it.is_dir()) && fs::remove_dir(entry.path()).is_ok() {
            removed.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    removed.sort();
    removed
}

/// Empties `dir` without removing it, as a restart empties a Linux /tmp. Symlinks are removed,
/// not followed. Returns how many entries were removed; one that can't be removed is left.
pub fn empty_dir(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let result: io::Result<()> = match entry.file_type() {
            Ok(it) if it.is_dir() => fs::remove_dir_all(&path),
            _ => fs::remove_file(&path),
        };
        if result.is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("guest-tidy-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn meta_files_go_everything_else_stays() {
        let root = scratch("meta");
        fs::create_dir_all(root.join("usr/share/icons")).unwrap();
        fs::write(root.join("usr/share/icons/a.png"), "x").unwrap();
        fs::write(root.join("usr/share/icons/.proot-meta-file.a.png.meta"), "644\n0\n0\n").unwrap();
        fs::write(root.join(".proot-meta-file.usr.meta"), "755\n0\n0\n").unwrap();
        fs::write(root.join(".hidden"), "keep").unwrap();
        assert_eq!(remove_proot_meta_files(&root), 2);
        assert!(root.join("usr/share/icons/a.png").exists());
        assert!(root.join(".hidden").exists());
        assert!(!root.join("usr/share/icons/.proot-meta-file.a.png.meta").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn meta_sweep_does_not_follow_symlinks() {
        let root = scratch("meta-link");
        let outside = scratch("meta-outside");
        fs::write(outside.join(".proot-meta-file.x.meta"), "644\n0\n0\n").unwrap();
        symlink(&outside, root.join("link")).unwrap();
        assert_eq!(remove_proot_meta_files(&root), 0);
        assert!(outside.join(".proot-meta-file.x.meta").exists());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn only_empty_pacman_entries_are_removed() {
        let db = scratch("pacman");
        fs::create_dir_all(db.join("xz-5.8.4-1")).unwrap();
        fs::create_dir_all(db.join("xz-5.8.5-1")).unwrap();
        fs::write(db.join("xz-5.8.5-1/desc"), "%NAME%\nxz\n").unwrap();
        fs::create_dir_all(db.join("pango-1:1.58.2-1")).unwrap();
        fs::write(db.join("ALPM_DB_VERSION"), "9\n").unwrap();
        assert_eq!(
            remove_empty_pacman_entries(&db),
            vec!["pango-1:1.58.2-1".to_string(), "xz-5.8.4-1".to_string()]
        );
        assert!(db.join("xz-5.8.5-1/desc").exists());
        assert!(db.join("ALPM_DB_VERSION").exists());
        fs::remove_dir_all(&db).unwrap();
    }

    #[test]
    fn empty_dir_keeps_the_dir_and_what_links_point_to() {
        let tmp = scratch("tmp");
        let outside = scratch("tmp-outside");
        fs::write(outside.join("keep"), "x").unwrap();
        fs::create_dir_all(tmp.join(".X11-unix")).unwrap();
        fs::write(tmp.join(".X11-unix/X0"), "").unwrap();
        fs::write(tmp.join("u0-Shm_1"), "x").unwrap();
        symlink(&outside, tmp.join("link")).unwrap();
        assert_eq!(empty_dir(&tmp), 3);
        assert!(tmp.is_dir());
        assert_eq!(fs::read_dir(&tmp).unwrap().count(), 0);
        assert!(outside.join("keep").exists());
        fs::remove_dir_all(&tmp).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn missing_dirs_are_nothing_to_do() {
        let gone = std::env::temp_dir().join("guest-tidy-does-not-exist");
        assert_eq!(remove_proot_meta_files(&gone), 0);
        assert!(remove_empty_pacman_entries(&gone).is_empty());
        assert_eq!(empty_dir(&gone), 0);
    }
}
