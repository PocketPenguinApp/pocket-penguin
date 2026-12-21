//! Downloads and installs the Linux-side parts (`core::linux_parts`) at each start, after the
//! user has agreed on the welcome screen: the base part always, the Steam part with "Include
//! Steam". A part is fetched only when the installed one differs from what this app version
//! pins, and is checked against the pinned sha256 before anything is unpacked. A failed
//! download is logged and tried again at the next start; the desktop still starts without it.

use crate::core::config::Choices;
use crate::core::linux_parts::{self, LinuxPart};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;
use tar::Archive;
use xz2::read::XzDecoder;

/// Under the guest root: one file per installed part, holding its sha256.
const STAMP_DIR: &str = "etc/localdesktop/parts";
/// Unpacking area, on the guest's filesystem so moves are renames. Not the guest root, which is
/// read-only (0555) like Arch's.
const STAGING: &str = "opt/.localdesktop-part-new";

pub fn install(fs_root: &Path, choices: &Choices) {
    let parts = linux_parts::parse_lock(linux_parts::LOCK);
    for part in linux_parts::wanted(&parts, choices.answered, choices.steam) {
        let stamp = fs_root.join(STAMP_DIR).join(&part.name);
        if fs::read_to_string(&stamp).is_ok_and(|installed| installed.trim() == part.sha256) {
            continue;
        }
        match install_part(fs_root, &part) {
            Ok(()) => {
                let _ = fs::create_dir_all(fs_root.join(STAMP_DIR));
                match fs::write(&stamp, &part.sha256) {
                    Ok(()) => log::info!("Installed Linux part {} ({})", part.name, part.sha256),
                    Err(error) => log::error!("Linux part {}: stamp not written: {error}", part.name),
                }
            }
            Err(error) => log::error!("Linux part {} not installed: {error}", part.name),
        }
    }
}

/// The parts that would be downloaded, by name, without downloading anything: the same stamp check
/// `install` makes. The setup stage asks before it starts, so a start that has downloads ahead of
/// it can report progress instead of blocking the main thread in silence (see `setup_guest_overlay`).
pub fn pending(fs_root: &Path, choices: &Choices) -> Vec<String> {
    let parts = linux_parts::parse_lock(linux_parts::LOCK);
    linux_parts::wanted(&parts, choices.answered, choices.steam)
        .into_iter()
        .filter(|part| {
            let stamp = fs_root.join(STAMP_DIR).join(&part.name);
            !fs::read_to_string(&stamp).is_ok_and(|installed| installed.trim() == part.sha256)
        })
        .map(|part| part.name.clone())
        .collect()
}

fn install_part(fs_root: &Path, part: &LinuxPart) -> io::Result<()> {
    log::info!("Downloading Linux part {} from {}", part.name, part.url);
    let bytes = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
        .and_then(|client| client.get(&part.url).send())
        .and_then(|response| response.error_for_status())
        .and_then(|response| response.bytes())
        .map_err(io::Error::other)?;
    let sha256: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if sha256 != part.sha256 {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("checksum {sha256}, expected {}", part.sha256),
        ));
    }
    unpack(fs_root, &bytes)
}

/// Unpacks aside, then moves into place: each directory under /opt whole (Turnip's files must
/// match each other), everything else file by file with a rename, so a running program keeps
/// its old copy of a replaced library instead of seeing a half-written file.
fn unpack(fs_root: &Path, archive: &[u8]) -> io::Result<()> {
    let staging = fs_root.join(STAGING);
    let _ = fs::remove_dir_all(&staging);
    let mut tar = Archive::new(XzDecoder::new(archive));
    tar.set_preserve_permissions(true);
    tar.unpack(&staging)?;
    let opt = staging.join("opt");
    if opt.is_dir() {
        for entry in fs::read_dir(&opt)? {
            let name = entry?.file_name();
            swap_dir(&opt.join(&name), &fs_root.join("opt").join(&name))?;
        }
        fs::remove_dir_all(&opt)?;
    }
    move_files(&staging, fs_root)?;
    fs::remove_dir_all(&staging)
}

fn swap_dir(new: &Path, dest: &Path) -> io::Result<()> {
    let old = dest.with_file_name(format!(
        ".{}.localdesktop-old",
        dest.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = fs::remove_dir_all(&old);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if dest.exists() {
        fs::rename(dest, &old)?;
    }
    fs::rename(new, dest)?;
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

fn move_files(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&dest)?;
            move_files(&entry.path(), &dest)?;
        } else {
            fs::rename(entry.path(), &dest)?;
        }
    }
    Ok(())
}
