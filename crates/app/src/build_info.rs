//! Facts about this build, shown in the log file and on the diagnostic screen.

/// The display name of the application.
pub const APP_NAME: &str = "Ekagen Cycling";

/// The application version, from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The Git commit the binary was built from, or `"unknown"`.
pub const GIT_COMMIT: &str = env!("EKAGEN_GIT_COMMIT");

/// A one-line description of the build, for example
/// `Ekagen Cycling 0.1.0 (0123456789ab) on linux/x86_64`.
pub fn summary() -> String {
    format!(
        "{APP_NAME} {VERSION} ({GIT_COMMIT}) on {}/{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_names_the_app_version_and_commit() {
        let summary = summary();
        assert!(summary.starts_with("Ekagen Cycling "));
        assert!(summary.contains(VERSION));
        assert!(summary.contains(GIT_COMMIT));
    }

    #[test]
    fn commit_is_never_empty() {
        assert!(!GIT_COMMIT.is_empty());
    }
}
