//! Log file output and panic recording (spec 13.6).
//!
//! The test machines have no development tools, so everything needed to
//! investigate a problem has to end up in a file the user can send back.
//!
//! One log file is kept per run. When the application starts, the log of the
//! previous run is renamed so that it survives one more launch.

use std::backtrace::Backtrace;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::panic::{self, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use bevy::app::App;
use bevy::log::tracing_subscriber::{self, Layer};
use bevy::log::{BoxedLayer, LogPlugin};

use crate::{build_info, paths};

/// The name of the log file of the current run.
pub const LOG_FILE_NAME: &str = "ekagencycling.log";

/// The name the previous run's log file is renamed to.
pub const PREVIOUS_LOG_FILE_NAME: &str = "ekagencycling.previous.log";

/// The log file of the current run, shared by the log layer and the panic
/// hook. Empty if the file could not be opened.
static LOG_FILE: OnceLock<LogFile> = OnceLock::new();

struct LogFile {
    path: PathBuf,
    file: Arc<Mutex<File>>,
}

/// Opens the log file and installs the panic hook.
///
/// Call this once, before the Bevy app is built. Failing to open the log file
/// is not fatal: the application keeps running and logs to the console only.
pub fn init() {
    match paths::log_dir().map(|dir| open_log_file(&dir)) {
        Some(Ok(log_file)) => {
            // `init` is called once, so the cell is still empty.
            let _ = LOG_FILE.set(log_file);
        }
        Some(Err(error)) => eprintln!("could not open the log file: {error}"),
        None => eprintln!("could not find a folder for the log file"),
    }
    install_panic_hook();
}

/// The path of the current log file, if one could be opened.
pub fn log_file_path() -> Option<&'static Path> {
    LOG_FILE.get().map(|log_file| log_file.path.as_path())
}

/// The Bevy log plugin, configured to also write to the log file.
pub fn plugin() -> LogPlugin {
    LogPlugin {
        custom_layer: file_layer,
        ..Default::default()
    }
}

/// Prepares `dir` and opens a fresh log file in it, keeping the previous one.
fn open_log_file(dir: &Path) -> std::io::Result<LogFile> {
    fs::create_dir_all(dir)?;
    let path = dir.join(LOG_FILE_NAME);
    if path.exists() {
        // Losing the previous log is acceptable; failing to start is not.
        let _ = fs::rename(&path, dir.join(PREVIOUS_LOG_FILE_NAME));
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&path)?;
    Ok(LogFile {
        path,
        file: Arc::new(Mutex::new(file)),
    })
}

/// A log layer that writes plain text (no colour codes) to the log file.
fn file_layer(_app: &mut App) -> Option<BoxedLayer> {
    let file = Arc::clone(&LOG_FILE.get()?.file);
    Some(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(move || SharedFile(Arc::clone(&file)))
            .boxed(),
    )
}

/// A handle to the log file that locks it for each write.
struct SharedFile(Arc<Mutex<File>>);

impl Write for SharedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        lock(&self.0).write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        lock(&self.0).flush()
    }
}

/// Locks the log file. If another thread panicked while holding the lock,
/// the file is still usable, so the poison flag is ignored.
fn lock(file: &Mutex<File>) -> std::sync::MutexGuard<'_, File> {
    file.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Records panics in the log file before handing over to the default hook.
///
/// The panic is written directly to the file rather than through the logger,
/// so it is recorded even if the panic happened inside the logger or before
/// the logger was set up.
fn install_panic_hook() {
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        if let Some(log_file) = LOG_FILE.get() {
            let report = panic_report(info, &Backtrace::force_capture());
            let mut file = lock(&log_file.file);
            let _ = file.write_all(report.as_bytes());
            let _ = file.flush();
        }
        default_hook(info);
    }));
}

fn panic_report(info: &PanicHookInfo<'_>, backtrace: &Backtrace) -> String {
    let thread = std::thread::current();
    format!(
        "\n===== PANIC =====\n{}\nthread: {}\n{info}\nbacktrace:\n{backtrace}\n=================\n",
        build_info::summary(),
        thread.name().unwrap_or("<unnamed>"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// A folder under the system temp directory that is removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ekagencycling-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read(path: &Path) -> String {
        let mut text = String::new();
        File::open(path)
            .expect("the file exists")
            .read_to_string(&mut text)
            .expect("the file is UTF-8");
        text
    }

    #[test]
    fn creates_missing_folders() {
        let temp = TempDir::new("create");
        let dir = temp.0.join("nested").join("logs");

        let log_file = open_log_file(&dir).expect("the log file opens");

        assert_eq!(log_file.path, dir.join(LOG_FILE_NAME));
        assert!(log_file.path.is_file());
    }

    #[test]
    fn keeps_the_previous_log() {
        let temp = TempDir::new("rotate");
        let dir = &temp.0;

        let first = open_log_file(dir).expect("the first log file opens");
        first
            .file
            .lock()
            .expect("the lock is free")
            .write_all(b"first run")
            .expect("the write succeeds");
        drop(first);

        let second = open_log_file(dir).expect("the second log file opens");

        assert_eq!(read(&dir.join(PREVIOUS_LOG_FILE_NAME)), "first run");
        assert_eq!(read(&second.path), "");
    }

    #[test]
    fn works_in_a_folder_with_a_non_ascii_name() {
        let temp = TempDir::new("日本語");
        let dir = temp.0.join("ログ");

        let log_file = open_log_file(&dir).expect("the log file opens");

        assert!(log_file.path.is_file());
    }
}
