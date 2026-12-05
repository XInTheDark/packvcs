//! Locations of persistent state, configuration and disposable cache.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

const APP: &str = "packvcs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    /// Watermarks and the rclone configuration lock. Must survive cache cleanup.
    pub state: PathBuf,
    /// The per-installation client id.
    pub config: PathBuf,
    /// Immutable remote files; safe to delete at any time.
    pub cache: PathBuf,
}

impl Dirs {
    pub fn from_process_env() -> Result<Self> {
        Self::resolve(
            |name| std::env::var_os(name).map(PathBuf::from),
            cfg!(target_os = "macos"),
        )
    }

    /// Places all three directories under one root. Used by tests and sandboxes.
    pub fn under(root: &Path) -> Self {
        Dirs {
            state: root.join("state"),
            config: root.join("config"),
            cache: root.join("cache"),
        }
    }

    fn resolve(var: impl Fn(&str) -> Option<PathBuf>, macos: bool) -> Result<Self> {
        let set = |name: &str| var(name).filter(|p| p.is_absolute());
        let home = set("HOME").or_else(|| set("USERPROFILE"));
        let pick = |own: &str, xdg: &str, mac: &str, other: &str| -> Result<PathBuf> {
            if let Some(path) = set(own) {
                return Ok(path);
            }
            if let Some(base) = set(xdg) {
                return Ok(base.join(APP));
            }
            let home = home.as_ref().ok_or_else(|| {
                Error::Usage(format!("cannot locate a home directory; set {own}"))
            })?;
            Ok(home.join(if macos { mac } else { other }).join(APP))
        };
        Ok(Dirs {
            state: pick(
                "PACKVCS_STATE_DIR",
                "XDG_STATE_HOME",
                "Library/Application Support",
                ".local/state",
            )?,
            config: pick(
                "PACKVCS_CONFIG_DIR",
                "XDG_CONFIG_HOME",
                ".config",
                ".config",
            )?,
            cache: pick(
                "PACKVCS_CACHE_DIR",
                "XDG_CACHE_HOME",
                "Library/Caches",
                ".cache",
            )?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn resolve(vars: &[(&str, &str)], macos: bool) -> Dirs {
        let map: HashMap<_, _> = vars.iter().copied().collect();
        Dirs::resolve(|n| map.get(n).map(PathBuf::from), macos).unwrap()
    }

    #[test]
    fn explicit_variables_win_over_xdg_and_defaults() {
        let dirs = resolve(
            &[
                ("HOME", "/h"),
                ("XDG_STATE_HOME", "/x"),
                ("PACKVCS_STATE_DIR", "/s"),
            ],
            false,
        );
        assert_eq!(dirs.state, PathBuf::from("/s"));
        assert_eq!(dirs.config, PathBuf::from("/h/.config/packvcs"));
        assert_eq!(dirs.cache, PathBuf::from("/h/.cache/packvcs"));
    }

    #[test]
    fn macos_state_never_lives_under_the_cache() {
        let dirs = resolve(&[("HOME", "/h")], true);
        assert_eq!(
            dirs.state,
            PathBuf::from("/h/Library/Application Support/packvcs")
        );
        assert_eq!(dirs.cache, PathBuf::from("/h/Library/Caches/packvcs"));
    }

    #[test]
    fn relative_overrides_are_ignored() {
        let dirs = resolve(&[("HOME", "/h"), ("XDG_CACHE_HOME", "relative")], false);
        assert_eq!(dirs.cache, PathBuf::from("/h/.cache/packvcs"));
    }
}
