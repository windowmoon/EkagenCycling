//! A Bluetooth availability probe.
//!
//! The probe looks for a Bluetooth adapter and runs one short scan. It exists
//! so that a packaged build can be checked on a test machine before any real
//! device support is written. In particular, starting a scan is what makes
//! macOS show its Bluetooth permission dialog, and we need to know whether
//! that dialog appears for an ad-hoc signed application.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use btleplug::api::{Central, Manager as _, ScanFilter};
use btleplug::platform::Manager;

/// How long the probe scans before it reports what it found.
pub const SCAN_DURATION: Duration = Duration::from_secs(5);

/// Progress reported by the probe, in the order it happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeEvent {
    /// No Bluetooth adapter was found.
    NoAdapter,
    /// An adapter was found. The string describes it and is meant for logs.
    AdapterFound(String),
    /// A scan was started successfully.
    ScanStarted,
    /// The scan ended. Carries the number of devices seen.
    ScanFinished { devices: usize },
    /// Something failed. The string is the error message.
    Failed(String),
}

impl ProbeEvent {
    /// Whether this event is the last one the probe will send.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::NoAdapter | Self::ScanFinished { .. } | Self::Failed(_)
        )
    }
}

/// Starts the probe on a background thread and returns the receiving end of
/// its event channel.
///
/// The channel closes once the probe is done. The caller is expected to poll
/// it with `try_recv` and never block on it.
pub fn spawn() -> Receiver<ProbeEvent> {
    let (tx, rx) = mpsc::channel();
    let spawned = thread::Builder::new()
        .name("bluetooth-probe".into())
        .spawn({
            let tx = tx.clone();
            move || run_blocking(&tx)
        });
    if let Err(error) = spawned {
        // The receiver may already be gone; there is nobody left to tell.
        let _ = tx.send(ProbeEvent::Failed(format!(
            "could not start the probe thread: {error}"
        )));
    }
    rx
}

fn run_blocking(tx: &Sender<ProbeEvent>) {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let _ = tx.send(ProbeEvent::Failed(format!(
                "could not start the async runtime: {error}"
            )));
            return;
        }
    };
    if let Err(error) = runtime.block_on(run(tx)) {
        let _ = tx.send(ProbeEvent::Failed(error.to_string()));
    }
}

async fn run(tx: &Sender<ProbeEvent>) -> Result<(), btleplug::Error> {
    let manager = Manager::new().await?;
    let adapters = manager.adapters().await?;
    let Some(adapter) = adapters.into_iter().next() else {
        let _ = tx.send(ProbeEvent::NoAdapter);
        return Ok(());
    };

    let description = adapter
        .adapter_info()
        .await
        .unwrap_or_else(|error| format!("unknown adapter ({error})"));
    let _ = tx.send(ProbeEvent::AdapterFound(description));

    adapter.start_scan(ScanFilter::default()).await?;
    let _ = tx.send(ProbeEvent::ScanStarted);

    tokio::time::sleep(SCAN_DURATION).await;

    let devices = adapter.peripherals().await?.len();
    // A failure to stop the scan does not change what the probe found.
    let _ = adapter.stop_scan().await;
    let _ = tx.send(ProbeEvent::ScanFinished { devices });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_terminal_events_are_final() {
        assert!(ProbeEvent::NoAdapter.is_final());
        assert!(ProbeEvent::ScanFinished { devices: 0 }.is_final());
        assert!(ProbeEvent::Failed("x".into()).is_final());
        assert!(!ProbeEvent::AdapterFound("x".into()).is_final());
        assert!(!ProbeEvent::ScanStarted.is_final());
    }
}
