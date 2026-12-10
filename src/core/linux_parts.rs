//! The Linux-side parts Pocket Penguin builds itself and downloads after the user agrees on the
//! welcome screen, instead of carrying them in the APK (so F-Droid can build the APK from
//! source). `guest/build-linux-parts.sh` packs them and pins each in `guest/linux-parts.lock`,
//! which is compiled in here: an app version installs exactly the archives it was built with.
//! `android::proot::parts` downloads and installs them.

/// `guest/linux-parts.lock`: one `name sha256 url` line per part; `#` starts a comment.
pub const LOCK: &str = include_str!("../../guest/linux-parts.lock");

/// Everyone gets the GPU driver, the shims and the keyboard bridge.
pub const BASE: &str = "base";
/// gamescope and the controller library: only with "Include Steam".
pub const STEAM: &str = "steam";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPart {
    pub name: String,
    pub sha256: String,
    pub url: String,
}

/// The parts a lock file lists. A line that isn't `name sha256 url` (sha256 as 64 hex digits,
/// an https URL) is skipped, so a damaged lock file downloads nothing rather than anything.
pub fn parse_lock(text: &str) -> Vec<LinuxPart> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (name, sha256, url) = (fields.next()?, fields.next()?, fields.next()?);
            let valid = fields.next().is_none()
                && sha256.len() == 64
                && sha256.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && url.starts_with("https://");
            valid.then(|| LinuxPart {
                name: name.to_string(),
                sha256: sha256.to_string(),
                url: url.to_string(),
            })
        })
        .collect()
}

/// The parts to install for these choices: the base part, and the Steam part if Steam is
/// included. Nothing before the user has answered the welcome screen.
pub fn wanted(parts: &[LinuxPart], answered: bool, steam: bool) -> Vec<LinuxPart> {
    parts
        .iter()
        .filter(|part| answered && (part.name == BASE || (steam && part.name == STEAM)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA_A: &str = "b18b7622792ca359128e2e9ef6ab7dd7984e9b509e4f766ae4ab2edad423e03d";
    const SHA_B: &str = "3bbadb10e52e2701e390dee96caec1f685e085874f108af1370a9b286a28e18e";

    fn lock() -> String {
        format!(
            "# comment\n\nbase {SHA_A} https://example.org/linux-base.tar.xz\n\
             steam {SHA_B} https://example.org/linux-steam.tar.xz\n"
        )
    }

    #[test]
    fn parses_the_lock_file() {
        let parts = parse_lock(&lock());
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "base");
        assert_eq!(parts[0].sha256, SHA_A);
        assert_eq!(parts[1].url, "https://example.org/linux-steam.tar.xz");
    }

    #[test]
    fn skips_damaged_lines() {
        let text = format!(
            "base {SHA_A}\n\
             base short https://example.org/a\n\
             base {} https://example.org/a\n\
             base {SHA_A} http://example.org/a\n\
             base {SHA_A} https://example.org/a extra\n",
            SHA_A.to_uppercase()
        );
        assert!(parse_lock(&text).is_empty());
    }

    #[test]
    fn steam_part_only_with_steam() {
        let parts = parse_lock(&lock());
        let names = |list: Vec<LinuxPart>| list.into_iter().map(|p| p.name).collect::<Vec<_>>();
        assert_eq!(names(wanted(&parts, true, false)), ["base"]);
        assert_eq!(names(wanted(&parts, true, true)), ["base", "steam"]);
        assert!(wanted(&parts, false, true).is_empty());
    }

    #[test]
    fn shipped_lock_file_is_valid() {
        let parts = parse_lock(LOCK);
        let names: Vec<_> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, [BASE, STEAM]);
    }
}
