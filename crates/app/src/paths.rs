//! Where the application keeps its files.
//!
//! Everything lives in one folder named `EkagenCycling` under the standard
//! per-user data location of the operating system (spec 1.4, D-44). The name
//! must not change after the first release, because users' data would no
//! longer be found.
//!
//! The locations are worked out here from environment variables instead of
//! using a crate, because the usual crates for this depend on MPL-licensed
//! code, which the project's license policy does not allow (spec 3.2).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The name of the application's folder under the per-user data location.
pub const DATA_DIR_NAME: &str = "EkagenCycling";

/// The operating systems whose folder layout is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    const CURRENT: Self = if cfg!(target_os = "windows") {
        Self::Windows
    } else if cfg!(target_os = "macos") {
        Self::MacOs
    } else {
        Self::Linux
    };
}

/// The application's data folder, or `None` if the environment does not say
/// where the user's files are.
///
/// | OS      | Location                                      |
/// |---------|-----------------------------------------------|
/// | Linux   | `$XDG_DATA_HOME/EkagenCycling`, by default `~/.local/share/EkagenCycling` |
/// | macOS   | `~/Library/Application Support/EkagenCycling` |
/// | Windows | `%LOCALAPPDATA%\EkagenCycling`                |
pub fn data_dir() -> Option<PathBuf> {
    data_dir_for(Platform::CURRENT, |name| std::env::var_os(name))
}

/// The folder log files are written to.
pub fn log_dir() -> Option<PathBuf> {
    data_dir().map(|dir| dir.join("logs"))
}

/// The folder bundled assets are loaded from, in the form Bevy expects: a
/// path relative to the folder the executable is in.
///
/// Normally this is `assets`, next to the executable. Inside a macOS
/// application bundle, the executable is in `Contents/MacOS`, which should
/// hold nothing but code, so the assets are in `Contents/Resources` instead.
pub fn asset_dir() -> String {
    let exe = std::env::current_exe().ok();
    asset_dir_for(exe.as_deref()).to_owned()
}

/// The folder of the bundled assets as a full path, for files the
/// application reads itself. `None` if it cannot be found.
///
/// When the application is started with `cargo run`, there are no assets
/// next to the executable; the ones in the source tree are used instead.
pub fn asset_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let beside_exe = exe
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join(asset_dir_for(exe.as_deref())));
    let in_source_tree = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(|dir| PathBuf::from(dir).join("..").join("..").join("assets"));
    [beside_exe, in_source_tree]
        .into_iter()
        .flatten()
        .find(|dir| dir.is_dir())
}

fn asset_dir_for(exe: Option<&Path>) -> &'static str {
    let in_macos_bundle = exe
        .and_then(Path::parent)
        .is_some_and(|dir| dir.ends_with("Contents/MacOS"));
    if in_macos_bundle {
        "../Resources/assets"
    } else {
        "assets"
    }
}

fn data_dir_for(platform: Platform, env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    // An unset variable and an empty one mean the same thing. A relative
    // path is ignored, as the XDG specification requires.
    let absolute = |name: &str| {
        env(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = match platform {
        Platform::Linux => absolute("XDG_DATA_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".local").join("share")))?,
        Platform::MacOs => absolute("HOME")?
            .join("Library")
            .join("Application Support"),
        Platform::Windows => absolute("LOCALAPPDATA")?,
    };
    Some(base.join(DATA_DIR_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake environment made of `(name, value)` pairs.
    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    // The absolute paths below are Unix-style, so these tests only make
    // sense where such paths count as absolute.
    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::path::Path;

        #[test]
        fn linux_uses_the_default_data_folder() {
            let dir = data_dir_for(Platform::Linux, env(&[("HOME", "/home/rider")]));
            assert_eq!(
                dir.as_deref(),
                Some(Path::new("/home/rider/.local/share/EkagenCycling"))
            );
        }

        #[test]
        fn linux_prefers_xdg_data_home() {
            let dir = data_dir_for(
                Platform::Linux,
                env(&[("HOME", "/home/rider"), ("XDG_DATA_HOME", "/data")]),
            );
            assert_eq!(dir.as_deref(), Some(Path::new("/data/EkagenCycling")));
        }

        #[test]
        fn linux_ignores_an_empty_or_relative_xdg_data_home() {
            for value in ["", "relative/path"] {
                let dir = data_dir_for(
                    Platform::Linux,
                    env(&[("HOME", "/home/rider"), ("XDG_DATA_HOME", value)]),
                );
                assert_eq!(
                    dir.as_deref(),
                    Some(Path::new("/home/rider/.local/share/EkagenCycling"))
                );
            }
        }

        #[test]
        fn macos_uses_application_support() {
            let dir = data_dir_for(Platform::MacOs, env(&[("HOME", "/Users/rider")]));
            assert_eq!(
                dir.as_deref(),
                Some(Path::new(
                    "/Users/rider/Library/Application Support/EkagenCycling"
                ))
            );
        }

        #[test]
        fn non_ascii_home_folders_are_kept() {
            // Home directories may contain non-ASCII characters (spec 8.4).
            let dir = data_dir_for(Platform::Linux, env(&[("HOME", "/home/自転車")]));
            assert_eq!(
                dir.as_deref(),
                Some(Path::new("/home/自転車/.local/share/EkagenCycling"))
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_local_app_data() {
        let dir = data_dir_for(
            Platform::Windows,
            env(&[("LOCALAPPDATA", r"C:\Users\rider\AppData\Local")]),
        );
        assert_eq!(
            dir.as_deref(),
            Some(std::path::Path::new(
                r"C:\Users\rider\AppData\Local\EkagenCycling"
            ))
        );
    }

    #[test]
    fn assets_are_next_to_the_executable_by_default() {
        assert_eq!(asset_dir_for(None), "assets");
        assert_eq!(
            asset_dir_for(Some(Path::new("/opt/ekagencycling/ekagencycling"))),
            "assets"
        );
    }

    #[test]
    fn assets_are_in_resources_inside_a_macos_bundle() {
        let exe = Path::new("/Applications/Ekagen Cycling.app/Contents/MacOS/ekagencycling");
        assert_eq!(asset_dir_for(Some(exe)), "../Resources/assets");
    }

    #[test]
    fn no_folder_without_the_needed_variables() {
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            assert_eq!(data_dir_for(platform, env(&[])), None);
        }
    }
}
