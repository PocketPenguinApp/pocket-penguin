//! The one place that knows pacman from apt from dnf from apk.
//!
//! Every distribution Pocket Penguin can install needs the same five things asked of its package
//! manager — install these packages, are these packages installed, upgrade everything, refresh the
//! package lists, and is a transaction running right now — so those five are what a [`PackageKind`]
//! answers. Nothing else in the app may name a package manager.
//!
//! The commands are shell, because that is what [`crate::android::proot::process`] runs inside the
//! guest, and they are deliberately non-interactive: there is no terminal on the other end during
//! setup, only a progress page reading stdout line by line (hence `stdbuf -oL`).
//!
//! Unit-tested on a PC with `scripts/test-core`; this module must stay free of Android, of `std::fs`
//! and of anything that isn't pure string work, so those tests need no device.

/// A guest's package manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    /// Arch Linux ARM, Manjaro, Artix.
    Pacman,
    /// Debian, Ubuntu and anything built on them.
    Apt,
    /// Fedora, Rocky.
    Dnf,
    /// Alpine, and therefore Nura.
    Apk,
}

/// Characters a package name may contain. Names come from this crate's own tables, never from the
/// user or the network, and every command below joins them with spaces for a shell, so anything
/// outside this set would be a quoting bug waiting to happen. [`PackageKind::valid_name`] is
/// asserted over the whole registry by its tests.
const NAME_CHARS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.+-_";

impl PackageKind {
    /// The id used in the platform registry and in `/etc/localdesktop/platform`.
    pub fn id(self) -> &'static str {
        match self {
            Self::Pacman => "pacman",
            Self::Apt => "apt",
            Self::Dnf => "dnf",
            Self::Apk => "apk",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "pacman" => Some(Self::Pacman),
            "apt" => Some(Self::Apt),
            "dnf" => Some(Self::Dnf),
            "apk" => Some(Self::Apk),
            _ => None,
        }
    }

    /// Whether a package name is safe to put in a shell command unquoted.
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty() && name.chars().all(|c| NAME_CHARS.contains(c))
    }

    /// Install `packages`, without asking anything, printing progress line by line.
    ///
    /// Each manager also refreshes its package lists here, because a first install on a rootfs
    /// that was built weeks ago otherwise resolves against versions the mirrors have dropped.
    pub fn install(self, packages: &[&str]) -> String {
        let list = join(packages);
        match self {
            // -Syu rather than -S: Arch does not support partial upgrades, so installing against
            // an out-of-date local database is how you get an unbootable mix of libraries.
            Self::Pacman => {
                format!("stdbuf -oL pacman -Syu --needed --noconfirm --noprogressbar {list}")
            }
            Self::Apt => format!(
                "export DEBIAN_FRONTEND=noninteractive; apt-get update && \
                 stdbuf -oL apt-get install -y --no-install-recommends {list}"
            ),
            Self::Dnf => format!("stdbuf -oL dnf install -y --setopt=install_weak_deps=False {list}"),
            Self::Apk => format!("apk update && stdbuf -oL apk add --no-interactive {list}"),
        }
    }

    /// Succeeds only if every one of `packages` is installed. Used to decide whether the install
    /// stage has anything left to do, so it must be quiet and cheap.
    pub fn check(self, packages: &[&str]) -> String {
        let query = |package: &str| match self {
            Self::Pacman => format!("pacman -Q {package}"),
            Self::Apt => format!("dpkg-query -s {package} >/dev/null 2>&1"),
            Self::Dnf => format!("rpm -q {package} >/dev/null 2>&1"),
            Self::Apk => format!("apk info -e {package} >/dev/null 2>&1"),
        };
        packages.iter().map(|package| query(package)).collect::<Vec<_>>().join(" && ")
    }

    /// Bring every installed package up to date.
    pub fn upgrade(self) -> String {
        match self {
            Self::Pacman => "pacman -Syu --noconfirm --noprogressbar".to_string(),
            Self::Apt => "export DEBIAN_FRONTEND=noninteractive; apt-get update && \
                          apt-get -y full-upgrade"
                .to_string(),
            Self::Dnf => "dnf -y upgrade".to_string(),
            Self::Apk => "apk update && apk upgrade --no-interactive --available".to_string(),
        }
    }

    /// Refresh the package lists only, changing nothing that is installed. `localdesktop-update
    /// check` needs this against a scratch copy of the databases, so it can count what is waiting
    /// without leaving the system half-updated.
    pub fn refresh(self) -> String {
        match self {
            Self::Pacman => "pacman -Sy".to_string(),
            Self::Apt => "apt-get update".to_string(),
            Self::Dnf => "dnf -q makecache".to_string(),
            Self::Apk => "apk update".to_string(),
        }
    }

    /// The lock file that exists while a transaction is running, as a path under the guest root
    /// (no leading slash, so it can be joined onto a rootfs path).
    ///
    /// `core::sleep` uses it to keep the guest awake through an update, and the setup stage that
    /// clears a stale one before retrying an install.
    pub fn busy_lock(self) -> &'static str {
        match self {
            Self::Pacman => "var/lib/pacman/db.lck",
            Self::Apt => "var/lib/dpkg/lock-frontend",
            // dnf takes the RPM transaction lock for the part that must not be interrupted.
            Self::Dnf => "var/lib/rpm/.rpm.lock",
            Self::Apk => "lib/apk/db/lock",
        }
    }

    /// Whether a stale lock file can simply be deleted before retrying.
    ///
    /// pacman leaves `db.lck` behind when it is killed — which Android does to the whole app
    /// regularly — and deleting it is the documented recovery. dpkg's and rpm's locks are held by
    /// `flock`, so the file's presence means a live holder and removing it fixes nothing.
    pub fn stale_lock_is_removable(self) -> bool {
        matches!(self, Self::Pacman | Self::Apk)
    }
}

fn join(packages: &[&str]) -> String {
    packages.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [PackageKind; 4] =
        [PackageKind::Pacman, PackageKind::Apt, PackageKind::Dnf, PackageKind::Apk];

    #[test]
    fn ids_round_trip() {
        for kind in ALL {
            assert_eq!(PackageKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(PackageKind::from_id("portage"), None);
        assert_eq!(PackageKind::from_id(""), None);
    }

    /// The exact command Pocket Penguin has always run, so the registry can replace
    /// `config::default_install` without changing a byte of what reaches the guest.
    #[test]
    fn pacman_install_matches_the_shipped_command() {
        let packages = [
            "noto-fonts",
            "noto-fonts-cjk",
            "python-gobject",
            "xfce4",
            "labwc",
            "wlr-randr",
            "xorg-xwayland",
            "xdg-desktop-portal",
            "xdg-desktop-portal-gtk",
            "squeekboard",
            "firefox",
            "evince",
            "pipewire",
            "pipewire-audio",
            "pipewire-alsa",
            "wl-clipboard",
        ];
        assert_eq!(
            PackageKind::Pacman.install(&packages),
            "stdbuf -oL pacman -Syu --needed --noconfirm --noprogressbar noto-fonts \
             noto-fonts-cjk python-gobject xfce4 labwc wlr-randr xorg-xwayland \
             xdg-desktop-portal xdg-desktop-portal-gtk squeekboard firefox evince pipewire \
             pipewire-audio pipewire-alsa wl-clipboard"
        );
    }

    #[test]
    fn pacman_check_matches_the_shipped_command() {
        assert_eq!(
            PackageKind::Pacman.check(&["noto-fonts", "xfce4-session"]),
            "pacman -Q noto-fonts && pacman -Q xfce4-session"
        );
    }

    #[test]
    fn every_command_is_non_interactive() {
        for kind in ALL {
            let install = kind.install(&["a"]);
            let upgrade = kind.upgrade();
            for command in [&install, &upgrade] {
                let assumes_yes = command.contains("--noconfirm")
                    || command.contains(" -y ")
                    || command.ends_with(" -y")
                    || command.contains("--no-interactive");
                assert!(assumes_yes, "{kind:?} may stop and ask: {command}");
            }
        }
    }

    /// A check must be silent and must fail as a whole if any package is missing.
    #[test]
    fn check_is_an_and_chain() {
        for kind in ALL {
            let check = kind.check(&["a", "b", "c"]);
            assert_eq!(check.matches(" && ").count(), 2, "{kind:?}: {check}");
        }
        assert_eq!(PackageKind::Apt.check(&[]), "");
    }

    #[test]
    fn lock_paths_are_relative_to_the_guest_root() {
        for kind in ALL {
            let lock = kind.busy_lock();
            assert!(!lock.starts_with('/'), "{kind:?}: {lock}");
            assert!(lock.contains('/'), "{kind:?}: {lock}");
        }
    }

    #[test]
    fn package_names_are_shell_safe() {
        assert!(PackageKind::valid_name("xdg-desktop-portal-gtk"));
        assert!(PackageKind::valid_name("qt6-wayland"));
        assert!(PackageKind::valid_name("g++"));
        assert!(!PackageKind::valid_name(""));
        assert!(!PackageKind::valid_name("a b"));
        assert!(!PackageKind::valid_name("a;rm -rf /"));
        assert!(!PackageKind::valid_name("$(id)"));
        assert!(!PackageKind::valid_name("a*"));
    }
}
