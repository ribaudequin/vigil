//! Refresh service: separate crypto and stock lanes, a low-priority job queue for seeds and
//! explicit backfill, shared SQLite storage and an event channel for the UI.

mod alerts;
mod provider;
mod scheduler;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use vigil_core::{Asset, Config, Quote};
use vigil_persistence::Store;

use alerts::AlertEngine;
pub use alerts::{AlertFormatter, Notifier, RecordingNotifier, SUMMARY_MAX_LINES};
use provider::{LiveProvider, Provider};
use scheduler::{
    CryptoLane, EVENT_QUEUE_CAPACITY, EventSink, LaneConfig, ProviderHealth, StockLane,
};

/// Result of one explicit backfill request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackfillResult {
    /// Number of bars saved (daily + hourly for stocks).
    Success(usize),
    /// The provider returned no bars.
    Empty,
    /// Provider rate limit; the message is safe to show and log.
    RateLimited(String),
    /// Other provider or storage error; safe to show and log.
    Error(String),
}

impl BackfillResult {
    /// Clear English message used by logs and later localized in the UI.
    pub fn message(&self) -> String {
        match self {
            Self::Success(count) => format!("Backfill complete: {count} bars saved"),
            Self::Empty => "Backfill returned no bars".to_owned(),
            Self::RateLimited(detail) => format!("Backfill rate limited: {detail}"),
            Self::Error(detail) => format!("Backfill failed: {detail}"),
        }
    }
}

/// Event sent from the workers to the UI.
#[derive(Clone, Debug)]
pub enum Event {
    /// A refresh cycle started.
    RefreshStarted,
    /// Quotes were fetched and saved.
    Quotes(Vec<Quote>),
    /// Bars were saved for one asset (seed or hourly close).
    BarsUpdated {
        /// Uppercase asset key.
        asset: String,
    },
    /// One explicit backfill finished with a success or error result.
    BackfillFinished {
        /// Uppercase asset key.
        asset: String,
        /// Outcome of the request.
        result: BackfillResult,
    },
    /// A refresh cycle failed. The message is safe to show and log.
    RefreshFailed(String),
    /// A refresh cycle ended (success or failure).
    RefreshFinished,
    /// Alerts that fired during one refresh cycle (for the in-app toast).
    Alerts(Vec<vigil_core::alerts::AlertEvent>),
}

enum CryptoCommand {
    RefreshNow,
    Shutdown,
}

enum StockCommand {
    RefreshNow,
    Backfill(String),
    Shutdown,
}

/// Handle to the background lanes and job queue. Dropping it shuts every worker down.
///
/// Worker threads are detached on purpose: they can be inside a blocking provider request
/// (up to 15 s), so the UI thread never joins them. A worker finishes the call in flight,
/// sees `Shutdown`, and then exits with its own store handle. The shared `cancel` flag stops
/// the old lanes from writing to the store as soon as the service is dropped.
pub struct Service {
    crypto_tx: Option<Sender<CryptoCommand>>,
    stock_tx: Option<Sender<StockCommand>>,
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl Service {
    /// Start the crypto lane and the stock lane/job queue.
    ///
    /// Both share `store`; the service saves quotes, bars, seed markers and runs prune.
    pub fn start(
        assets: Vec<Asset>,
        refresh_secs: u64,
        api_key: Option<String>,
        store: Arc<Mutex<Store>>,
        alert_config: Config,
        notifier: Option<Arc<dyn Notifier>>,
        formatter: Option<AlertFormatter>,
    ) -> Self {
        let (event_tx, event_rx) = mpsc::sync_channel::<Event>(EVENT_QUEUE_CAPACITY);
        let (crypto_tx, crypto_rx) = mpsc::channel::<CryptoCommand>();
        let (stock_tx, stock_rx) = mpsc::channel::<StockCommand>();
        let now = now_ts();
        let config = LaneConfig::production(refresh_secs);
        let yahoo_health = Arc::new(Mutex::new(ProviderHealth::default()));
        let crypto_health = Arc::new(Mutex::new(ProviderHealth::default()));
        let crypto_store = Arc::clone(&store);
        let stock_store = Arc::clone(&store);
        let format_line: AlertFormatter =
            formatter.unwrap_or_else(|| Arc::new(|event| event.message.clone()));
        let crypto_alerts = AlertEngine::new(&alert_config, notifier.clone())
            .with_formatter(Arc::clone(&format_line));
        let stock_alerts = AlertEngine::new(&alert_config, notifier).with_formatter(format_line);
        let events = Arc::new(EventSink::new(event_tx));
        let crypto_events = Arc::clone(&events);
        let stock_events = events;
        let crypto_assets = assets.clone();
        let stock_assets = assets;
        let crypto_api_key = api_key.clone();
        let stock_crypto_health = Arc::clone(&crypto_health);
        let cancel = Arc::new(AtomicBool::new(false));
        let crypto_cancel = Arc::clone(&cancel);
        let stock_cancel = Arc::clone(&cancel);

        thread::Builder::new()
            .name("vigil-crypto".to_owned())
            .spawn(move || {
                let lane = CryptoLane::new(
                    LiveProvider::new(crypto_api_key),
                    crypto_store,
                    crypto_assets,
                    crypto_health,
                    crypto_cancel,
                    config,
                    jitter_seed(1),
                    Some(crypto_events),
                    now,
                )
                .with_alerts(crypto_alerts);
                crypto_loop(lane, crypto_rx);
            })
            .ok();

        thread::Builder::new()
            .name("vigil-stocks".to_owned())
            .spawn(move || {
                let lane = StockLane::new(
                    LiveProvider::new(api_key),
                    stock_store,
                    stock_assets,
                    yahoo_health,
                    stock_crypto_health,
                    stock_cancel,
                    config,
                    jitter_seed(2),
                    Some(stock_events),
                    now,
                )
                .with_alerts(stock_alerts);
                stock_loop(lane, stock_rx);
            })
            .ok();

        Self {
            crypto_tx: Some(crypto_tx),
            stock_tx: Some(stock_tx),
            rx: event_rx,
            cancel,
        }
    }

    /// Start a worker with a fake provider-free configuration (used by smoke tests).
    /// The worker exits when the service is dropped.
    pub fn start_idle() -> Self {
        let (event_tx, event_rx) = mpsc::sync_channel::<Event>(EVENT_QUEUE_CAPACITY);
        let events = Arc::new(EventSink::new(event_tx));
        let (stock_tx, stock_rx) = mpsc::channel::<StockCommand>();
        thread::Builder::new()
            .name("vigil-refresh-idle".to_owned())
            .spawn(move || {
                while let Ok(command) = stock_rx.recv() {
                    match command {
                        StockCommand::RefreshNow => {
                            events.send(Event::RefreshStarted);
                            events.send(Event::RefreshFinished);
                        }
                        StockCommand::Backfill(asset) => {
                            events.send(Event::BackfillFinished {
                                asset,
                                result: BackfillResult::Empty,
                            });
                        }
                        StockCommand::Shutdown => return,
                    }
                }
            })
            .ok();
        Self {
            crypto_tx: None,
            stock_tx: Some(stock_tx),
            rx: event_rx,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Ask both lanes to refresh as soon as their interval allows (one pending request per lane).
    pub fn refresh_now(&self) {
        if let Some(tx) = &self.crypto_tx {
            let _ = tx.send(CryptoCommand::RefreshNow);
        }
        if let Some(tx) = &self.stock_tx {
            let _ = tx.send(StockCommand::RefreshNow);
        }
    }

    /// Queue one explicit backfill for a watchlist asset.
    pub fn backfill(&self, asset_key: &str) {
        if let Some(tx) = &self.stock_tx {
            let _ = tx.send(StockCommand::Backfill(asset_key.to_owned()));
        }
    }

    /// Receive pending events without blocking.
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Set the flag first: a lane that is finishing a provider call checks it before every
        // store write, so an old worker cannot touch the shared store after the reload.
        self.cancel.store(true, Ordering::SeqCst);
        if let Some(tx) = &self.crypto_tx {
            let _ = tx.send(CryptoCommand::Shutdown);
        }
        if let Some(tx) = &self.stock_tx {
            let _ = tx.send(StockCommand::Shutdown);
        }
        // No join: the UI thread must not wait for a provider call in flight. Each worker
        // exits on `Shutdown` right after its current request returns.
    }
}

fn now_ts() -> i64 {
    Utc::now().timestamp()
}

fn jitter_seed(salt: u64) -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0);
    nanos ^ (u64::from(std::process::id()) << 32) ^ salt
}

fn crypto_loop<P: Provider>(mut lane: CryptoLane<P>, cmd_rx: Receiver<CryptoCommand>) {
    loop {
        if lane.cancelled() {
            return;
        }
        let now = now_ts();
        let wake = lane.tick(now);
        if lane.cancelled() {
            return;
        }
        let wait = wake.saturating_sub(now).max(1) as u64;
        match cmd_rx.recv_timeout(Duration::from_secs(wait)) {
            Ok(CryptoCommand::RefreshNow) => lane.request_refresh(now_ts()),
            Ok(CryptoCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

fn stock_loop<P: Provider>(mut lane: StockLane<P>, cmd_rx: Receiver<StockCommand>) {
    loop {
        if lane.cancelled() {
            return;
        }
        let now = now_ts();
        let wake = lane.tick(now);
        if lane.cancelled() {
            return;
        }
        let wait = wake.saturating_sub(now).max(1) as u64;
        match cmd_rx.recv_timeout(Duration::from_secs(wait)) {
            Ok(StockCommand::RefreshNow) => lane.request_refresh(now_ts()),
            Ok(StockCommand::Backfill(key)) => {
                if !lane.queue_backfill(&key) {
                    log::warn!("backfill ignored for unknown or duplicate asset: {key}");
                }
            }
            Ok(StockCommand::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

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
    fn idle_service_routes_backfill_result() {
        let service = Service::start_idle();
        service.backfill("AAPL");
        let mut result = None;
        for _ in 0..100 {
            if let Some(Event::BackfillFinished {
                asset,
                result: outcome,
            }) = service.try_recv()
            {
                result = Some((asset, outcome));
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(result, Some(("AAPL".to_owned(), BackfillResult::Empty)));
        drop(service);
    }
}
