//! Crypto lane, stock lane and low-priority job queue for seeds and explicit backfill.
//!
//! All time is injected as Unix seconds (`now`), so tests advance a manual clock with no
//! sleeps and no network. Blocking provider calls happen only in the worker loops.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::Utc;
use vigil_core::{Asset, AssetKind, Bar, INTERVAL_1H, Quote};
use vigil_persistence::Store;
use vigil_providers::FetchError;

use super::health::{lock_health, provider_ready_at};
use super::{EventSink, ProviderHealth, emit};
use crate::alerts::AlertEngine;
use crate::provider::Provider;
use crate::{BackfillResult, Event};

pub(super) const SOURCE_COINGECKO: &str = "coingecko";
/// Yahoo calls stay sequential across the stock lane and jobs.
pub(super) const STOCK_CALL_GAP_SECS: i64 = 1;
/// Remaining stock symbols wait for the next cycle after this budget.
pub(super) const STOCK_CYCLE_BUDGET_SECS: i64 = 45;
/// Service prune cadence from `PLAN.md`.
pub(super) const PRUNE_INTERVAL_SECS: i64 = 86_400;

/// Timing knobs that differ between production and deterministic tests.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LaneConfig {
    pub(crate) refresh_secs: i64,
    pub(crate) jitter_secs: i64,
    pub(crate) startup_jitter_secs: i64,
    /// Current Unix time, read after a blocking provider call to pace the next request.
    pub(crate) clock: fn() -> i64,
}

fn wall_clock() -> i64 {
    Utc::now().timestamp()
}

impl LaneConfig {
    pub(crate) fn production(refresh_secs: u64) -> Self {
        Self {
            refresh_secs: refresh_secs.clamp(60, 600) as i64,
            jitter_secs: 5,
            startup_jitter_secs: 2,
            clock: wall_clock,
        }
    }

    #[cfg(test)]
    pub(crate) fn test() -> Self {
        Self::test_with_clock(|| 0)
    }

    #[cfg(test)]
    pub(crate) fn test_with_clock(clock: fn() -> i64) -> Self {
        Self {
            refresh_secs: 60,
            jitter_secs: 0,
            startup_jitter_secs: 0,
            clock,
        }
    }
}

/// Small deterministic jitter generator; production seeds it from the clock and pid.
pub(super) struct Jitter(u64);

impl Jitter {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    pub(super) fn range(&mut self, range: i64) -> i64 {
        if range <= 0 {
            return 0;
        }
        let span = (range * 2 + 1) as u64;
        (self.next_u64() % span) as i64 - range
    }

    pub(super) fn upto(&mut self, max: i64) -> i64 {
        if max <= 0 {
            return 0;
        }
        (self.next_u64() % (max as u64 + 1)) as i64
    }
}

pub(super) fn lock_store(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|err| err.into_inner())
}

/// Shared stop flag. The service sets it when it is dropped (for example on a configuration
/// reload), so an old worker that is still finishing a provider request cannot write quotes,
/// bars, seed markers or prune results to the shared store.
pub(super) fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst)
}

/// Lock the shared store for a write, unless the worker was cancelled.
///
/// The flag is checked before and after taking the lock: once the service is dropped, no
/// later write can start. A write already inside the critical section finishes first, which
/// is before the drop and therefore part of the old service's own work.
pub(super) fn store_lock<'a>(
    store: &'a Arc<Mutex<Store>>,
    cancel: &AtomicBool,
) -> Option<MutexGuard<'a, Store>> {
    if is_cancelled(cancel) {
        return None;
    }
    let guard = lock_store(store);
    if is_cancelled(cancel) {
        return None;
    }
    Some(guard)
}

pub(super) fn due_at(
    manual_since: Option<i64>,
    last_started_at: Option<i64>,
    next_at: i64,
    refresh_secs: i64,
) -> i64 {
    match manual_since {
        Some(requested) => requested
            .max(last_started_at.map_or(requested, |last| last.saturating_add(refresh_secs))),
        None => next_at,
    }
}

fn hour_ts(ts: i64) -> i64 {
    ts.div_euclid(INTERVAL_1H) * INTERVAL_1H
}

pub(super) fn stock_seed_key(asset: &str) -> String {
    format!("stock_seed:{asset}")
}

pub(super) fn crypto_seed_key(asset: &str) -> String {
    format!("crypto_seed:{asset}")
}

pub(super) fn seed_done(store: &Store, key: &str) -> bool {
    store.get_meta(key).ok().flatten().is_some()
}

pub(super) fn mark_seed(
    store: &Arc<Mutex<Store>>,
    cancel: &AtomicBool,
    key: &str,
    now: i64,
) -> bool {
    let Some(mut guard) = store_lock(store, cancel) else {
        return false;
    };
    if let Err(err) = guard.set_meta(key, &now.to_string()) {
        log::warn!("writing seed marker {key} failed: {err}");
        false
    } else {
        true
    }
}

pub(super) fn save_bars(store: &Arc<Mutex<Store>>, cancel: &AtomicBool, bars: &[Bar]) -> bool {
    if bars.is_empty() {
        return true;
    }
    let Some(mut guard) = store_lock(store, cancel) else {
        return false;
    };
    if let Err(err) = guard.save_bars(bars) {
        log::warn!("saving bars failed: {err}");
        false
    } else {
        true
    }
}

pub(super) fn failure_result(err: FetchError) -> BackfillResult {
    if err.is_rate_limited() {
        BackfillResult::RateLimited(err.message)
    } else {
        BackfillResult::Error(err.message)
    }
}

#[derive(Clone, Copy, Debug)]
struct FormingHour {
    hour_ts: i64,
    close: f64,
}

/// Crypto lane: batched quotes and close-only 1h bars built from completed UTC hours.
pub(crate) struct CryptoLane<P> {
    provider: P,
    store: Arc<Mutex<Store>>,
    assets: Vec<Asset>,
    health: Arc<Mutex<ProviderHealth>>,
    cancel: Arc<AtomicBool>,
    config: LaneConfig,
    rng: Jitter,
    next_at: i64,
    last_started_at: Option<i64>,
    manual_since: Option<i64>,
    forming: BTreeMap<String, FormingHour>,
    events: Option<Arc<EventSink>>,
    alerts: AlertEngine,
}

impl<P: Provider> CryptoLane<P> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        provider: P,
        store: Arc<Mutex<Store>>,
        assets: Vec<Asset>,
        health: Arc<Mutex<ProviderHealth>>,
        cancel: Arc<AtomicBool>,
        config: LaneConfig,
        seed: u64,
        events: Option<Arc<EventSink>>,
        now: i64,
    ) -> Self {
        let mut rng = Jitter::new(seed);
        let start = rng.upto(config.startup_jitter_secs);
        let assets = assets
            .into_iter()
            .filter(|asset| asset.kind == AssetKind::Crypto)
            .collect();
        Self {
            provider,
            store,
            assets,
            health,
            cancel,
            config,
            rng,
            next_at: now.saturating_add(start),
            last_started_at: None,
            manual_since: None,
            forming: BTreeMap::new(),
            events,
            alerts: AlertEngine::disabled(),
        }
    }

    pub(crate) fn with_alerts(mut self, alerts: AlertEngine) -> Self {
        self.alerts = alerts;
        self
    }

    pub(crate) fn request_refresh(&mut self, now: i64) {
        if self.manual_since.is_none() {
            self.manual_since = Some(now);
        }
    }

    /// Whether the service that owns this lane was dropped; a cancelled lane writes nothing.
    pub(crate) fn cancelled(&self) -> bool {
        is_cancelled(&self.cancel)
    }

    /// Run due work and return the next Unix second when this lane should run again.
    pub(crate) fn tick(&mut self, now: i64) -> i64 {
        if self.cancelled() {
            return now.saturating_add(1);
        }
        self.flush_forming(now);
        let due = due_at(
            self.manual_since,
            self.last_started_at,
            self.next_at,
            self.config.refresh_secs,
        );
        if now >= due && lock_health(&self.health).allows(now) {
            self.run_cycle(now);
        }
        self.next_wake(now)
    }

    fn run_cycle(&mut self, now: i64) {
        self.manual_since = None;
        self.last_started_at = Some(now);
        emit(&self.events, Event::RefreshStarted);
        match self.provider.crypto_quotes(&self.assets) {
            Ok(outcome) => {
                lock_health(&self.health).on_success();
                if !outcome.missing.is_empty() {
                    log::warn!(
                        "CoinGecko response missing configured assets: {}",
                        outcome.missing.join(", ")
                    );
                }
                if !outcome.quotes.is_empty() {
                    let saved = match store_lock(&self.store, &self.cancel) {
                        Some(mut store) => store.save_quotes(&outcome.quotes, now),
                        None => return,
                    };
                    if let Err(err) = saved {
                        log::warn!("saving crypto quotes failed: {err}");
                    }
                    if self.cancelled() {
                        return;
                    }
                    self.record_quotes(now, &outcome.quotes);
                    if let Some(mut store) = store_lock(&self.store, &self.cancel) {
                        for quote in &outcome.quotes {
                            self.alerts.evaluate_quote(&mut store, quote, now);
                        }
                    }
                    emit(&self.events, Event::Quotes(outcome.quotes));
                }
            }
            Err(err) => {
                lock_health(&self.health).on_failure(now, &err);
                log::warn!("CoinGecko refresh failed: {}", err.message);
                emit(&self.events, Event::RefreshFailed(err.message));
            }
        }
        emit(&self.events, Event::RefreshFinished);
        // Flush once per crypto cycle, including empty or failed cycles so a
        // pending notification retry still runs.
        let alert_events = self.alerts.finish_cycle();
        if !alert_events.is_empty() {
            emit(&self.events, Event::Alerts(alert_events));
        }
        let jitter = self.rng.range(self.config.jitter_secs);
        self.next_at = now
            .saturating_add(self.config.refresh_secs)
            .saturating_add(jitter);
    }

    /// Keep the latest quote of the current UTC hour only after the crypto hourly seed exists.
    fn record_quotes(&mut self, now: i64, quotes: &[Quote]) {
        let store = lock_store(&self.store);
        for quote in quotes {
            if !seed_done(&store, &crypto_seed_key(&quote.asset)) {
                continue;
            }
            let ts = if quote.quote_ts > 0 {
                quote.quote_ts.min(now)
            } else {
                now
            };
            let hour = hour_ts(ts);
            match self.forming.get_mut(&quote.asset) {
                Some(existing) if hour < existing.hour_ts => {}
                Some(existing) => {
                    existing.hour_ts = hour;
                    existing.close = quote.price;
                }
                None => {
                    self.forming.insert(
                        quote.asset.clone(),
                        FormingHour {
                            hour_ts: hour,
                            close: quote.price,
                        },
                    );
                }
            }
        }
    }

    fn flush_forming(&mut self, now: i64) {
        let due: Vec<(String, i64)> = self
            .forming
            .iter()
            .filter(|(_, forming)| now >= forming.hour_ts.saturating_add(INTERVAL_1H))
            .map(|(asset, forming)| (asset.clone(), forming.hour_ts))
            .collect();
        if due.is_empty() {
            return;
        }
        let Some(mut store) = store_lock(&self.store, &self.cancel) else {
            return;
        };
        let mut bars = Vec::new();
        let mut keys = Vec::new();
        let save_result = {
            for (asset, hour) in due {
                if !seed_done(&store, &crypto_seed_key(&asset)) {
                    continue;
                }
                let Some(forming) = self.forming.get(&asset) else {
                    continue;
                };
                if forming.hour_ts != hour {
                    continue;
                }
                bars.push(Bar {
                    asset: asset.clone(),
                    interval_seconds: INTERVAL_1H,
                    ts: hour,
                    open: None,
                    high: None,
                    low: None,
                    close: forming.close,
                    adj_close: forming.close,
                    volume: None,
                    currency: "USD".to_owned(),
                    source: SOURCE_COINGECKO.to_owned(),
                });
                keys.push(asset);
            }
            if bars.is_empty() {
                Ok(())
            } else {
                store.save_bars(&bars)
            }
        };
        drop(store);
        let saved = match save_result {
            Ok(()) => true,
            Err(err) => {
                log::warn!("saving crypto hourly bars failed: {err}");
                false
            }
        };
        // A failed write keeps the forming hour so the next tick retries it; only a saved
        // bar clears the entry.
        if saved {
            for key in keys {
                self.forming.remove(&key);
                emit(&self.events, Event::BarsUpdated { asset: key });
            }
        } else {
            log::warn!("keeping {} forming crypto hours for a retry", keys.len());
        }
    }

    #[cfg(test)]
    pub(crate) fn forming_len(&self) -> usize {
        self.forming.len()
    }

    fn next_wake(&self, now: i64) -> i64 {
        let mut wake = i64::MAX;
        for forming in self.forming.values() {
            let boundary = forming.hour_ts.saturating_add(INTERVAL_1H);
            wake = wake.min(if boundary > now { boundary } else { now + 1 });
        }
        let due = due_at(
            self.manual_since,
            self.last_started_at,
            self.next_at,
            self.config.refresh_secs,
        );
        let provider_at = provider_ready_at(&self.health, now);
        wake = wake.min(due.max(provider_at).max(now + 1));
        if wake == i64::MAX {
            now + 1
        } else {
            wake.max(now + 1)
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::super::StockLane;
    use super::*;
    use chrono::NaiveDate;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::mpsc::{self, Receiver};
    use vigil_providers::YahooRequest;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(crate) enum Call {
        CryptoQuotes,
        CryptoHistory(String),
        Stock(String, YahooRequest),
    }

    #[derive(Default)]
    pub(crate) struct FakeProvider {
        calls: RefCell<Vec<Call>>,
        crypto_quotes: RefCell<VecDeque<Result<vigil_providers::FetchOutcome, FetchError>>>,
        crypto_history: RefCell<VecDeque<Result<Vec<Bar>, FetchError>>>,
        stocks: RefCell<VecDeque<Result<vigil_providers::YahooOutcome, FetchError>>>,
    }

    impl FakeProvider {
        pub(crate) fn push_quotes(
            &self,
            result: Result<vigil_providers::FetchOutcome, FetchError>,
        ) {
            self.crypto_quotes.borrow_mut().push_back(result);
        }

        pub(crate) fn push_history(&self, result: Result<Vec<Bar>, FetchError>) {
            self.crypto_history.borrow_mut().push_back(result);
        }

        pub(crate) fn push_stock(&self, result: Result<vigil_providers::YahooOutcome, FetchError>) {
            self.stocks.borrow_mut().push_back(result);
        }

        pub(crate) fn calls(&self) -> Vec<Call> {
            self.calls.borrow().clone()
        }
    }

    impl Provider for FakeProvider {
        fn crypto_quotes(
            &self,
            _assets: &[Asset],
        ) -> Result<vigil_providers::FetchOutcome, FetchError> {
            self.calls.borrow_mut().push(Call::CryptoQuotes);
            self.crypto_quotes
                .borrow_mut()
                .pop_front()
                .expect("unexpected crypto quotes call")
        }

        fn crypto_history(&self, asset: &Asset, _now_ts: i64) -> Result<Vec<Bar>, FetchError> {
            self.calls
                .borrow_mut()
                .push(Call::CryptoHistory(asset.key.clone()));
            self.crypto_history
                .borrow_mut()
                .pop_front()
                .expect("unexpected crypto history call")
        }

        fn stock(
            &self,
            asset: &Asset,
            request: YahooRequest,
        ) -> Result<vigil_providers::YahooOutcome, FetchError> {
            self.calls
                .borrow_mut()
                .push(Call::Stock(asset.key.clone(), request));
            self.stocks
                .borrow_mut()
                .pop_front()
                .expect("unexpected stock call")
        }
    }

    pub(crate) fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        NaiveDate::from_ymd_opt(year, month, day)
            .expect("date")
            .and_hms_opt(hour, minute, 0)
            .expect("time")
            .and_utc()
            .timestamp()
    }

    pub(crate) fn stock(key: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: key.to_owned(),
            kind: AssetKind::UsStock,
            provider_id: key.to_owned(),
        }
    }

    pub(crate) fn crypto(key: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: key.to_owned(),
            kind: AssetKind::Crypto,
            provider_id: key.to_lowercase(),
        }
    }

    pub(crate) fn quote(asset: &Asset, price: f64, ts: i64, source: &str, currency: &str) -> Quote {
        Quote {
            asset: asset.key.clone(),
            source: source.to_owned(),
            symbol: asset.symbol.clone(),
            name: asset.name.clone(),
            currency: currency.to_owned(),
            price,
            change_24h: Some(0.0),
            change_percent_24h: Some(0.0),
            quote_ts: ts,
            delay_minutes: Some(0),
            volume: Some(10.0),
            day_high: Some(price),
            day_low: Some(price),
            sparkline: Vec::new(),
        }
    }

    pub(crate) fn stock_bar(asset: &str, interval_seconds: i64, ts: i64, close: f64) -> Bar {
        Bar {
            asset: asset.to_owned(),
            interval_seconds,
            ts,
            open: Some(close - 0.5),
            high: Some(close + 1.0),
            low: Some(close - 1.0),
            close,
            adj_close: close,
            volume: Some(10.0),
            currency: "USD".to_owned(),
            source: "yahoo".to_owned(),
        }
    }

    pub(crate) fn crypto_bar(asset: &str, ts: i64, close: f64) -> Bar {
        Bar {
            asset: asset.to_owned(),
            interval_seconds: INTERVAL_1H,
            ts,
            open: None,
            high: None,
            low: None,
            close,
            adj_close: close,
            volume: None,
            currency: "USD".to_owned(),
            source: SOURCE_COINGECKO.to_owned(),
        }
    }

    pub(crate) fn http_error(status: u16) -> FetchError {
        FetchError {
            status: Some(status),
            retry_after_secs: None,
            message: format!("HTTP {status}"),
        }
    }

    pub(crate) fn health() -> Arc<Mutex<ProviderHealth>> {
        Arc::new(Mutex::new(ProviderHealth::default()))
    }

    pub(crate) fn store() -> Arc<Mutex<Store>> {
        Arc::new(Mutex::new(Store::open_in_memory().expect("store")))
    }

    pub(crate) fn stock_lane(
        fake: &FakeProvider,
        store: Arc<Mutex<Store>>,
        assets: Vec<Asset>,
        config: LaneConfig,
        now: i64,
    ) -> (
        StockLane<&FakeProvider>,
        Receiver<Event>,
        Arc<Mutex<ProviderHealth>>,
    ) {
        let (tx, rx) = mpsc::sync_channel(64);
        let sink = Arc::new(EventSink::new(tx));
        let yahoo = health();
        let lane = StockLane::new(
            fake,
            store,
            assets,
            yahoo.clone(),
            health(),
            idle_cancel(),
            config,
            7,
            Some(sink),
            now,
        );
        (lane, rx, yahoo)
    }

    pub(crate) fn crypto_lane(
        fake: &FakeProvider,
        store: Arc<Mutex<Store>>,
        assets: Vec<Asset>,
        config: LaneConfig,
        now: i64,
    ) -> (CryptoLane<&FakeProvider>, Receiver<Event>) {
        let (tx, rx) = mpsc::sync_channel(64);
        let sink = Arc::new(EventSink::new(tx));
        let lane = CryptoLane::new(
            fake,
            store,
            assets,
            health(),
            idle_cancel(),
            config,
            9,
            Some(sink),
            now,
        );
        (lane, rx)
    }

    pub(crate) fn idle_cancel() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    pub(crate) fn backfill_results(rx: &Receiver<Event>) -> Vec<(String, BackfillResult)> {
        rx.try_iter()
            .filter_map(|event| match event {
                Event::BackfillFinished { asset, result } => Some((asset, result)),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn bars_updates(rx: &Receiver<Event>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|event| match event {
                Event::BarsUpdated { asset } => Some(asset),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;

    #[test]
    fn crypto_hour_bar_uses_last_quote_after_utc_hour_closes() {
        let btc = crypto("BTC");
        let store = store();
        lock_store(&store)
            .set_meta("crypto_seed:BTC", "1")
            .expect("marker");
        let fake = FakeProvider::default();
        let t0 = utc(2026, 1, 5, 10, 15);
        let t1 = utc(2026, 1, 5, 10, 30);
        let t2 = utc(2026, 1, 5, 10, 59);
        let t3 = utc(2026, 1, 5, 11, 0);
        for (ts, price) in [(t0, 100.0), (t1, 101.0), (t2, 102.0), (t3, 103.0)] {
            fake.push_quotes(Ok(vigil_providers::FetchOutcome {
                quotes: vec![quote(&btc, price, ts, SOURCE_COINGECKO, "USD")],
                missing: Vec::new(),
            }));
        }
        let (mut lane, rx) = crypto_lane(&fake, store.clone(), vec![btc], LaneConfig::test(), t0);
        lane.tick(t0);
        lane.tick(t1);
        lane.tick(t2);
        assert!(
            lock_store(&store)
                .load_bars("BTC", INTERVAL_1H)
                .expect("bars")
                .is_empty()
        );
        // Crossing 11:00 closes the 10:00 UTC hour with the last quote (102.0).
        lane.tick(t3);
        let guard = lock_store(&store);
        let bars = guard.load_bars("BTC", INTERVAL_1H).expect("bars");
        assert_eq!(bars.len(), 1);
        let bar = &bars[0];
        assert_eq!(bar.ts, utc(2026, 1, 5, 10, 0));
        assert_eq!(bar.interval_seconds, INTERVAL_1H);
        assert_eq!(bar.open, None);
        assert_eq!(bar.high, None);
        assert_eq!(bar.low, None);
        assert_eq!(bar.close, 102.0);
        assert_eq!(bar.adj_close, 102.0);
        assert_eq!(bar.volume, None);
        assert_eq!(bar.currency, "USD");
        assert_eq!(bar.source, SOURCE_COINGECKO);
        drop(guard);
        assert_eq!(bars_updates(&rx), vec!["BTC".to_owned()]);
        assert_eq!(fake.calls().len(), 4);
    }

    #[test]
    fn crypto_hours_are_not_written_before_hourly_seed_or_before_hour_closes() {
        let btc = crypto("BTC");
        let store = store();
        let fake = FakeProvider::default();
        let t0 = utc(2026, 1, 5, 10, 15);
        let t1 = utc(2026, 1, 5, 11, 0);
        fake.push_quotes(Ok(vigil_providers::FetchOutcome {
            quotes: vec![quote(&btc, 100.0, t0, SOURCE_COINGECKO, "USD")],
            missing: Vec::new(),
        }));
        fake.push_quotes(Ok(vigil_providers::FetchOutcome::default()));
        let (mut lane, _rx) = crypto_lane(&fake, store.clone(), vec![btc], LaneConfig::test(), t0);
        lane.tick(t0);
        lane.tick(t1);
        assert!(
            lock_store(&store)
                .load_bars("BTC", INTERVAL_1H)
                .expect("bars")
                .is_empty()
        );
    }

    #[test]
    fn failed_bar_save_keeps_the_forming_hour_for_a_retry() {
        let dir = std::env::temp_dir().join(format!("vigil-forming-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("vigil.db");
        {
            let mut writable = Store::open(&path).expect("open");
            writable
                .set_meta(&crypto_seed_key("BTC"), "1")
                .expect("seed marker");
        }
        // Read-only store: saving the hourly bar must fail.
        let store = Arc::new(Mutex::new(Store::open_read_only(&path).expect("read only")));
        let btc = crypto("BTC");
        let now = utc(2026, 1, 5, 12, 5);
        let fake = FakeProvider::default();
        fake.push_quotes(Ok(vigil_providers::FetchOutcome {
            quotes: vec![quote(&btc, 100.0, now, SOURCE_COINGECKO, "USD")],
            missing: Vec::new(),
        }));
        fake.push_quotes(Ok(vigil_providers::FetchOutcome::default()));
        let config = LaneConfig::test();
        let mut lane = CryptoLane::new(
            &fake,
            store.clone(),
            vec![btc],
            health(),
            idle_cancel(),
            config,
            9,
            None,
            now,
        );
        lane.tick(now);
        assert_eq!(lane.forming_len(), 1);

        // The hour is complete and the write fails; the entry must stay for the next tick.
        lane.tick(now + 3_600);
        assert_eq!(lane.forming_len(), 1);
        assert_eq!(
            lock_store(&store)
                .load_bars("BTC", INTERVAL_1H)
                .expect("bars")
                .len(),
            0
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
