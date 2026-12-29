//! Which distribution and which desktop Pocket Penguin installs, and what that pair is called.
//!
//! Design and the reasoning behind it: `docs/platforms.md`. In short, a **platform** is a
//! [`Base`] (the root filesystem and its package manager) plus a [`Session`] (the desktop),
//! and a [`PackageSet`] says what that pair needs installed. Everything the app does with a
//! distribution is read from these tables, so adding one is a table entry plus whatever
//! distribution-shaped stages it needs in `android::proot::distro`, never a new `if` in the
//! middle of setup.
//!
//! This module is **pure data and string work on purpose**: no Android, no filesystem, no
//! network, so `scripts/test-core` can check the whole registry on a PC in a second. The paths
//! it names are guest paths; resolving them against a rootfs is the caller's job.
//!
//! Phase 1 (`docs/platforms.md` §9) registers exactly what Pocket Penguin shipped before this
//! existed — Arch Linux ARM with Xfce or Plasma Mobile — and nothing else. The tests assert that
//! the commands it renders are byte for byte the ones `core::config` has always used, which is
//! what makes the refactor provable rather than hopeful.

use crate::core::packages::PackageKind;

/// Which C library a base is built against, and therefore which build of our own Linux-side
/// programs (Turnip, the shims, the keyboard bridge) applies to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Libc {
    Glibc,
    Musl,
}

impl Libc {
    pub fn id(self) -> &'static str {
        match self {
            Self::Glibc => "glibc",
            Self::Musl => "musl",
        }
    }
}

/// How a session reaches the screen, which decides whether it can work at all under PRoot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hosting {
    /// A nested Wayland compositor, a plain client of ours: KWin, gamescope. Proven.
    Nested,
    /// An X11 or wlroots-hosted desktop inside labwc: Xfce, and later MATE or Cinnamon.
    LabwcHosted,
    /// Wants a seat and a login session (systemd-logind): GNOME, COSMIC. Unproven under PRoot —
    /// nothing may be registered with this until the spike in `docs/platforms.md` §2 says so.
    NeedsSeat,
}

/// What a base can offer beyond a desktop. A capability that is false must be shown as
/// unavailable with its reason, never silently accepted and then quietly skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Valve's Steam client and x86 games through FEX. Needs our gamescope package, which exists
    /// as a pacman package only (`guest/pkgbuilds/gamescope`).
    pub steam: bool,
    /// Keeping the guest up to date from inside the app (`localdesktop-update`: the daily check,
    /// the notification, the progress bar, the holds). That script is pacman throughout — the
    /// scratch-database check, the `-Qu` parsing and the output the bar is driven from have no dnf
    /// or apt equivalent yet — so on another base it does nothing, and the settings must say so
    /// rather than offer an update that would quietly fail.
    pub guest_updates: bool,
}

/// A root filesystem: where it comes from, and how packages are managed inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base {
    /// Short id, used in `files/platform`, in part names and in the settings.
    pub id: &'static str,
    /// What the distribution calls itself.
    pub name: &'static str,
    /// Where the rootfs archive lives. Pinned per app version.
    pub rootfs_url: &'static str,
    /// The archive's sha256, or empty where there is none to check against yet.
    ///
    /// Arch's is empty because the app has never checked it: the download is retried until it
    /// extracts, which catches corruption but not substitution. Every base added from now on
    /// pins a checksum, and Arch's is a follow-up (`docs/platforms.md` §9, Phase 2).
    pub rootfs_sha256: &'static str,
    /// What the downloaded archive is called under the app's files directory while it is being
    /// fetched. Arch's name is historical and kept: a user part-way through a download keeps it
    /// across this change instead of fetching half a gigabyte again.
    pub rootfs_archive_file: &'static str,
    /// The single directory the archive unpacks to, which is then renamed to the guest root. A
    /// base whose archive has no such directory needs the extract stage taught about it.
    pub rootfs_top_dir: &'static str,
    /// Where the rootfs lives under the app's files directory.
    ///
    /// Arch's is the bare `arch`, not `roots/arch`, and must stay that way forever: PRoot bakes
    /// absolute host paths into the filesystem it manages (`link2symlink`), so moving an
    /// installed rootfs means relinking every symlink in it (`scripts/device/ld-move-install`).
    pub root_dir: &'static str,
    pub libc: Libc,
    pub packages: PackageKind,
    pub capabilities: Capabilities,
}

/// How a session's environment is assembled. Two shapes, because the two sessions we ship differ:
/// the Xfce session is started by the app with the environment on the command line, while the
/// Plasma Mobile script exports its own (it needs far more than a line's worth).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launch {
    /// The app exports the shared environment, names the desktop, and runs the command.
    WithEnvironment {
        /// `XDG_CURRENT_DESKTOP`.
        desktop: &'static str,
        command: &'static str,
    },
    /// The command sets up its own environment; the app just runs it.
    SelfContained { command: &'static str },
}

/// What a session needs from the phone's hardware.
///
/// Sits beside `AppliesTo`, which answers a different question — which *guests* a managed file or
/// setup stage applies to. This one answers which *phones* a desktop can draw on.
///
/// Packages and a launch command are not enough to know whether a desktop can run here. Plasma
/// Mobile needs accelerated compositing: with no usable GPU, KWin starts, accepts clients on its own
/// socket, logs "The used windowing system requires compositing" and then presents nothing at all —
/// no crash, no exit, no error, forever (2026-12-28, an Adreno generation Turnip refuses). Xfce on
/// the same phone, software-rendered through labwc and pixman, draws a full desktop. That
/// difference is a property of the session, so the session is where it is recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Needs {
    pub gpu: GpuNeed,
}

/// Whether a session can draw without a working GPU driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuNeed {
    /// Runs on software rendering. Slow, but it draws.
    Optional,
    /// Needs a GPU driver that accepts this device. Without one the session is not merely slow —
    /// it shows nothing, which is indistinguishable from a hang to the person holding the phone.
    ///
    /// Plasma Mobile is the case that proved this, and it is structural rather than a matter of
    /// configuration. KWin 6 nested in another Wayland compositor allocates through a DRM device:
    /// with no usable driver it reports `DRM_IOCTL_MODE_CREATE_DUMB failed: Inappropriate ioctl for
    /// device`, then "Could not find a suitable render format", then "Failed to find a working
    /// output layer configuration". Its CPU path (QPainter) is not supported by the nested backend
    /// at all — `KWIN_COMPOSE=Q` is answered with "Configured compositor not supported by Platform"
    /// — so there is nothing to fall back to inside KWin. Five combinations were tried on a phone
    /// whose GPU Mesa has no entry for (QPainter; QPainter + llvmpipe; OpenGL + llvmpipe; plus the
    /// KGSL shims; plus `KWIN_COMPOSE=O2` with `KWIN_RENDER_NODES`): every one ended in a black
    /// screen with every process alive (2026-12-28). Xfce on the same phone draws through labwc and
    /// pixman into wl_shm buffers, which needs no DRM device at all.
    Accelerated,
}

/// What the phone can actually offer, as decided by probing rather than inference.
///
/// A library resolving says nothing about a driver working, and a driver loading says nothing about
/// it accepting the GPU: both have preceded a dark screen here. The only trustworthy source is the
/// driver's own answer, so this is built from a probe and cached, never guessed from device names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceCapabilities {
    /// A GPU driver accepted this device and reported a usable Vulkan device.
    pub gpu: bool,
}

impl DeviceCapabilities {
    /// What to assume before a probe has run. Optimistic on purpose: a session that needs a GPU is
    /// still offered on an unprobed phone, because refusing one that would have worked is the worse
    /// mistake, and the probe runs before the session starts.
    pub const fn unknown() -> Self {
        Self { gpu: true }
    }
}

/// A desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub id: &'static str,
    pub name: &'static str,
    pub hosting: Hosting,
    /// The default for `input.native_touch`: touches arrive as touches for touch-first shells,
    /// and as a mouse pointer for desktops that expect one.
    pub native_touch: bool,
    /// The argument `localdesktop-appearance` takes for this session.
    pub appearance: &'static str,
    pub launch: Launch,
    /// Roughly how many processes the session runs, for the child-process-limit warning: Android
    /// kills the lot above its cap (see `ChildProcessLimit`). A hint for wording, not a promise.
    pub heavy: bool,
    /// What this session needs from the phone. See `Needs`.
    pub needs: Needs,
}

impl Session {
    /// Whether this session can draw on a phone with these capabilities.
    ///
    /// Note what this is *not*: a prediction of whether the session will be fast or pleasant. It
    /// answers only "will anything appear on the screen", because that is the difference between a
    /// desktop and a black rectangle.
    pub fn runs_on(&self, device: DeviceCapabilities) -> bool {
        match self.needs.gpu {
            GpuNeed::Optional => true,
            GpuNeed::Accelerated => device.gpu,
        }
    }
}

/// What one (base, session) pair needs installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageSet {
    pub base: &'static str,
    pub session: &'static str,
    /// Everything to install.
    pub install: &'static [&'static str],
    /// What must be present for the pair to count as installed already. A subset of `install`
    /// expanded to the binaries that actually matter: group packages (`xfce4`) are not reported
    /// as installed by a query, so the group's members are listed instead.
    pub check: &'static [&'static str],
    /// Names in `install` that are **groups**, not packages, so `check` may name their members
    /// instead. pacman has these (`xfce4` pulls in xfce4-session, xfce4-panel and the rest);
    /// Fedora's equivalent would be `@groups`, which these sets do not use.
    pub groups: &'static [&'static str],
    /// Another session on the same base whose packages this one needs as well.
    ///
    /// Not a convenience: `startplasmamobile-localdesktop` retries through a bare `labwc` if KWin
    /// dies within 30 seconds and then falls back to `startxfce4-localdesktop`, so a Plasma Mobile
    /// install without Xfce has nothing to fall back to and a failed compositor becomes a dead
    /// session. On the phone this was satisfied by accident — Xfce was installed first and Plasma
    /// Mobile layered on top — which no fresh install reproduces.
    pub builds_on: Option<&'static str>,
}

/// What a pair is called where the two have a name of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The name to show, e.g. "Kubuntu".
    pub label: String,
    /// Which of the icons the APK ships (see `docs/platforms.md` §7). `tux` is Pocket Penguin's
    /// own, and stays the default.
    pub icon: &'static str,
    /// True where `label` is a name the distribution itself uses for this pair, false where we
    /// built it from the two names. Only a real edition name should be offered as an identity.
    pub official: bool,
}

/// A resolved platform: what the rest of the app consumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub base: &'static Base,
    pub session: &'static Session,
    pub packages: &'static PackageSet,
}

// ---------------------------------------------------------------------------------------------
// The registry. Phase 1: exactly what shipped before, nothing more.
// ---------------------------------------------------------------------------------------------

const ARCH: Base = Base {
    id: "arch",
    name: "Arch Linux ARM",
    // The archive proot-distro publishes; the same release carries alpine, debian, fedora and
    // ubuntu aarch64 rootfs archives, which is what makes the other bases reachable at all.
    rootfs_url: "https://github.com/termux/proot-distro/releases/download/v4.29.0/archlinux-aarch64-pd-v4.29.0.tar.xz",
    rootfs_sha256: "",
    // Both names are what the app has always used on disk, kept so a user part-way through a
    // download or an extract is not made to start again by this refactor.
    rootfs_archive_file: "archlinux-fs.tar.xz",
    rootfs_top_dir: "archlinux-aarch64",
    root_dir: "arch",
    libc: Libc::Glibc,
    packages: PackageKind::Pacman,
    capabilities: Capabilities { steam: true, guest_updates: true },
};

static BASES: &[Base] = &[ARCH, FEDORA];

/// Fedora, the second base (`docs/platforms.md` §9, Phase 2).
///
/// Chosen over Ubuntu on evidence, 2026-12-22: Ubuntu 24.04 ships `firefox` and
/// `chromium-browser` as **snap shims** (`Pre-Depends: snapd`), and snapd cannot run under PRoot,
/// so an Ubuntu desktop would have no browser from the archive; Ubuntu also has no `squeekboard`,
/// the on-screen keyboard the sessions use. Fedora packages both, and its SPIRV-Tools provides the
/// unversioned sonames the shipped Turnip driver asks for.
///
/// The URL and checksum are proot-distro v4.29.0's own pin for aarch64, which points at the
/// v4.27.0 release asset; the archive unpacks into `fedora-aarch64/`, read from the file itself.
const FEDORA: Base = Base {
    id: "fedora",
    name: "Fedora",
    rootfs_url: "https://github.com/termux/proot-distro/releases/download/v4.27.0/fedora-aarch64-pd-v4.27.0.tar.xz",
    rootfs_sha256: "55409069cbe314cb8e42f9509a89eb865b81a2010be88aa1ead27db29dbf03ee",
    rootfs_archive_file: "fedora-rootfs.tar.xz",
    rootfs_top_dir: "fedora-aarch64",
    root_dir: "roots/fedora",
    libc: Libc::Glibc,
    packages: PackageKind::Dnf,
    // Steam needs our gamescope, which exists only as a pacman package (guest/pkgbuilds), and
    // localdesktop-update is pacman throughout: both are honest "not yet", not "never".
    capabilities: Capabilities { steam: false, guest_updates: false },
};

const XFCE: Session = Session {
    id: "xfce",
    name: "Xfce",
    hosting: Hosting::LabwcHosted,
    native_touch: false,
    appearance: "xfce",
    launch: Launch::WithEnvironment {
        desktop: "XFCE",
        command: "/usr/local/bin/startxfce4-localdesktop",
    },
    heavy: false,
    // labwc renders through pixman when there is no GPU, and draws a full desktop that way: this is
    // the foundation every other session falls back to, so it must never require one.
    needs: Needs {
        gpu: GpuNeed::Optional,
    },
};

const PLASMA_MOBILE: Session = Session {
    id: "plasma-mobile",
    name: "KDE Plasma Mobile",
    hosting: Hosting::Nested,
    native_touch: true,
    appearance: "plasma",
    // The script exports a page of environment of its own (Qt, Plasma, GPU, menu prefix), so the
    // app adds nothing: see guest/managed/usr/local/bin/startplasmamobile-localdesktop.
    launch: Launch::SelfContained {
        command: "/usr/local/bin/startplasmamobile-localdesktop",
    },
    heavy: true,
    // KWin without a GPU driver that accepts the device does not fail — it runs, takes clients, and
    // presents nothing at all, which looks exactly like a hang. Verified both ways on one phone:
    // black under KWin with a live Qt client inside it, a full desktop under Xfce minutes later.
    needs: Needs {
        gpu: GpuNeed::Accelerated,
    },
};

static SESSIONS: &[Session] = &[XFCE, PLASMA_MOBILE];

/// Xfce's packages: the list the app has installed since before any of this existed.
static ARCH_XFCE: PackageSet = PackageSet {
    base: "arch",
    session: "xfce",
    install: &[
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
    ],
    groups: &["xfce4"],
    // `xfce4` is a group, which a query never reports as installed, so its members stand in.
    check: &[
        "noto-fonts",
        "xfce4-session",
        "xfce4-panel",
        "xfce4-settings",
        "xfce4-terminal",
        "thunar",
        "xfdesktop",
        "xfconf",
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
    ],
    // The foundation: Xfce is what everything else falls back to.
    builds_on: None,
};

/// Plasma Mobile's packages, from `localdesktop-install-plasma-mobile`, which this replaces.
///
/// A name that leaves the repositories breaks only *fresh* installs: an existing one answers the
/// check and never runs the install, so the list can rot unnoticed for months. `index-fm` (Maui's
/// file browser) was dropped from Arch entirely — no replacement under another name — and took the
/// first install on a new phone down with `target not found: index-fm` after ten attempts
/// (2026-12-28). `scripts/device/check-packages` checks every name in this file against a guest's
/// own repositories; run it before trusting a set.
/// `pipewire-pulse` is here because the app runs its own PipeWire and holds the guest's, and a
/// held package is never pulled in as a dependency (plasma-pa needs it).
static ARCH_PLASMA_MOBILE: PackageSet = PackageSet {
    base: "arch",
    session: "plasma-mobile",
    install: &[
        "plasma-mobile",
        "plasma-nano",
        "plasma-settings",
        "plasma-keyboard",
        "plasma-integration",
        "breeze",
        "breeze-gtk",
        "breeze-icons",
        "qqc2-breeze-style",
        "kde-gtk-config",
        "qt6-wayland",
        "qt6ct",
        "angelfish",
        "kasts",
        "kclock",
        "koko",
        "kweather",
        "qmlkonsole",
        "noto-fonts-emoji",
        "noto-fonts-cjk",
        "vulkan-icd-loader",
        "vulkan-tools",
        "mesa-utils",
        "python-gobject",
        "pipewire-pulse",
    ],
    groups: &[],
    check: &["plasma-mobile", "plasma-nano", "plasma-settings", "breeze", "qt6-wayland"],
    // KWin dying must land on labwc and then Xfce, not on nothing.
    builds_on: Some("xfce"),
};

static PACKAGE_SETS: &[&PackageSet] = &[&ARCH_XFCE, &ARCH_PLASMA_MOBILE, &FEDORA_XFCE, &FEDORA_PLASMA_MOBILE];

/// Fedora with Xfce. Every name here was checked against Fedora 41's repositories on 2026-12-22;
/// none is a guess, because a wrong name fails minutes into a install on a phone.
///
/// The Vulkan and SPIRV packages are not decoration: the shipped Turnip driver links 24 sonames,
/// and `libdisplay-info.so.3` is **not** among what Fedora provides (it has `.so.2`). The guest's
/// `localdesktop-gpu-env.sh` links a compatible soname into `/opt/turnip-kgsl/lib/compat` and falls
/// back to software rendering if it cannot, but that is a stopgap for a rename, not for an ABI
/// change — the durable fix is bundling the driver's dependencies at part build time
/// (`guest/build-turnip.sh`), which this base makes necessary rather than merely advisable.
static FEDORA_XFCE: PackageSet = PackageSet {
    base: "fedora",
    session: "xfce",
    install: &[
        "google-noto-sans-fonts",
        "google-noto-sans-cjk-fonts",
        "google-noto-emoji-fonts",
        "python3-gobject",
        // Fedora's xfce4 xinitrc execs dbus-run-session, which only this package ships.
        "dbus-daemon",
        // Fedora's base image has no awk, which Arch's `base` includes. The guest's own scripts use
        // it (localdesktop-kde-look line 26 failed on every appearance sync without it).
        "gawk",
        "xfce4-session",
        "xfce4-panel",
        "xfce4-settings",
        "xfce4-terminal",
        "Thunar",
        "xfdesktop",
        "xfconf",
        "labwc",
        "wlr-randr",
        "xorg-x11-server-Xwayland",
        "xdg-desktop-portal",
        "xdg-desktop-portal-gtk",
        "squeekboard",
        "firefox",
        "evince",
        "pipewire",
        "pipewire-alsa",
        "pipewire-pulseaudio",
        "wl-clipboard",
        "vulkan-loader",
        "vulkan-tools",
        // Software rendering needs Mesa's swrast driver, which Fedora ships separately;
        // the bundled Turnip driver cannot load here yet, so this is the fallback path.
        "mesa-dri-drivers",
    ],
    groups: &[],
    check: &[
        "dbus-daemon",
        "xfce4-session",
        "xfce4-panel",
        "xfce4-settings",
        "xfce4-terminal",
        "Thunar",
        "xfdesktop",
        "xfconf",
        "labwc",
        "wlr-randr",
        "xorg-x11-server-Xwayland",
        "xdg-desktop-portal-gtk",
        "squeekboard",
        "firefox",
        "evince",
        "pipewire",
        "wl-clipboard",
    ],
    // The foundation: Xfce is what everything else falls back to.
    builds_on: None,
};

/// Fedora with Plasma Mobile. Fedora packages the mobile shell (plasma-mobile 6.x), so this is the
/// same session the Arch install runs, on dnf.
static FEDORA_PLASMA_MOBILE: PackageSet = PackageSet {
    base: "fedora",
    session: "plasma-mobile",
    install: &[
        "plasma-mobile",
        "plasma-nano",
        "plasma-settings",
        "plasma-workspace",
        "kwin",
        // The KDE platform theme the session asks for with QT_QPA_PLATFORMTHEME=kde. Without it Qt
        // falls back to its own theming, which is how Arch ended up the only base whose shell
        // resolved icons and styling properly.
        "plasma-integration",
        "plasma-keyboard",
        "plasma-breeze",
        "breeze-gtk",
        "qqc2-breeze-style",
        "kde-gtk-config",
        "qt6-qtwayland",
        "qt6ct",
        // The mobile apps, so the launcher has something in it. Arch installs these; leaving them
        // out gave Fedora a shell with an app grid and almost nothing to put in it.
        "angelfish",
        "kasts",
        "kclock",
        "koko",
        "kweather",
        "qmlkonsole",
        "google-noto-sans-fonts",
        "google-noto-sans-cjk-fonts",
        "google-noto-emoji-fonts",
        "python3-gobject",
        // Fedora's xfce4 xinitrc execs dbus-run-session, which only this package ships.
        "dbus-daemon",
        "pipewire",
        "pipewire-alsa",
        "pipewire-pulseaudio",
        "wl-clipboard",
        "vulkan-loader",
        "vulkan-tools",
        // Software rendering needs Mesa's swrast driver, which Fedora ships separately;
        // the bundled Turnip driver cannot load here yet, so this is the fallback path.
        "mesa-dri-drivers",
        "firefox",
    ],
    groups: &[],
    check: &["plasma-mobile", "plasma-nano", "plasma-settings", "kwin", "qt6-qtwayland", "plasma-integration"],
    // KWin dying must land on labwc and then Xfce, not on nothing.
    builds_on: Some("xfce"),
};

/// Pairs with a name of their own. Everything not listed falls back to "<Base> + <Session>".
/// Each entry's name must be one the project itself uses; see `docs/platforms.md` §3 and §7 for
/// why inventing one is worse than having none.
static EDITIONS: &[(&str, &str, &str, &str)] = &[
    // (base, session, label, icon)
    ("arch", "xfce", "Arch Linux ARM", "arch"),
    ("arch", "plasma-mobile", "Arch Linux ARM", "arch"),
    // Fedora's own edition names. There is no official name for Fedora with a mobile shell, so
    // that pair is left to the "<Base> + <Session>" fallback rather than given an invented one.
    ("fedora", "xfce", "Fedora Xfce", "fedora"),
];

/// The platform a fresh install gets if nothing is chosen: what the app has always installed.
pub const DEFAULT_BASE: &str = "arch";
pub const DEFAULT_SESSION: &str = "xfce";

/// Under the app's files directory: which platform this install is. Written when a platform is
/// installed, read at every start before anything else, because the rootfs path depends on it.
pub const MARKER_FILE: &str = "platform";

/// The same answer inside the guest, for the session and package scripts that need to know which
/// distribution they are running on. Written next to the consent choices on every start.
pub const GUEST_MARKER_FILE: &str = "etc/localdesktop/platform";

/// Pocket Penguin's own name and icon, the default identity and the fallback for every pair.
pub const DEFAULT_IDENTITY_LABEL: &str = "Pocket Penguin";
pub const DEFAULT_IDENTITY_ICON: &str = "tux";

// ---------------------------------------------------------------------------------------------
// Lookups
// ---------------------------------------------------------------------------------------------

pub fn bases() -> &'static [Base] {
    BASES
}

pub fn base(id: &str) -> Option<&'static Base> {
    BASES.iter().find(|base| base.id == id)
}

pub fn session(id: &str) -> Option<&'static Session> {
    SESSIONS.iter().find(|session| session.id == id)
}

/// The sessions this base can run, which is exactly the ones it has a package set for. A pair
/// without a package set is a pair nobody has run on a phone, and must not be offered.
pub fn sessions_for(base_id: &str) -> Vec<&'static Session> {
    SESSIONS
        .iter()
        .filter(|session| package_set(base_id, session.id).is_some())
        .collect()
}

pub fn package_set(base_id: &str, session_id: &str) -> Option<&'static PackageSet> {
    PACKAGE_SETS
        .iter()
        .copied()
        .find(|set| set.base == base_id && set.session == session_id)
}

/// The one entry point: a pair, or nothing. Callers fall back to the installed platform, never to
/// a guess.
pub fn resolve(base_id: &str, session_id: &str) -> Option<Platform> {
    Some(Platform {
        base: base(base_id)?,
        session: session(session_id)?,
        packages: package_set(base_id, session_id)?,
    })
}

impl Launch {
    /// The program this session is started by, without the environment around it. Used when the
    /// guest's own config has to be pointed at a different session (`core::switch`).
    pub fn command(&self) -> &'static str {
        match self {
            Launch::WithEnvironment { command, .. } => command,
            Launch::SelfContained { command } => command,
        }
    }
}

impl Platform {
    /// What this pair is called, and which icon goes with it.
    pub fn identity(&self) -> Identity {
        if let Some((_, _, label, icon)) = EDITIONS
            .iter()
            .find(|(base, session, _, _)| *base == self.base.id && *session == self.session.id)
        {
            return Identity { label: (*label).to_string(), icon, official: true };
        }
        Identity {
            label: format!("{} + {}", self.base.name, self.session.name),
            icon: DEFAULT_IDENTITY_ICON,
            official: false,
        }
    }

    /// The command that starts the desktop, with the shared environment the app provides: the
    /// compositor's socket and the host PipeWire's sockets, which come from `core::config` so
    /// there is one definition of each.
    pub fn launch_command(
        &self,
        pipewire_runtime_dir: &str,
        pulse_server: &str,
        wayland_socket: &str,
    ) -> String {
        match self.session.launch {
            Launch::SelfContained { command } => command.to_string(),
            Launch::WithEnvironment { desktop, command } => format!(
                "export PIPEWIRE_RUNTIME_DIR={pipewire_runtime_dir} PULSE_SERVER={pulse_server}; \
                 XDG_RUNTIME_DIR=/tmp WAYLAND_DISPLAY={wayland_socket} XDG_SESSION_TYPE=wayland \
                 XDG_CURRENT_DESKTOP={desktop} {command} 2>&1"
            ),
        }
    }

    /// The command that installs everything this pair needs.
    pub fn install_command(&self) -> String {
        self.base.packages.install(&self.install_packages())
    }

    /// The command that succeeds only if this pair is installed already.
    pub fn check_command(&self) -> String {
        self.base.packages.check(&self.check_packages())
    }

    /// Every package this pair installs, the session it builds on first, without duplicates.
    pub fn install_packages(&self) -> Vec<&'static str> {
        self.collect(|set| set.install)
    }

    /// Everything that must be present for this pair to count as installed, including what it
    /// falls back to: a Plasma Mobile install whose Xfce fallback is missing is not finished.
    pub fn check_packages(&self) -> Vec<&'static str> {
        self.collect(|set| set.check)
    }

    /// Walk `builds_on` to its foundation, then gather names from the bottom up.
    ///
    /// The chain is followed rather than assumed to be one link, and a set that points at itself
    /// (or at a loop) stops the walk instead of hanging the install.
    fn collect(
        &self,
        field: fn(&'static PackageSet) -> &'static [&'static str],
    ) -> Vec<&'static str> {
        let mut chain: Vec<&'static PackageSet> = Vec::new();
        let mut current = Some(self.packages);
        while let Some(set) = current {
            if chain.iter().any(|seen| std::ptr::eq(*seen, set)) {
                break;
            }
            chain.push(set);
            current = set
                .builds_on
                .and_then(|session| package_set(set.base, session));
        }

        let mut names: Vec<&'static str> = Vec::new();
        for set in chain.iter().rev() {
            for name in field(set) {
                if !names.contains(name) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// `files/platform`, and `/etc/localdesktop/platform` in the guest: one line, two words.
    pub fn marker(&self) -> String {
        format!("{} {}\n", self.base.id, self.session.id)
    }
}

/// Reads a `files/platform` marker. Anything unknown gives `None`, so a damaged file falls back
/// to the installed platform rather than to a wrong one.
pub fn parse_marker(text: &str) -> Option<Platform> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'))?;
    let mut words = line.split_whitespace();
    let (base_id, session_id) = (words.next()?, words.next()?);
    if words.next().is_some() {
        return None;
    }
    resolve(base_id, session_id)
}

/// The registry as JSON, for the consent screen and the settings to render.
///
/// The Java side cannot read these tables — they are Rust statics, and the settings run in their
/// own process — and a second copy of them in Java would drift from this one the first time a
/// package set changed. So the app writes this file at every start (`files/platforms.json`) and
/// the UI renders whatever it finds, falling back to Arch alone if it is missing.
///
/// Hand-written rather than serialised so this module stays free of everything outside `std` and
/// `scripts/test-core` can check it without a phone.
///
/// `installed` is what is actually on the phone: `(base id, session id)` for each install, which
/// only the Android side can know. It is published per base so the picker can show the desktop
/// *that* install is running rather than the active one's — without it, choosing Fedora while Arch
/// runs would offer Arch's desktop as Fedora's, and the two installs cannot hold different
/// desktops as far as the UI is concerned.
pub fn catalogue_json(installed: &[(&str, &str)]) -> String {
    let mut out = String::from("{\n");
    out.push_str(&format!(
        "  \"default\": {{ \"base\": \"{DEFAULT_BASE}\", \"session\": \"{DEFAULT_SESSION}\" }},\n"
    ));
    out.push_str(&format!(
        "  \"defaultIdentity\": {{ \"label\": \"{}\", \"icon\": \"{}\" }},\n",
        escape(DEFAULT_IDENTITY_LABEL),
        escape(DEFAULT_IDENTITY_ICON)
    ));
    out.push_str("  \"bases\": [\n");
    let bases = bases();
    for (i, base) in bases.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"id\": \"{}\",\n", escape(base.id)));
        out.push_str(&format!("      \"name\": \"{}\",\n", escape(base.name)));
        out.push_str(&format!("      \"steam\": {},\n", base.capabilities.steam));
        out.push_str(&format!("      \"updates\": {},\n", base.capabilities.guest_updates));
        out.push_str(&format!("      \"installed\": \"{}\",\n", escape(base.root_dir)));
        // Whether this base has a rootfs on the phone, which is the filesystem's answer and not an
        // inference from the desktop below. Fedora's root has no guest config yet, so its
        // `runningSession` is empty while the install is perfectly real — a picker that reads
        // installed-ness off the desktop would offer to set up an install that already exists, and
        // put the delete-or-keep question behind it.
        let present = installed.iter().any(|(base_id, _)| *base_id == base.id);
        out.push_str(&format!("      \"present\": {present},\n"));
        // Empty when this base has no install: the picker then falls back to the default desktop
        // rather than claiming one.
        let running = installed
            .iter()
            .find(|(base_id, _)| *base_id == base.id)
            .map(|(_, session_id)| *session_id)
            .unwrap_or("");
        out.push_str(&format!(
            "      \"runningSession\": \"{}\",\n",
            escape(running)
        ));
        out.push_str("      \"sessions\": [\n");
        let sessions = sessions_for(base.id);
        for (j, session) in sessions.iter().enumerate() {
            let identity = resolve(base.id, session.id)
                .map(|platform| platform.identity())
                .unwrap_or_else(|| Identity {
                    label: session.name.to_string(),
                    icon: DEFAULT_IDENTITY_ICON,
                    official: false,
                });
            out.push_str(&format!(
                "        {{ \"id\": \"{}\", \"name\": \"{}\", \"heavy\": {}, \"label\": \"{}\", \"official\": {}, \"icon\": \"{}\" }}{}\n",
                escape(session.id),
                escape(session.name),
                session.heavy,
                escape(&identity.label),
                identity.official,
                escape(identity.icon),
                if j + 1 < sessions.len() { "," } else { "" }
            ));
        }
        out.push_str("      ]\n");
        out.push_str(if i + 1 < bases.len() { "    },\n" } else { "    }\n" });
    }
    out.push_str("  ]\n}\n");
    out
}

/// The few characters a JSON string may not hold. Every name here is one of this crate's own
/// statics, so this is a guard against a future entry rather than against hostile input.
fn escape(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            '"' => vec!['\\', '"'],
            '\\' => vec!['\\', '\\'],
            '\n' => vec!['\\', 'n'],
            '\t' => vec!['\\', 't'],
            c => vec![c],
        })
        .collect()
}

/// When a setup stage applies. A stage that touches one package manager's own files must say so
/// here: on a base that has no such files it would, at best, write something nothing reads.
///
/// This is data rather than an `if` inside the stage so the stage list reads as the answer to
/// "what runs on this platform", and so the progress the user sees counts only the stages that
/// will actually run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppliesTo {
    /// Every guest.
    AnyGuest,
    /// Only a guest whose packages this manages.
    Packages(PackageKind),
    /// Only this session.
    Session(&'static str),
}

impl AppliesTo {
    pub fn applies(self, platform: &Platform) -> bool {
        match self {
            Self::AnyGuest => true,
            Self::Packages(kind) => platform.base.packages == kind,
            Self::Session(id) => platform.session.id == id,
        }
    }
}

/// Which platform this start runs, decided before anything touches the filesystem.
///
/// The order matters and is the whole of the migration story in `docs/platforms.md` §6:
///
/// 1. **The guest's own config decides the session**, whenever it names one. Choosing a session by
///    pointing `localdesktop.toml` at it is how Plasma Mobile has always been installed, and it
///    stays authoritative: a user who edits that file gets what they asked for, marker or not.
/// 2. **The marker**, where a platform-aware version has installed something.
/// 3. **A pre-registry install.** Every install made before this existed is Arch at the historical
///    `files/arch` path. Such an install must keep running exactly as it did, which is why it wins
///    over anything the user may have picked since: nothing is reinstalled behind their back.
/// 4. **What the user chose** on the consent screen, for a first install.
/// 5. **The default**, Arch with Xfce, when they have not been asked yet.
///
/// `guest_config` is the text of the guest's config file, or `None` when the rootfs isn't there.
pub fn for_start(
    marker: Option<&str>,
    guest_config: Option<&str>,
    chosen: Option<(&str, &str)>,
) -> Platform {
    let marked = marker.and_then(parse_marker);
    let base = marked
        .map(|platform| platform.base)
        // A rootfs with a config but no marker is an install from before platforms existed.
        .or_else(|| guest_config.and(base(DEFAULT_BASE)))
        .or_else(|| chosen.and_then(|(base_id, _)| base(base_id)))
        .or_else(|| base(DEFAULT_BASE))
        .expect("the default base must be in the registry");
    let session = guest_config
        .and_then(|config| session_from_guest_config(config, base.id))
        .or_else(|| marked.map(|platform| platform.session))
        .or_else(|| chosen.and_then(|(_, session_id)| session(session_id)))
        .filter(|session| package_set(base.id, session.id).is_some())
        .or_else(|| session(DEFAULT_SESSION))
        .expect("the default session must be in the registry");
    let packages = package_set(base.id, session.id)
        .or_else(|| package_set(DEFAULT_BASE, DEFAULT_SESSION))
        .expect("the default platform must be in the registry");
    Platform { base, session, packages }
}

/// The session a guest config selects, by the launch command it sets.
///
/// Only the `launch` value is read, never the rest of the file: the Plasma Mobile config carries a
/// comment telling the user how to go back to Xfce, and matching on the whole text would read that
/// as a vote for Xfce. The match is on the program's name, not its full path, because the session
/// scripts are on `PATH` and a hand-edited config may name one without `/usr/local/bin/`.
pub fn session_from_guest_config(config: &str, base_id: &str) -> Option<&'static Session> {
    let launch = config
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .find_map(|line| {
            let value = line.strip_prefix("launch")?.trim_start().strip_prefix('=')?;
            let quoted = value.trim().trim_matches('"');
            (!quoted.is_empty()).then_some(quoted.to_string())
        })?;
    SESSIONS
        .iter()
        .filter(|session| package_set(base_id, session.id).is_some())
        .find(|session| {
            let command = match session.launch {
                Launch::SelfContained { command } => command,
                Launch::WithEnvironment { command, .. } => command,
            };
            let program = command.rsplit('/').next().unwrap_or(command);
            launch.contains(program)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arch_xfce() -> Platform {
        resolve("arch", "xfce").expect("arch + xfce must exist")
    }

    // --- the registry holds together ---

    #[test]
    fn ids_are_unique() {
        for (i, base) in BASES.iter().enumerate() {
            assert!(!BASES[..i].iter().any(|other| other.id == base.id), "base {}", base.id);
            assert!(!base.id.is_empty() && !base.id.contains(' '));
        }
        for (i, session) in SESSIONS.iter().enumerate() {
            assert!(
                !SESSIONS[..i].iter().any(|other| other.id == session.id),
                "session {}",
                session.id
            );
            assert!(!session.id.is_empty() && !session.id.contains(' '));
        }
    }

    #[test]
    fn every_package_set_names_a_real_pair() {
        for set in PACKAGE_SETS {
            assert!(base(set.base).is_some(), "unknown base {}", set.base);
            assert!(session(set.session).is_some(), "unknown session {}", set.session);
            assert!(!set.install.is_empty(), "{} + {} installs nothing", set.base, set.session);
            assert!(!set.check.is_empty(), "{} + {} checks nothing", set.base, set.session);
        }
    }

    #[test]
    fn every_package_name_is_shell_safe() {
        for set in PACKAGE_SETS {
            for name in set.install.iter().chain(set.check.iter()) {
                assert!(PackageKind::valid_name(name), "{}: {name:?}", set.base);
            }
        }
    }

    #[test]
    fn every_session_offered_is_one_we_have_run() {
        // Nothing may claim a seat until the GNOME spike says it works (docs/platforms.md §2).
        for session in SESSIONS {
            assert_ne!(session.hosting, Hosting::NeedsSeat, "{} is unproven", session.id);
        }
    }

    #[test]
    fn the_default_platform_resolves() {
        assert!(resolve(DEFAULT_BASE, DEFAULT_SESSION).is_some());
    }

    #[test]
    fn arch_keeps_its_legacy_directory() {
        // Changing this orphans every existing install: PRoot bakes absolute paths into the rootfs.
        assert_eq!(base("arch").unwrap().root_dir, "arch");
    }

    #[test]
    fn unknown_pairs_resolve_to_nothing() {
        assert!(resolve("arch", "gnome").is_none());
        assert!(resolve("ubuntu", "xfce").is_none());
        assert!(resolve("", "").is_none());
    }

    #[test]
    fn sessions_are_listed_only_where_a_package_set_exists() {
        let ids: Vec<_> = sessions_for("arch").iter().map(|session| session.id).collect();
        assert_eq!(ids, ["xfce", "plasma-mobile"]);
        assert!(sessions_for("ubuntu").is_empty());
    }

    // --- Phase 1's whole point: the commands do not change ---

    /// Byte for byte `config::default_install()`.
    #[test]
    fn xfce_install_command_is_unchanged() {
        assert_eq!(
            arch_xfce().install_command(),
            "stdbuf -oL pacman -Syu --needed --noconfirm --noprogressbar noto-fonts \
             noto-fonts-cjk python-gobject xfce4 labwc wlr-randr xorg-xwayland \
             xdg-desktop-portal xdg-desktop-portal-gtk squeekboard firefox evince pipewire \
             pipewire-audio pipewire-alsa wl-clipboard"
        );
    }

    /// Byte for byte `config::default_check()`.
    #[test]
    fn xfce_check_command_is_unchanged() {
        assert_eq!(
            arch_xfce().check_command(),
            "pacman -Q noto-fonts && pacman -Q xfce4-session && pacman -Q xfce4-panel && \
             pacman -Q xfce4-settings && pacman -Q xfce4-terminal && pacman -Q thunar && \
             pacman -Q xfdesktop && pacman -Q xfconf && pacman -Q labwc && pacman -Q wlr-randr && \
             pacman -Q xorg-xwayland && pacman -Q xdg-desktop-portal && \
             pacman -Q xdg-desktop-portal-gtk && pacman -Q squeekboard && pacman -Q firefox && \
             pacman -Q evince && pacman -Q pipewire && pacman -Q pipewire-audio && \
             pacman -Q pipewire-alsa && pacman -Q wl-clipboard"
        );
    }

    /// Byte for byte `config::default_launch()`, with the constants it uses.
    #[test]
    fn xfce_launch_command_is_unchanged() {
        assert_eq!(
            arch_xfce().launch_command("/tmp", "unix:/tmp/pulse/native", "wayland-0"),
            "export PIPEWIRE_RUNTIME_DIR=/tmp PULSE_SERVER=unix:/tmp/pulse/native; \
             XDG_RUNTIME_DIR=/tmp WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland \
             XDG_CURRENT_DESKTOP=XFCE /usr/local/bin/startxfce4-localdesktop 2>&1"
        );
    }

    /// Byte for byte what `localdesktop-install-plasma-mobile` writes into localdesktop.toml.
    #[test]
    fn plasma_mobile_launch_command_is_unchanged() {
        let platform = resolve("arch", "plasma-mobile").unwrap();
        assert_eq!(
            platform.launch_command("/tmp", "unix:/tmp/pulse/native", "wayland-0"),
            "/usr/local/bin/startplasmamobile-localdesktop"
        );
        assert!(platform.session.native_touch, "Plasma Mobile is touch-first");
    }

    // --- identity ---

    #[test]
    fn a_pair_with_a_name_uses_it() {
        let identity = arch_xfce().identity();
        assert_eq!(identity.label, "Arch Linux ARM");
        assert!(identity.official);
    }

    #[test]
    fn every_edition_names_a_real_pair() {
        for (base_id, session_id, label, icon) in EDITIONS {
            assert!(resolve(base_id, session_id).is_some(), "{base_id} + {session_id}");
            assert!(!label.is_empty() && !icon.is_empty());
        }
    }

    // --- the marker file ---

    #[test]
    fn marker_round_trips() {
        for base in BASES {
            for session in sessions_for(base.id) {
                let platform = resolve(base.id, session.id).unwrap();
                let read = parse_marker(&platform.marker()).expect("marker must parse");
                assert_eq!(read.base.id, base.id);
                assert_eq!(read.session.id, session.id);
            }
        }
    }

    #[test]
    fn marker_ignores_comments_and_blank_lines() {
        let read = parse_marker("# written by Pocket Penguin\n\narch plasma-mobile\n").unwrap();
        assert_eq!(read.session.id, "plasma-mobile");
    }

    #[test]
    fn a_damaged_marker_is_no_marker() {
        for text in ["", "arch", "arch xfce extra", "ubuntu xfce", "arch gnome", "   \n"] {
            assert!(parse_marker(text).is_none(), "{text:?} should not parse");
        }
    }

    // --- which platform a start runs (docs/platforms.md §6) ---

    /// An Xfce install from before any of this existed keeps running Xfce, untouched.
    #[test]
    fn a_pre_registry_xfce_install_is_recognised() {
        let platform = for_start(None, Some("[user]\nusername = \"root\"\n"), None);
        assert_eq!(platform.base.id, "arch");
        assert_eq!(platform.session.id, "xfce");
        assert_eq!(platform.base.root_dir, "arch");
    }

    /// And so does a Plasma Mobile one, which is recorded nowhere but in its launch command.
    #[test]
    fn a_pre_registry_plasma_mobile_install_is_recognised() {
        let config = "[command]\nlaunch = \"/usr/local/bin/startplasmamobile-localdesktop\"\n\
                      \n[input]\nnative_touch = true\n";
        assert_eq!(for_start(None, Some(config), None).session.id, "plasma-mobile");
    }

    /// An existing install outranks a later choice: nothing is reinstalled behind the user's back.
    #[test]
    fn an_existing_install_outranks_a_choice() {
        let installed = for_start(None, Some("launch = \"startplasmamobile-localdesktop\""), Some(("arch", "xfce")));
        assert_eq!(installed.session.id, "plasma-mobile");
        let marked = for_start(Some("arch xfce\n"), None, Some(("arch", "plasma-mobile")));
        assert_eq!(marked.session.id, "xfce");
    }

    /// With nothing installed, the choice is used; with no choice either, the historical default.
    #[test]
    fn a_first_install_follows_the_choice_then_the_default() {
        assert_eq!(for_start(None, None, Some(("arch", "plasma-mobile"))).session.id, "plasma-mobile");
        let default = for_start(None, None, None);
        assert_eq!((default.base.id, default.session.id), (DEFAULT_BASE, DEFAULT_SESSION));
    }

    /// Nothing may leave a start without a platform, however damaged the inputs are.
    #[test]
    fn for_start_always_answers() {
        let nonsense = [
            (Some("mint cinnamon"), None, Some(("pop", "cosmic"))),
            (Some(""), Some(""), None),
            (None, None, Some(("", ""))),
        ];
        for (marker, config, chosen) in nonsense {
            let platform = for_start(marker, config, chosen);
            assert!(resolve(platform.base.id, platform.session.id).is_some());
        }
    }

    /// The regression the marker could cause: once the app writes `arch plasma-mobile`, a user who
    /// edits `localdesktop.toml` back to Xfce — the documented way to change session — must still
    /// get Xfce, or the session, its touch mode and its appearance would disagree with what is
    /// actually running.
    #[test]
    fn the_guest_config_outranks_the_marker() {
        let back_to_xfce = "[command]\nlaunch = \"/usr/local/bin/startxfce4-localdesktop\"\n";
        let platform = for_start(Some("arch plasma-mobile\n"), Some(back_to_xfce), None);
        assert_eq!(platform.session.id, "xfce");
    }

    /// The Plasma Mobile config tells the user, in a comment, how to go back to Xfce. Reading the
    /// whole file instead of the `launch` value would take that comment for the answer.
    #[test]
    fn a_comment_about_xfce_does_not_select_xfce() {
        let config = "# Written by localdesktop-install-plasma-mobile; delete this file to go \
                      back to the app's Xfce default.\n\
                      [command]\n\
                      # Plasma Mobile (KWin + mobile shell).\n\
                      launch = \"/usr/local/bin/startplasmamobile-localdesktop\"\n";
        assert_eq!(session_from_guest_config(config, "arch").map(|s| s.id), Some("plasma-mobile"));
    }

    #[test]
    fn a_guest_config_without_a_launch_command_selects_nothing() {
        for config in [
            "[user]\nusername = \"root\"\n",
            "",
            "# launch = \"/usr/local/bin/startplasmamobile-localdesktop\"\n",
            "[command]\nlaunch = \"\"\n",
            "[command]\nlaunch = \"/usr/local/bin/startsomethingelse\"\n",
        ] {
            assert_eq!(session_from_guest_config(config, "arch").map(|s| s.id), None, "{config:?}");
        }
    }

    // --- which stages a platform runs ---

    #[test]
    fn stage_requirements_follow_the_platform() {
        let xfce = arch_xfce();
        let mobile = resolve("arch", "plasma-mobile").unwrap();
        assert!(AppliesTo::AnyGuest.applies(&xfce));
        assert!(AppliesTo::Packages(PackageKind::Pacman).applies(&xfce));
        assert!(!AppliesTo::Packages(PackageKind::Apt).applies(&xfce));
        assert!(AppliesTo::Session("xfce").applies(&xfce));
        assert!(!AppliesTo::Session("xfce").applies(&mobile));
        assert!(AppliesTo::Session("plasma-mobile").applies(&mobile));
    }

    /// Every pair has a launch command of its own, and no two sessions on a base share one — the
    /// session is what the command selects, so a duplicate would start the wrong desktop.
    ///
    /// The companion invariant — that `config::CommandConfig`'s default launch command equals this
    /// pair's — needs no test: `config::default_launch()` *is* `default_platform().launch_command()`
    /// with the same constants, so `proot::launch` comparing against it is sound by construction.
    /// (`config` cannot join this harness anyway: it needs serde and toml, and these modules are
    /// deliberately `std`-only.)
    #[test]
    fn each_session_has_its_own_launch_command() {
        for base in BASES {
            let mut seen: Vec<String> = Vec::new();
            for session in sessions_for(base.id) {
                let pair = resolve(base.id, session.id).expect("an offered pair must resolve");
                let command = pair.launch_command("/tmp", "unix:/tmp/pulse/native", "wayland-0");
                assert!(
                    !command.is_empty(),
                    "{} + {} has no launch command",
                    base.id,
                    session.id
                );
                assert!(
                    !seen.contains(&command),
                    "{} + {} shares its launch command with another session",
                    base.id,
                    session.id
                );
                seen.push(command);
            }
        }
    }

    /// A phone with no usable GPU must still be offered something, or the gate turns a slow desktop
    /// into no desktop at all. This is the invariant that makes refusing a session safe.
    #[test]
    fn every_base_offers_a_session_that_runs_without_a_gpu() {
        let software_only = DeviceCapabilities { gpu: false };
        for base in BASES {
            let runnable: Vec<&str> = sessions_for(base.id)
                .iter()
                .filter(|session| session.runs_on(software_only))
                .map(|session| session.id)
                .collect();
            assert!(
                !runnable.is_empty(),
                "{} offers nothing on a phone without a GPU",
                base.id
            );
        }
    }

    /// The gate only ever removes choices, never invents them: anything runnable without a GPU is
    /// runnable with one.
    #[test]
    fn a_gpu_never_takes_a_session_away() {
        for session in SESSIONS {
            if session.runs_on(DeviceCapabilities { gpu: false }) {
                assert!(
                    session.runs_on(DeviceCapabilities { gpu: true }),
                    "{} runs without a GPU but not with one",
                    session.id
                );
            }
        }
    }

    /// Before a probe has run, nothing is filtered out — the probe runs before the session starts,
    /// and refusing a session that would have worked is the worse mistake.
    #[test]
    fn an_unprobed_phone_is_offered_everything() {
        for session in SESSIONS {
            assert!(
                session.runs_on(DeviceCapabilities::unknown()),
                "{} is hidden on a phone that has not been probed yet",
                session.id
            );
        }
    }

    /// A session that needs acceleration must name a foundation to fall back to, or a phone that
    /// cannot run it has nowhere to land. `builds_on` is that foundation, and it is already how the
    /// packages get installed.
    #[test]
    fn a_session_needing_a_gpu_has_a_foundation_to_fall_back_to() {
        for set in PACKAGE_SETS {
            let needs_gpu = session(set.session).expect("a package set names a real session");
            if needs_gpu.needs.gpu == GpuNeed::Accelerated {
                let foundation = set.builds_on.unwrap_or_else(|| {
                    panic!("{} + {} needs a GPU but builds on nothing", set.base, set.session)
                });
                let fallback = session(foundation).expect("builds_on names a real session");
                assert!(
                    fallback.runs_on(DeviceCapabilities { gpu: false }),
                    "{} + {} falls back to {}, which also needs a GPU",
                    set.base,
                    set.session,
                    foundation
                );
            }
        }
    }

    // --- Fedora, the second base ---

    /// What the session launcher needs, stated as a test: `startplasmamobile-localdesktop` retries
    /// through labwc and then execs `startxfce4-localdesktop`, so every Xfce package must be part
    /// of a Plasma Mobile install on the same base. Satisfied on the phone only by the order things
    /// were installed in, which a fresh install does not repeat.
    #[test]
    fn plasma_mobile_installs_what_it_falls_back_to() {
        for base_id in ["arch", "fedora"] {
            let mobile = resolve(base_id, "plasma-mobile")
                .unwrap_or_else(|| panic!("{base_id} + plasma-mobile must exist"));
            let xfce = package_set(base_id, "xfce")
                .unwrap_or_else(|| panic!("{base_id} + xfce must exist"));

            let installs = mobile.install_packages();
            for name in xfce.install {
                assert!(
                    installs.contains(name),
                    "{base_id} + plasma-mobile must install {name} for its Xfce fallback"
                );
            }

            let checks = mobile.check_packages();
            for name in xfce.check {
                assert!(
                    checks.contains(name),
                    "{base_id} + plasma-mobile must verify {name} before calling itself installed"
                );
            }
        }
    }

    /// The foundation's packages come first, and nothing is listed twice — a doubled name is
    /// harmless to a package manager and noise in a 300-package command line.
    #[test]
    fn package_lists_are_ordered_and_free_of_duplicates() {
        for (base_id, session_id) in [
            ("arch", "xfce"),
            ("arch", "plasma-mobile"),
            ("fedora", "xfce"),
            ("fedora", "plasma-mobile"),
        ] {
            let pair = resolve(base_id, session_id).expect("the pair must exist");
            for list in [pair.install_packages(), pair.check_packages()] {
                let mut seen: Vec<&str> = Vec::new();
                for name in &list {
                    assert!(
                        !seen.contains(name),
                        "{base_id} + {session_id} lists {name} twice"
                    );
                    seen.push(name);
                }
            }

            if let Some(foundation) = pair.packages.builds_on {
                let first = package_set(base_id, foundation).expect("the foundation must exist");
                let installs = pair.install_packages();
                assert_eq!(
                    installs.first(),
                    first.install.first(),
                    "{base_id} + {session_id} must install its foundation first"
                );
            }
        }
    }

    #[test]
    fn fedora_resolves_with_its_own_package_manager_and_root() {
        let fedora = resolve("fedora", "xfce").expect("fedora + xfce must exist");
        assert_eq!(fedora.base.packages, PackageKind::Dnf);
        assert_eq!(fedora.base.root_dir, "roots/fedora");
        assert!(fedora.install_command().starts_with("stdbuf -oL dnf install -y"));
        // Queried with rpm, and it asks about the session itself. Not pinned to the first name in
        // the list: the set gains packages (dbus-daemon did), and the order is not the contract.
        let check = fedora.check_command();
        assert!(check.starts_with("rpm -q "), "{check}");
        assert!(check.contains("rpm -q xfce4-session"), "{check}");
        // Without dbus-run-session Fedora's xinitrc exits and the desktop never appears, so the
        // check must notice its absence rather than leaving it to the session log.
        assert!(check.contains("rpm -q dbus-daemon"), "{check}");
        // A stage that repairs pacman's database must not run on it.
        assert!(!AppliesTo::Packages(PackageKind::Pacman).applies(&fedora));
        assert!(AppliesTo::Packages(PackageKind::Dnf).applies(&fedora));
    }

    /// Every base added after Arch pins a checksum. Arch's is the one exception, because the app
    /// has never checked it and bolting one on is its own change (`Base::rootfs_sha256`).
    #[test]
    fn new_bases_pin_a_checksum() {
        for base in BASES.iter().filter(|base| base.id != "arch") {
            assert_eq!(base.rootfs_sha256.len(), 64, "{}: no sha256", base.id);
            assert!(
                base.rootfs_sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{}: malformed sha256",
                base.id
            );
            assert!(base.rootfs_url.starts_with("https://"), "{}", base.id);
        }
    }

    /// Two bases must never share a rootfs directory, or switching would unpack one over the other.
    #[test]
    fn every_base_has_its_own_directory() {
        for (i, base) in BASES.iter().enumerate() {
            assert!(!base.root_dir.is_empty() && !base.root_dir.starts_with('/'), "{}", base.id);
            assert!(
                !BASES[..i].iter().any(|other| other.root_dir == base.root_dir),
                "{} reuses a root directory",
                base.id
            );
            assert!(
                !BASES[..i].iter().any(|other| other.rootfs_archive_file == base.rootfs_archive_file),
                "{} reuses a download file name",
                base.id
            );
        }
    }

    /// A check list may only name packages its own install list brings in — a typo there means the
    /// install stage runs again on every start, for ever, because the check can never pass.
    ///
    /// Sets that install a **group** are exempt and say so (`PackageSet::groups`): a group's
    /// members have names of their own (`xfce4` brings in `thunar`, `xfdesktop`, `xfconf`), and
    /// listing that membership here would duplicate, badly, something only the distribution knows.
    #[test]
    fn every_check_package_is_installed_by_its_own_set() {
        for set in PACKAGE_SETS.iter().filter(|set| set.groups.is_empty()) {
            for name in set.check {
                assert!(
                    set.install.contains(name),
                    "{} + {}: checks {name:?}, which it never installs",
                    set.base,
                    set.session
                );
            }
        }
        // And the exemption is not a way to skip the rule by accident: a set claiming a group must
        // actually install it.
        for set in PACKAGE_SETS {
            for group in set.groups {
                assert!(
                    set.install.contains(group),
                    "{} + {}: claims group {group:?} without installing it",
                    set.base,
                    set.session
                );
            }
        }
    }

    /// Steam is pacman-only until our gamescope exists as something else.
    #[test]
    fn the_catalogue_describes_every_base_and_pair() {
        let json = catalogue_json(&[]);
        // Every base and every offered pair must appear, or the picker cannot show it.
        for base in BASES {
            assert!(json.contains(&format!("\"id\": \"{}\"", base.id)), "{} missing", base.id);
            assert!(json.contains(&format!("\"name\": \"{}\"", base.name)), "{} missing", base.name);
            for session in sessions_for(base.id) {
                assert!(json.contains(&format!("\"id\": \"{}\"", session.id)), "{}", session.id);
            }
        }
        // The capabilities the UI greys options out by.
        assert!(json.contains("\"steam\": true"));
        assert!(json.contains("\"steam\": false"));
        assert!(json.contains("\"updates\": false"));
        // And the default, so a fresh install knows what it would get.
        assert!(json.contains(&format!("\"base\": \"{DEFAULT_BASE}\"")));
        assert!(json.contains("\"label\": \"Pocket Penguin\""));
    }

    /// Each install's own desktop is published per base, so the picker can show Fedora's while
    /// Arch is the one running. Empty for a base with no install, never guessed.
    #[test]
    fn the_catalogue_publishes_each_installs_own_desktop() {
        let json = catalogue_json(&[("fedora", "plasma-mobile")]);
        assert!(
            json.contains("\"runningSession\": \"plasma-mobile\""),
            "the installed desktop must be published: {json}"
        );
        assert!(
            json.contains("\"runningSession\": \"\""),
            "a base with no install must publish nothing: {json}"
        );

        // And with nothing installed at all, no base may claim a desktop.
        let empty = catalogue_json(&[]);
        assert!(
            !empty.contains("\"runningSession\": \"xfce\""),
            "nothing is installed, so no desktop may be claimed: {empty}"
        );
    }

    /// An install with no desktop on record is still an install. Fedora's root carries no guest
    /// config, so this is the difference between the picker offering to *start* it and offering to
    /// *set it up*, with a delete-or-keep question attached.
    #[test]
    fn an_install_is_present_even_when_its_desktop_is_unknown() {
        let json = catalogue_json(&[("fedora", "")]);
        assert!(json.contains("\"present\": true"), "{json}");
        assert!(json.contains("\"present\": false"), "arch is not installed here: {json}");
        assert!(
            json.contains("\"runningSession\": \"\""),
            "an unknown desktop stays unknown: {json}"
        );

        let none = catalogue_json(&[]);
        assert!(!none.contains("\"present\": true"), "nothing is installed: {none}");
    }

    /// Crude, but it catches a trailing comma or an unbalanced brace, which would leave the picker
    /// with nothing to show and no way to say why.
    #[test]
    fn the_catalogue_is_shaped_like_json() {
        // With an install present, so the extra field is covered by the shape check too.
        let json = catalogue_json(&[("arch", "plasma-mobile")]);
        assert_eq!(json.matches('{').count(), json.matches('}').count(), "braces: {json}");
        assert_eq!(json.matches('[').count(), json.matches(']').count(), "brackets: {json}");
        assert_eq!(json.matches('"').count() % 2, 0, "unbalanced quote: {json}");
        assert!(!json.contains(",\n      ]"), "trailing comma in a session list: {json}");
        assert!(!json.contains(",\n  ]"), "trailing comma in the base list: {json}");
        assert!(json.trim_end().ends_with('}'));
    }

    #[test]
    fn json_strings_are_escaped() {
        assert_eq!(escape("Fedora"), "Fedora");
        assert_eq!(escape("a\"b"), "a\\\"b");
        assert_eq!(escape("a\\b"), "a\\\\b");
        assert_eq!(escape("a\nb"), "a\\nb");
    }

    /// Steam and guest updates are both pacman-only for now, and the UI must be able to say so
    /// rather than accepting the choice and quietly skipping it. `localdesktop-pkg` in the guest
    /// draws the same line, from the marker the app writes.
    #[test]
    fn pacman_only_features_are_claimed_only_by_pacman() {
        for base in BASES {
            if base.capabilities.steam {
                assert_eq!(base.packages, PackageKind::Pacman, "{} claims Steam", base.id);
            }
            if base.capabilities.guest_updates {
                assert_eq!(base.packages, PackageKind::Pacman, "{} claims updates", base.id);
            }
        }
    }
}
