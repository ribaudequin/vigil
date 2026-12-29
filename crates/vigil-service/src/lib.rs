//! Refresh service. One worker thread fetches quotes on a timer and reports through a channel.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use vigil_core::{Asset, Quote};
use vigil_providers::backoff::Backoff;
use vigil_providers::{CoinGeckoClient, FetchError};

/// Event sent from the worker to the UI.
#[derive(Clone, Debug)]
pub enum Event {
    /// A refresh cycle started.
    RefreshStarted,
    /// Quotes were fetched (live from CoinGecko).
    Quotes(Vec<Quote>),
    /// A refresh cycle failed. The message is safe to show and log.
    RefreshFailed(String),
    /// A refresh cycle ended (success or failure).
    RefreshFinished,
}

enum Command {
    RefreshNow,
    Shutdown,
}

/// Handle to the refresh worker. Dropping it shuts the worker down.
pub struct Service {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    join: Option<JoinHandle<()>>,
}

impl Service {
    /// Start the worker. It refreshes immediately, then every `refresh_secs` seconds.
    pub fn start(assets: Vec<Asset>, refresh_secs: u64, api_key: Option<String>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let refresh = Duration::from_secs(refresh_secs.clamp(60, 600));
        let join = thread::Builder::new()
            .name("vigil-refresh".to_owned())
            .spawn(move || worker(assets, refresh, api_key, cmd_rx, event_tx))
            .ok();
        Self {
            tx: cmd_tx,
            rx: event_rx,
            join,
        }
    }

    /// Start a worker with a fake provider-free configuration (used by smoke tests).
    /// The worker exits when the service is dropped.
    pub fn start_idle() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let join = thread::Builder::new()
            .name("vigil-refresh-idle".to_owned())
            .spawn(move || {
                while let Ok(Command::RefreshNow) = cmd_rx.recv() {
                    let _ = event_tx.send(Event::RefreshStarted);
                    let _ = event_tx.send(Event::RefreshFinished);
                }
            })
            .ok();
        Self {
            tx: cmd_tx,
            rx: event_rx,
            join,
        }
    }

    /// Ask the worker to refresh immediately.
    pub fn refresh_now(&self) {
        let _ = self.tx.send(Command::RefreshNow);
    }

    /// Receive pending events without blocking.
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn worker(
    assets: Vec<Asset>,
    refresh: Duration,
    api_key: Option<String>,
    cmd_rx: Receiver<Command>,
    event_tx: Sender<Event>,
) {
    let client = CoinGeckoClient::new(api_key);
    let has_crypto = assets
        .iter()
        .any(|a| a.kind == vigil_core::AssetKind::Crypto);
    let mut backoff = Backoff::default();
    let mut next_at = Instant::now();

    loop {
        // Wait until the next scheduled refresh, serving manual commands meanwhile.
        loop {
            let now = Instant::now();
            let wait_until = if backoff.allows(now) {
                next_at
            } else {
                now + backoff.remaining(now)
            };
            if now >= wait_until {
                break;
            }
            let timeout = wait_until.saturating_duration_since(now);
            match cmd_rx.recv_timeout(timeout) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Command::RefreshNow) => {
                    // Manual refresh runs as soon as the backoff permits.
                    next_at = Instant::now();
                    if !backoff.allows(Instant::now()) {
                        let _ = event_tx.send(Event::RefreshFailed(
                            "Rate limited; waiting before the next refresh".to_owned(),
                        ));
                        let _ = event_tx.send(Event::RefreshFinished);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }

        let now = Instant::now();
        if !backoff.allows(now) {
            continue;
        }
        let _ = event_tx.send(Event::RefreshStarted);
        if has_crypto {
            match client.fetch(&assets) {
                Ok(outcome) => {
                    backoff.on_success();
                    if !outcome.missing.is_empty() {
                        log::warn!(
                            "CoinGecko response missing configured assets: {}",
                            outcome.missing.join(", ")
                        );
                    }
                    if !outcome.quotes.is_empty() {
                        let _ = event_tx.send(Event::Quotes(outcome.quotes));
                    }
                }
                Err(err) => {
                    let wait = record_failure(&mut backoff, now, &err);
                    log::warn!(
                        "CoinGecko refresh failed: {}; next attempt in {} s",
                        err.message,
                        wait.as_secs()
                    );
                    let _ = event_tx.send(Event::RefreshFailed(err.message));
                }
            }
        } else {
            backoff.on_success();
        }
        let _ = event_tx.send(Event::RefreshFinished);
        next_at = Instant::now() + refresh;
        // Honour the backoff pushed by a failure.
        let now = Instant::now();
        if !backoff.allows(now) {
            next_at = now + backoff.remaining(now);
        }

        // Handle any commands queued while fetching.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Command::Shutdown => return,
                Command::RefreshNow => next_at = Instant::now(),
            }
        }
    }
}

fn record_failure(backoff: &mut Backoff, now: Instant, err: &FetchError) -> Duration {
    let retry_after = if err.is_rate_limited() {
        err.retry_after_secs
    } else {
        None
    };
    backoff.on_failure(now, retry_after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vigil_core::AssetKind;

    #[test]
    fn idle_service_answers_refresh_and_shuts_down() {
        let service = Service::start_idle();
        service.refresh_now();
        let mut started = false;
        for _ in 0..100 {
            match service.try_recv() {
                Some(Event::RefreshStarted) => started = true,
                Some(Event::RefreshFinished) => break,
                _ => thread::sleep(Duration::from_millis(5)),
            }
        }
        assert!(started);
        drop(service);
    }

    #[test]
    fn failure_recording_uses_retry_after_only_for_429() {
        let now = Instant::now();
        let mut backoff = Backoff::default();
        let err = FetchError {
            status: Some(429),
            retry_after_secs: Some(200),
            message: "limited".into(),
        };
        assert_eq!(
            record_failure(&mut backoff, now, &err),
            Duration::from_secs(200)
        );

        let mut backoff = Backoff::default();
        let err = FetchError {
            status: Some(500),
            retry_after_secs: Some(200),
            message: "boom".into(),
        };
        assert_eq!(
            record_failure(&mut backoff, now, &err),
            Duration::from_secs(60)
        );
    }

    #[test]
    fn stock_only_assets_do_not_hit_network() {
        let assets = vec![Asset {
            key: "AMD".into(),
            symbol: "AMD".into(),
            name: "AMD".into(),
            kind: AssetKind::UsStock,
            provider_id: "AMD".into(),
        }];
        let service = Service::start(assets, 60, None);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut finished = false;
        while Instant::now() < deadline {
            if let Some(Event::RefreshFinished) = service.try_recv() {
                finished = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(finished);
        drop(service);
    }
}
