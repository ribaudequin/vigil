//! Deterministic scheduler state for the crypto lane, stock lane and low-priority job queue.
//!
//! All time is injected as Unix seconds (`now`), so tests advance a manual clock with no
//! sleeps and no network. Blocking provider calls happen only in the worker loops.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};

use chrono::{DateTime, Utc};
use vigil_core::{
    Asset, AssetKind, Bar, INTERVAL_1H, Market, Quote, normalize_key, resample_complete_15m_to_1h,
};
use vigil_persistence::Store;
use vigil_providers::backoff::backoff_seconds;
use vigil_providers::{FetchError, YahooRequest};

use crate::provider::Provider;
use crate::{BackfillResult, Event};

const SOURCE_COINGECKO: &str = "coingecko";
/// Yahoo calls stay sequential across the stock lane and jobs.
const STOCK_CALL_GAP_SECS: i64 = 1;
/// Remaining stock symbols wait for the next cycle after this budget.
const STOCK_CYCLE_BUDGET_SECS: i64 = 45;
/// Service prune cadence from `PLAN.md`.
const PRUNE_INTERVAL_SECS: i64 = 86_400;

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

/// Per-provider failure state shared by the lane and the job queue.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProviderHealth {
    failures: u32,
    next_allowed: i64,
}

impl ProviderHealth {
    pub(crate) fn allows(&self, now: i64) -> bool {
        now >= self.next_allowed
    }

    pub(crate) fn on_success(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn on_failure(&mut self, now: i64, err: &FetchError) {
        self.failures = self.failures.saturating_add(1);
        if err.is_rate_limited() {
            // A 429 without `Retry-After` uses the shared schedule from `PLAN.md`: 60, 120,
            // then 300 s. A header value always wins.
            let retry = err
                .retry_after_secs
                .unwrap_or_else(|| backoff_seconds(self.failures))
                .clamp(1, 3600) as i64;
            self.next_allowed = self.next_allowed.max(now.saturating_add(retry));
        }
        // Three consecutive failures open the circuit for 60 s; the next allowed call is
        // the single probe, and a failed probe opens it again for another 60 s.
        if self.failures >= 3 {
            self.next_allowed = self.next_allowed.max(now.saturating_add(60));
        }
    }

    #[cfg(test)]
    pub(crate) fn failures(&self) -> u32 {
        self.failures
    }
}

/// Small deterministic jitter generator; production seeds it from the clock and pid.
struct Jitter(u64);

impl Jitter {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }

    fn range(&mut self, range: i64) -> i64 {
        if range <= 0 {
            return 0;
        }
        let span = (range * 2 + 1) as u64;
        (self.next_u64() % span) as i64 - range
    }

    fn upto(&mut self, max: i64) -> i64 {
        if max <= 0 {
            return 0;
        }
        (self.next_u64() % (max as u64 + 1)) as i64
    }
}

fn lock_store(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(|err| err.into_inner())
}

fn lock_health(health: &Mutex<ProviderHealth>) -> MutexGuard<'_, ProviderHealth> {
    health.lock().unwrap_or_else(|err| err.into_inner())
}

/// Shared stop flag. The service sets it when it is dropped (for example on a configuration
/// reload), so an old worker that is still finishing a provider request cannot write quotes,
/// bars, seed markers or prune results to the shared store.
fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst)
}

/// Lock the shared store for a write, unless the worker was cancelled.
///
/// The flag is checked before and after taking the lock: once the service is dropped, no
/// later write can start. A write already inside the critical section finishes first, which
/// is before the drop and therefore part of the old service's own work.
fn store_lock<'a>(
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

fn due_at(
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

fn provider_ready_at(health: &Mutex<ProviderHealth>, now: i64) -> i64 {
    let health = lock_health(health);
    if health.next_allowed > now {
        health.next_allowed
    } else {
        now
    }
}

fn emit(events: &Option<Sender<Event>>, event: Event) {
    if let Some(tx) = events {
        let _ = tx.send(event);
    }
}

fn hour_ts(ts: i64) -> i64 {
    ts.div_euclid(INTERVAL_1H) * INTERVAL_1H
}

fn stock_seed_key(asset: &str) -> String {
    format!("stock_seed:{asset}")
}

fn crypto_seed_key(asset: &str) -> String {
    format!("crypto_seed:{asset}")
}

fn seed_done(store: &Store, key: &str) -> bool {
    store.get_meta(key).ok().flatten().is_some()
}

fn mark_seed(store: &Arc<Mutex<Store>>, cancel: &AtomicBool, key: &str, now: i64) -> bool {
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

fn save_bars(store: &Arc<Mutex<Store>>, cancel: &AtomicBool, bars: &[Bar]) -> bool {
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

fn failure_result(err: FetchError) -> BackfillResult {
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
    events: Option<Sender<Event>>,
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
        events: Option<Sender<Event>>,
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
        }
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

#[derive(Clone, Debug)]
enum Job {
    StockSeed(Asset),
    CryptoSeed(Asset),
    StockBackfill(Asset),
    CryptoBackfill(Asset),
}

impl Job {
    fn is_crypto(&self) -> bool {
        matches!(self, Self::CryptoSeed(_) | Self::CryptoBackfill(_))
    }
}

struct BackfillPending {
    asset: Asset,
    daily_bars: Vec<Bar>,
}

/// Stock lane and low-priority job queue (stock/crypto seeds and explicit backfill).
pub(crate) struct StockLane<P> {
    provider: P,
    store: Arc<Mutex<Store>>,
    stock_assets: Vec<Asset>,
    all_assets: Vec<Asset>,
    yahoo_health: Arc<Mutex<ProviderHealth>>,
    crypto_health: Arc<Mutex<ProviderHealth>>,
    cancel: Arc<AtomicBool>,
    config: LaneConfig,
    rng: Jitter,
    next_at: i64,
    last_started_at: Option<i64>,
    manual_since: Option<i64>,
    queue: VecDeque<Asset>,
    cycle_started_at: Option<i64>,
    next_call_at: i64,
    backfills: VecDeque<Job>,
    seeds: VecDeque<Job>,
    active_backfill: Option<BackfillPending>,
    last_prune_at: i64,
    events: Option<Sender<Event>>,
}

impl<P: Provider> StockLane<P> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        provider: P,
        store: Arc<Mutex<Store>>,
        assets: Vec<Asset>,
        yahoo_health: Arc<Mutex<ProviderHealth>>,
        crypto_health: Arc<Mutex<ProviderHealth>>,
        cancel: Arc<AtomicBool>,
        config: LaneConfig,
        seed: u64,
        events: Option<Sender<Event>>,
        now: i64,
    ) -> Self {
        let mut rng = Jitter::new(seed);
        let start = rng.upto(config.startup_jitter_secs);
        let stock_assets = assets
            .iter()
            .filter(|asset| asset.kind != AssetKind::Crypto)
            .cloned()
            .collect();
        let seeds = {
            let store = lock_store(&store);
            let mut seeds = VecDeque::new();
            for asset in &assets {
                if asset.kind == AssetKind::Crypto {
                    if !seed_done(&store, &crypto_seed_key(&asset.key)) {
                        seeds.push_back(Job::CryptoSeed(asset.clone()));
                    }
                } else if !seed_done(&store, &stock_seed_key(&asset.key)) {
                    seeds.push_back(Job::StockSeed(asset.clone()));
                }
            }
            seeds
        };
        Self {
            provider,
            store,
            stock_assets,
            all_assets: assets,
            yahoo_health,
            crypto_health,
            cancel,
            config,
            rng,
            next_at: now.saturating_add(start),
            last_started_at: None,
            manual_since: None,
            queue: VecDeque::new(),
            cycle_started_at: None,
            next_call_at: now,
            backfills: VecDeque::new(),
            seeds,
            active_backfill: None,
            last_prune_at: now.saturating_sub(PRUNE_INTERVAL_SECS),
            events,
        }
    }

    pub(crate) fn request_refresh(&mut self, now: i64) {
        if self.manual_since.is_none() {
            self.manual_since = Some(now);
        }
    }

    /// Queue one explicit backfill for a watchlist asset. Returns false for unknown or duplicate requests.
    pub(crate) fn queue_backfill(&mut self, key: &str) -> bool {
        let key = normalize_key(key);
        let Some(asset) = self
            .all_assets
            .iter()
            .find(|asset| asset.key == key)
            .cloned()
        else {
            return false;
        };
        let job = if asset.kind == AssetKind::Crypto {
            Job::CryptoBackfill(asset.clone())
        } else {
            Job::StockBackfill(asset.clone())
        };
        let same = |queued: &Job| match (queued, &job) {
            (Job::StockBackfill(a), Job::StockBackfill(b))
            | (Job::CryptoBackfill(a), Job::CryptoBackfill(b)) => a.key == b.key,
            _ => false,
        };
        if self.backfills.iter().any(same) {
            return false;
        }
        if let Some(active) = &self.active_backfill
            && active.asset.key == asset.key
        {
            return false;
        }
        self.backfills.push_back(job);
        true
    }

    /// Whether the service that owns this lane was dropped; a cancelled lane writes nothing.
    pub(crate) fn cancelled(&self) -> bool {
        is_cancelled(&self.cancel)
    }

    /// Run due work and return the next Unix second when this lane/job queue should run again.
    pub(crate) fn tick(&mut self, now: i64) -> i64 {
        if self.cancelled() {
            return now.saturating_add(1);
        }
        self.maybe_prune(now);
        let yahoo_allows = lock_health(&self.yahoo_health).allows(now);
        let due = due_at(
            self.manual_since,
            self.last_started_at,
            self.next_at,
            self.config.refresh_secs,
        );
        if self.cycle_started_at.is_none() && due <= now && yahoo_allows {
            self.start_cycle(now);
        }
        if self.cycle_started_at.is_some() {
            self.advance_cycle(now);
            return self.next_wake(now);
        }
        self.advance_job(now);
        self.next_wake(now)
    }

    fn maybe_prune(&mut self, now: i64) {
        if now.saturating_sub(self.last_prune_at) < PRUNE_INTERVAL_SECS {
            return;
        }
        if let Some(mut store) = store_lock(&self.store, &self.cancel)
            && let Err(err) = store.prune(now)
        {
            log::warn!("scheduled prune failed: {err}");
        }
        self.last_prune_at = now;
    }

    /// Asset keys that have a cached quote right now, read from the store.
    ///
    /// The set is never cached in memory: prune and watchlist changes delete rows, and a stale
    /// key would keep a closed market from refreshing a symbol whose quote is gone.
    fn cached_quote_keys(&self) -> BTreeSet<String> {
        let Some(store) = store_lock(&self.store, &self.cancel) else {
            return BTreeSet::new();
        };
        match store.load_quotes() {
            Ok(quotes) => quotes.into_iter().map(|quote| quote.asset).collect(),
            Err(err) => {
                log::warn!("reading cached quotes failed: {err}");
                BTreeSet::new()
            }
        }
    }

    /// 1 s gap measured from when the provider call returned, not from the tick start.
    fn call_gap_after(&self, tick_now: i64) -> i64 {
        (self.config.clock)()
            .max(tick_now)
            .saturating_add(STOCK_CALL_GAP_SECS)
    }

    fn schedule_next_cycle(&mut self, now: i64) {
        let jitter = self.rng.range(self.config.jitter_secs);
        self.next_at = now
            .saturating_add(self.config.refresh_secs)
            .saturating_add(jitter);
    }

    fn start_cycle(&mut self, now: i64) {
        self.manual_since = None;
        self.last_started_at = Some(now);
        let now_dt = DateTime::<Utc>::from_timestamp(now, 0);
        let cached = self.cached_quote_keys();
        for asset in &self.stock_assets {
            let open = Market::for_kind(asset.kind)
                .is_some_and(|market| now_dt.is_some_and(|dt| market.is_open(dt)));
            if open || !cached.contains(&asset.key) {
                self.queue.push_back(asset.clone());
            }
        }
        if self.queue.is_empty() {
            self.schedule_next_cycle(now);
        } else {
            self.cycle_started_at = Some(now);
            emit(&self.events, Event::RefreshStarted);
        }
    }

    fn finish_cycle(&mut self, now: i64) {
        let was_active = self.cycle_started_at.take().is_some();
        self.queue.clear();
        self.schedule_next_cycle(now);
        if was_active {
            emit(&self.events, Event::RefreshFinished);
        }
    }

    fn advance_cycle(&mut self, now: i64) {
        let Some(started) = self.cycle_started_at else {
            return;
        };
        if now.saturating_sub(started) >= STOCK_CYCLE_BUDGET_SECS || self.queue.is_empty() {
            self.finish_cycle(now);
            return;
        }
        if !lock_health(&self.yahoo_health).allows(now) || now < self.next_call_at {
            return;
        }
        let Some(asset) = self.queue.pop_front() else {
            self.finish_cycle(now);
            return;
        };
        self.fetch_stock_quote(now, &asset);
        self.next_call_at = self.call_gap_after(now);
        if !lock_health(&self.yahoo_health).allows(now) || self.queue.is_empty() {
            self.finish_cycle(now);
        }
    }

    fn fetch_stock_quote(&mut self, now: i64, asset: &Asset) {
        match self.provider.stock(asset, YahooRequest::Quote) {
            Ok(outcome) => {
                lock_health(&self.yahoo_health).on_success();
                if let Some(quote) = outcome.quote {
                    let saved = match store_lock(&self.store, &self.cancel) {
                        Some(mut store) => store.save_quotes(std::slice::from_ref(&quote), now),
                        None => return,
                    };
                    if let Err(err) = saved {
                        log::warn!("saving stock quote for {} failed: {err}", asset.key);
                    }
                    emit(&self.events, Event::Quotes(vec![quote]));
                }
            }
            Err(err) => {
                lock_health(&self.yahoo_health).on_failure(now, &err);
                log::warn!("stock refresh failed for {}: {}", asset.key, err.message);
                emit(&self.events, Event::RefreshFailed(err.message));
            }
        }
    }

    fn advance_job(&mut self, now: i64) {
        if now < self.next_call_at {
            return;
        }
        if let Some(active) = self.active_backfill.take() {
            if !lock_health(&self.yahoo_health).allows(now) {
                self.active_backfill = Some(active);
                return;
            }
            self.run_backfill_hourly(now, active);
            self.next_call_at = self.call_gap_after(now);
            return;
        }
        let Some(job) = self.pick_job(now) else {
            return;
        };
        match job {
            Job::StockSeed(asset) => self.run_stock_seed(now, &asset),
            Job::CryptoSeed(asset) => self.run_crypto_seed(now, &asset),
            Job::StockBackfill(asset) => self.run_backfill_daily(now, &asset),
            Job::CryptoBackfill(asset) => self.run_crypto_backfill(now, &asset),
        }
        self.next_call_at = self.call_gap_after(now);
    }

    fn pick_job(&mut self, now: i64) -> Option<Job> {
        let (yahoo_ok, crypto_ok) = (
            lock_health(&self.yahoo_health).allows(now),
            lock_health(&self.crypto_health).allows(now),
        );
        let allowed = |job: &Job| {
            if job.is_crypto() { crypto_ok } else { yahoo_ok }
        };
        if let Some(index) = self.backfills.iter().position(allowed) {
            return self.backfills.remove(index);
        }
        if let Some(index) = self.seeds.iter().position(allowed) {
            return self.seeds.remove(index);
        }
        None
    }

    fn run_stock_seed(&mut self, now: i64, asset: &Asset) {
        match self.provider.stock(asset, YahooRequest::Seed) {
            Ok(outcome) => {
                lock_health(&self.yahoo_health).on_success();
                let mut ok = true;
                if let Some(quote) = outcome.quote {
                    let saved = match store_lock(&self.store, &self.cancel) {
                        Some(mut store) => store.save_quotes(std::slice::from_ref(&quote), now),
                        None => return,
                    };
                    match saved {
                        Ok(()) => {
                            emit(&self.events, Event::Quotes(vec![quote]));
                        }
                        Err(err) => {
                            log::warn!("saving seed quote for {} failed: {err}", asset.key);
                            ok = false;
                        }
                    }
                }
                let mut bars = outcome.bars;
                if let Some(market) = Market::for_kind(asset.kind) {
                    let mut hourly = resample_complete_15m_to_1h(market, &bars);
                    bars.append(&mut hourly);
                }
                if !save_bars(&self.store, &self.cancel, &bars) {
                    ok = false;
                }
                if ok && mark_seed(&self.store, &self.cancel, &stock_seed_key(&asset.key), now) {
                    emit(
                        &self.events,
                        Event::BarsUpdated {
                            asset: asset.key.clone(),
                        },
                    );
                    log::info!("stock seed stored for {} ({} bars)", asset.key, bars.len());
                }
            }
            Err(err) => {
                lock_health(&self.yahoo_health).on_failure(now, &err);
                log::warn!("stock seed failed for {}: {}", asset.key, err.message);
            }
        }
    }

    fn run_crypto_seed(&mut self, now: i64, asset: &Asset) {
        match self.provider.crypto_history(asset, now) {
            Ok(bars) => {
                lock_health(&self.crypto_health).on_success();
                if save_bars(&self.store, &self.cancel, &bars)
                    && mark_seed(&self.store, &self.cancel, &crypto_seed_key(&asset.key), now)
                {
                    emit(
                        &self.events,
                        Event::BarsUpdated {
                            asset: asset.key.clone(),
                        },
                    );
                    log::info!(
                        "crypto hourly seed stored for {} ({} bars)",
                        asset.key,
                        bars.len()
                    );
                }
            }
            Err(err) => {
                lock_health(&self.crypto_health).on_failure(now, &err);
                log::warn!(
                    "crypto hourly seed failed for {}: {}",
                    asset.key,
                    err.message
                );
            }
        }
    }

    fn run_backfill_daily(&mut self, now: i64, asset: &Asset) {
        match self.provider.stock(asset, YahooRequest::DailyBackfill) {
            Ok(outcome) => {
                lock_health(&self.yahoo_health).on_success();
                self.active_backfill = Some(BackfillPending {
                    asset: asset.clone(),
                    daily_bars: outcome.bars,
                });
            }
            Err(err) => {
                lock_health(&self.yahoo_health).on_failure(now, &err);
                emit(
                    &self.events,
                    Event::BackfillFinished {
                        asset: asset.key.clone(),
                        result: failure_result(err),
                    },
                );
            }
        }
    }

    fn run_backfill_hourly(&mut self, now: i64, active: BackfillPending) {
        let asset = active.asset;
        match self.provider.stock(&asset, YahooRequest::HourlyBackfill) {
            Ok(outcome) => {
                lock_health(&self.yahoo_health).on_success();
                let mut bars = active.daily_bars;
                bars.extend(outcome.bars);
                let count = bars.len();
                let result = if bars.is_empty() {
                    BackfillResult::Empty
                } else {
                    let saved = match store_lock(&self.store, &self.cancel) {
                        Some(mut store) => store.save_bars(&bars),
                        None => return,
                    };
                    match saved {
                        Ok(()) => BackfillResult::Success(count),
                        Err(err) => {
                            log::warn!("saving backfill bars for {} failed: {err}", asset.key);
                            BackfillResult::Error(format!("database write failed: {err}"))
                        }
                    }
                };
                emit(
                    &self.events,
                    Event::BackfillFinished {
                        asset: asset.key,
                        result,
                    },
                );
            }
            Err(err) => {
                lock_health(&self.yahoo_health).on_failure(now, &err);
                emit(
                    &self.events,
                    Event::BackfillFinished {
                        asset: asset.key.clone(),
                        result: failure_result(err),
                    },
                );
            }
        }
    }

    fn run_crypto_backfill(&mut self, now: i64, asset: &Asset) {
        match self.provider.crypto_history(asset, now) {
            Ok(bars) => {
                lock_health(&self.crypto_health).on_success();
                let count = bars.len();
                let result = if bars.is_empty() {
                    BackfillResult::Empty
                } else {
                    let saved = save_bars(&self.store, &self.cancel, &bars);
                    if saved {
                        mark_seed(&self.store, &self.cancel, &crypto_seed_key(&asset.key), now);
                        BackfillResult::Success(count)
                    } else {
                        BackfillResult::Error("database write failed".to_owned())
                    }
                };
                emit(
                    &self.events,
                    Event::BackfillFinished {
                        asset: asset.key.clone(),
                        result,
                    },
                );
            }
            Err(err) => {
                lock_health(&self.crypto_health).on_failure(now, &err);
                emit(
                    &self.events,
                    Event::BackfillFinished {
                        asset: asset.key.clone(),
                        result: failure_result(err),
                    },
                );
            }
        }
    }

    fn next_wake(&self, now: i64) -> i64 {
        let mut wake = i64::MAX;
        let prune_at = self.last_prune_at.saturating_add(PRUNE_INTERVAL_SECS);
        wake = wake.min(prune_at.max(now + 1));
        let yahoo_at = provider_ready_at(&self.yahoo_health, now);
        if let Some(started) = self.cycle_started_at {
            let budget_at = started.saturating_add(STOCK_CYCLE_BUDGET_SECS);
            let ready = if self.queue.is_empty() {
                now + 1
            } else {
                self.next_call_at.max(yahoo_at)
            };
            wake = wake.min(ready.min(budget_at).max(now + 1));
        } else {
            let stock_ready = due_at(
                self.manual_since,
                self.last_started_at,
                self.next_at,
                self.config.refresh_secs,
            )
            .max(self.next_call_at)
            .max(yahoo_at)
            .max(now + 1);
            wake = wake.min(stock_ready);
            if self.active_backfill.is_some() {
                wake = wake.min(self.next_call_at.max(yahoo_at).max(now + 1));
            } else {
                let crypto_at = provider_ready_at(&self.crypto_health, now);
                let mut best = i64::MAX;
                for job in self.backfills.iter().chain(self.seeds.iter()) {
                    let provider_at = if job.is_crypto() { crypto_at } else { yahoo_at };
                    best = best.min(self.next_call_at.max(provider_at));
                }
                if best != i64::MAX {
                    wake = wake.min(best.max(now + 1));
                }
            }
        }
        if wake == i64::MAX {
            now + 1
        } else {
            wake.max(now + 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::mpsc::{self, Receiver};
    use vigil_core::{INTERVAL_1D, INTERVAL_15M};
    use vigil_persistence::BAR_RETENTION_SECONDS;

    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Call {
        CryptoQuotes,
        CryptoHistory(String),
        Stock(String, YahooRequest),
    }

    #[derive(Default)]
    struct FakeProvider {
        calls: RefCell<Vec<Call>>,
        crypto_quotes: RefCell<VecDeque<Result<vigil_providers::FetchOutcome, FetchError>>>,
        crypto_history: RefCell<VecDeque<Result<Vec<Bar>, FetchError>>>,
        stocks: RefCell<VecDeque<Result<vigil_providers::YahooOutcome, FetchError>>>,
    }

    impl FakeProvider {
        fn push_quotes(&self, result: Result<vigil_providers::FetchOutcome, FetchError>) {
            self.crypto_quotes.borrow_mut().push_back(result);
        }

        fn push_history(&self, result: Result<Vec<Bar>, FetchError>) {
            self.crypto_history.borrow_mut().push_back(result);
        }

        fn push_stock(&self, result: Result<vigil_providers::YahooOutcome, FetchError>) {
            self.stocks.borrow_mut().push_back(result);
        }

        fn calls(&self) -> Vec<Call> {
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

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> i64 {
        NaiveDate::from_ymd_opt(year, month, day)
            .expect("date")
            .and_hms_opt(hour, minute, 0)
            .expect("time")
            .and_utc()
            .timestamp()
    }

    fn stock(key: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: key.to_owned(),
            kind: AssetKind::UsStock,
            provider_id: key.to_owned(),
        }
    }

    fn crypto(key: &str) -> Asset {
        Asset {
            key: key.to_owned(),
            symbol: key.to_owned(),
            name: key.to_owned(),
            kind: AssetKind::Crypto,
            provider_id: key.to_lowercase(),
        }
    }

    fn quote(asset: &Asset, price: f64, ts: i64, source: &str, currency: &str) -> Quote {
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

    fn stock_bar(asset: &str, interval_seconds: i64, ts: i64, close: f64) -> Bar {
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

    fn crypto_bar(asset: &str, ts: i64, close: f64) -> Bar {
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

    fn http_error(status: u16) -> FetchError {
        FetchError {
            status: Some(status),
            retry_after_secs: None,
            message: format!("HTTP {status}"),
        }
    }

    fn health() -> Arc<Mutex<ProviderHealth>> {
        Arc::new(Mutex::new(ProviderHealth::default()))
    }

    fn store() -> Arc<Mutex<Store>> {
        Arc::new(Mutex::new(Store::open_in_memory().expect("store")))
    }

    fn stock_lane(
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
        let (tx, rx) = mpsc::channel();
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
            Some(tx),
            now,
        );
        (lane, rx, yahoo)
    }

    fn crypto_lane(
        fake: &FakeProvider,
        store: Arc<Mutex<Store>>,
        assets: Vec<Asset>,
        config: LaneConfig,
        now: i64,
    ) -> (CryptoLane<&FakeProvider>, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let lane = CryptoLane::new(
            fake,
            store,
            assets,
            health(),
            idle_cancel(),
            config,
            9,
            Some(tx),
            now,
        );
        (lane, rx)
    }

    fn idle_cancel() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    fn backfill_results(rx: &Receiver<Event>) -> Vec<(String, BackfillResult)> {
        rx.try_iter()
            .filter_map(|event| match event {
                Event::BackfillFinished { asset, result } => Some((asset, result)),
                _ => None,
            })
            .collect()
    }

    fn bars_updates(rx: &Receiver<Event>) -> Vec<String> {
        rx.try_iter()
            .filter_map(|event| match event {
                Event::BarsUpdated { asset } => Some(asset),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn provider_health_opens_circuit_for_sixty_seconds_and_allows_one_probe() {
        let mut health = ProviderHealth::default();
        let err = http_error(500);
        health.on_failure(100, &err);
        assert_eq!(health.failures(), 1);
        assert!(health.allows(100));
        health.on_failure(100, &err);
        assert_eq!(health.failures(), 2);
        assert!(health.allows(100));
        health.on_failure(100, &err);
        assert_eq!(health.failures(), 3);
        assert!(!health.allows(100));
        assert!(!health.allows(159));
        assert!(health.allows(160));

        // A failed probe reopens for another 60 seconds; success resets everything.
        health.on_failure(160, &err);
        assert!(!health.allows(160));
        assert!(!health.allows(219));
        assert!(health.allows(220));
        health.on_success();
        assert_eq!(health.failures(), 0);
        assert!(health.allows(160));

        let mut limited = ProviderHealth::default();
        let rate = FetchError {
            status: Some(429),
            retry_after_secs: Some(200),
            message: "limited".to_owned(),
        };
        limited.on_failure(100, &rate);
        assert!(!limited.allows(299));
        assert!(limited.allows(300));
    }

    #[test]
    fn closed_market_skips_cached_symbol_but_fetches_unquoted_one() {
        let aapl = stock("AAPL");
        let nvda = stock("NVDA");
        let store = store();
        let now = utc(2026, 1, 3, 12, 0); // Saturday: US market closed.
        {
            // Fresh saved_at so the startup prune keeps the cached quote.
            let mut guard = lock_store(&store);
            guard
                .save_quotes(&[quote(&aapl, 100.0, 1_700_000_000, "yahoo", "USD")], now)
                .expect("cached quote");
        }
        let fake = FakeProvider::default();
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&nvda, 120.0, now, "yahoo", "USD")),
            bars: Vec::new(),
        }));
        let (mut lane, _rx, _) =
            stock_lane(&fake, store, vec![aapl, nvda], LaneConfig::test(), now);
        lane.tick(now);
        assert_eq!(
            fake.calls(),
            vec![Call::Stock("NVDA".to_owned(), YahooRequest::Quote)]
        );
    }

    #[test]
    fn stock_failure_does_not_block_next_symbol() {
        let aaa = stock("AAA");
        let bbb = stock("BBB");
        let store = store();
        let fake = FakeProvider::default();
        let now = utc(2026, 1, 5, 15, 0); // Monday 10:00 New York: open.
        fake.push_stock(Err(http_error(500)));
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&bbb, 42.0, now, "yahoo", "USD")),
            bars: Vec::new(),
        }));
        let (mut lane, _rx, yahoo) = stock_lane(
            &fake,
            store.clone(),
            vec![aaa, bbb],
            LaneConfig::test(),
            now,
        );
        lane.tick(now);
        lane.tick(now + 1);
        assert_eq!(
            fake.calls(),
            vec![
                Call::Stock("AAA".to_owned(), YahooRequest::Quote),
                Call::Stock("BBB".to_owned(), YahooRequest::Quote)
            ]
        );
        let quotes = lock_store(&store).load_quotes().expect("quotes");
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].asset, "BBB");
        assert_eq!(lock_health(&yahoo).failures(), 0);
    }

    #[test]
    fn stock_cycle_uses_one_second_gap_and_drops_symbols_after_budget() {
        let assets: Vec<Asset> = (0..50)
            .map(|index| stock(&format!("S{index:02}")))
            .collect();
        let fake = FakeProvider::default();
        for asset in &assets {
            fake.push_stock(Ok(vigil_providers::YahooOutcome {
                quote: Some(quote(asset, 100.0, 1_700_000_000, "yahoo", "USD")),
                bars: Vec::new(),
            }));
        }
        let now = utc(2026, 1, 5, 15, 0);
        let store = store();
        {
            let mut guard = lock_store(&store);
            for asset in &assets {
                guard
                    .set_meta(&stock_seed_key(&asset.key), "1")
                    .expect("seed marker");
            }
        }
        let (mut lane, rx, _) = stock_lane(&fake, store, assets, LaneConfig::test(), now);
        lane.tick(now);
        assert_eq!(fake.calls().len(), 1);
        // Same instant: the 1 s gap must hold before the second symbol.
        lane.tick(now);
        assert_eq!(fake.calls().len(), 1);
        for offset in 1..50 {
            lane.tick(now + offset);
        }
        // 45 calls fit in [start, start + 45); the remaining 5 wait for the next cycle.
        assert_eq!(fake.calls().len(), 45);
        assert!(
            rx.try_iter()
                .any(|event| matches!(event, Event::RefreshFinished))
        );
    }

    #[test]
    fn three_stock_failures_open_circuit_and_block_until_probe_time() {
        let assets: Vec<Asset> = (0..5).map(|index| stock(&format!("A{index}"))).collect();
        let fake = FakeProvider::default();
        let now = utc(2026, 1, 5, 15, 0);
        for _ in 0..3 {
            fake.push_stock(Err(http_error(500)));
        }
        // The probe at now+62 is the first symbol of the next cycle.
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&assets[0], 10.0, now + 62, "yahoo", "USD")),
            bars: Vec::new(),
        }));
        let (mut lane, _rx, yahoo) = stock_lane(&fake, store(), assets, LaneConfig::test(), now);
        lane.tick(now);
        lane.tick(now + 1);
        lane.tick(now + 2);
        assert_eq!(fake.calls().len(), 3);
        assert!(!lock_health(&yahoo).allows(now + 61));
        for offset in 3..62 {
            lane.tick(now + offset);
        }
        assert_eq!(fake.calls().len(), 3);
        lane.tick(now + 62);
        assert_eq!(fake.calls().len(), 4);
        assert_eq!(
            fake.calls()[3],
            Call::Stock("A0".to_owned(), YahooRequest::Quote)
        );
        assert_eq!(lock_health(&yahoo).failures(), 0);
    }

    #[test]
    fn stock_seed_stores_15m_and_resampled_1h_bars_and_marks_seed() {
        let asset = stock("AAPL");
        let store = store();
        let date = NaiveDate::from_ymd_opt(2026, 1, 5).expect("date");
        let (open, _) = Market::Us.session_bounds(date).expect("session");
        let start = open.timestamp();
        let bars: Vec<Bar> = (0..4)
            .map(|slot| {
                stock_bar(
                    "AAPL",
                    INTERVAL_15M,
                    start + slot * INTERVAL_15M,
                    100.0 + slot as f64,
                )
            })
            .collect();
        let fake = FakeProvider::default();
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&asset, 110.0, start, "yahoo", "USD")),
            bars: Vec::new(),
        }));
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&asset, 111.0, start, "yahoo", "USD")),
            bars,
        }));
        let (mut lane, rx, _) =
            stock_lane(&fake, store.clone(), vec![asset], LaneConfig::test(), start);
        // First tick: stock lane quote fetch. Second tick: queued seed job.
        lane.tick(start);
        lane.tick(start + 1);
        assert_eq!(
            fake.calls(),
            vec![
                Call::Stock("AAPL".to_owned(), YahooRequest::Quote),
                Call::Stock("AAPL".to_owned(), YahooRequest::Seed)
            ]
        );
        let guard = lock_store(&store);
        let bars_15m = guard.load_bars("AAPL", INTERVAL_15M).expect("15m");
        assert_eq!(bars_15m.len(), 4);
        let bars_1h = guard.load_bars("AAPL", INTERVAL_1H).expect("1h");
        assert_eq!(bars_1h.len(), 1);
        let hour = &bars_1h[0];
        assert_eq!(hour.ts, start);
        assert_eq!(hour.open, Some(99.5));
        assert_eq!(hour.high, Some(104.0));
        assert_eq!(hour.low, Some(99.0));
        assert_eq!(hour.close, 103.0);
        assert_eq!(hour.adj_close, 103.0);
        assert_eq!(hour.volume, Some(40.0));
        assert_eq!(
            guard.get_meta("stock_seed:AAPL").expect("meta"),
            Some((start + 1).to_string())
        );
        let quotes = guard.load_quotes().expect("quotes");
        assert_eq!(quotes.len(), 1);
        assert_eq!(quotes[0].price, 111.0);
        drop(guard);
        assert_eq!(bars_updates(&rx), vec!["AAPL".to_owned()]);
    }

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
    fn crypto_seed_job_stores_hourly_bars_and_marks_seed() {
        let btc = crypto("BTC");
        let store = store();
        let fake = FakeProvider::default();
        let now = utc(2026, 1, 5, 12, 0);
        let bars = vec![
            crypto_bar("BTC", utc(2026, 1, 5, 10, 0), 100.0),
            crypto_bar("BTC", utc(2026, 1, 5, 11, 0), 101.0),
        ];
        fake.push_history(Ok(bars));
        let (mut lane, rx, _) =
            stock_lane(&fake, store.clone(), vec![btc], LaneConfig::test(), now);
        lane.tick(now);
        assert_eq!(fake.calls(), vec![Call::CryptoHistory("BTC".to_owned())]);
        let guard = lock_store(&store);
        assert_eq!(guard.load_bars("BTC", INTERVAL_1H).expect("bars").len(), 2);
        assert_eq!(
            guard.get_meta("crypto_seed:BTC").expect("meta"),
            Some(now.to_string())
        );
        drop(guard);
        assert_eq!(bars_updates(&rx), vec!["BTC".to_owned()]);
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

    /// Fake provider that cancels the lane while the request is in flight.
    struct CancelDuringCall<'a> {
        inner: &'a FakeProvider,
        cancel: Arc<AtomicBool>,
    }

    impl Provider for CancelDuringCall<'_> {
        fn crypto_quotes(
            &self,
            assets: &[Asset],
        ) -> Result<vigil_providers::FetchOutcome, FetchError> {
            self.inner.crypto_quotes(assets)
        }

        fn crypto_history(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
            self.inner.crypto_history(asset, now_ts)
        }

        fn stock(
            &self,
            asset: &Asset,
            request: YahooRequest,
        ) -> Result<vigil_providers::YahooOutcome, FetchError> {
            self.cancel.store(true, Ordering::SeqCst);
            self.inner.stock(asset, request)
        }
    }

    #[test]
    fn cancelled_lane_writes_nothing_after_the_request_returns() {
        let now = utc(2026, 1, 5, 15, 0);
        let aapl = stock("AAPL");
        let store = store();
        let fake = FakeProvider::default();
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&aapl, 100.0, now, "yahoo", "USD")),
            bars: vec![stock_bar("AAPL", INTERVAL_15M, now - 900, 100.0)],
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let provider = CancelDuringCall {
            inner: &fake,
            cancel: Arc::clone(&cancel),
        };
        let (tx, _rx) = mpsc::channel();
        let mut lane = StockLane::new(
            provider,
            store.clone(),
            vec![aapl],
            health(),
            health(),
            Arc::clone(&cancel),
            LaneConfig::test(),
            7,
            Some(tx),
            now,
        );
        lane.tick(now);
        let guard = lock_store(&store);
        assert_eq!(fake.calls().len(), 1);
        assert!(guard.load_quotes().expect("quotes").is_empty());
        assert!(
            guard
                .load_bars("AAPL", INTERVAL_15M)
                .expect("bars")
                .is_empty()
        );
        assert_eq!(guard.get_meta(&stock_seed_key("AAPL")).expect("meta"), None);
    }

    thread_local! {
        static CALL_CLOCK: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    }

    fn call_clock() -> i64 {
        CALL_CLOCK.with(|clock| clock.get())
    }

    /// Fake provider that takes `ends_at` as the time its request returns.
    struct SlowProvider<'a> {
        inner: &'a FakeProvider,
        ends_at: i64,
    }

    impl Provider for SlowProvider<'_> {
        fn crypto_quotes(
            &self,
            assets: &[Asset],
        ) -> Result<vigil_providers::FetchOutcome, FetchError> {
            self.inner.crypto_quotes(assets)
        }

        fn crypto_history(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
            self.inner.crypto_history(asset, now_ts)
        }

        fn stock(
            &self,
            asset: &Asset,
            request: YahooRequest,
        ) -> Result<vigil_providers::YahooOutcome, FetchError> {
            CALL_CLOCK.with(|clock| clock.set(self.ends_at));
            self.inner.stock(asset, request)
        }
    }

    #[test]
    fn slow_stock_call_keeps_the_one_second_gap_before_the_next_request() {
        let now = utc(2026, 1, 3, 12, 0); // closed market: no quote cycle, only the backfill job
        let (store, fake) = backfill_setup(now);
        let aapl = stock("AAPL");
        let daily = stock_bar("AAPL", INTERVAL_1D, 1_700_000_000, 100.0);
        let hourly = stock_bar("AAPL", INTERVAL_1H, 1_700_003_600, 101.0);
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: vec![daily],
        }));
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: vec![hourly],
        }));
        CALL_CLOCK.with(|clock| clock.set(now));
        let provider = SlowProvider {
            inner: &fake,
            ends_at: now + 7,
        };
        let (tx, _rx) = mpsc::channel();
        let mut lane = StockLane::new(
            provider,
            store.clone(),
            vec![aapl],
            health(),
            health(),
            idle_cancel(),
            LaneConfig::test_with_clock(call_clock),
            7,
            Some(tx),
            now,
        );
        lane.queue_backfill("AAPL");
        lane.tick(now);
        assert_eq!(fake.calls().len(), 1);

        // The slow request returned at now+7, so the hourly call waits until now+8.
        lane.tick(now + 2);
        assert_eq!(fake.calls().len(), 1);
        lane.tick(now + 8);
        assert_eq!(fake.calls().len(), 2);
        assert_eq!(
            lock_store(&store)
                .load_bars("AAPL", INTERVAL_1H)
                .expect("hourly")
                .len(),
            1
        );
    }

    #[test]
    fn closed_market_refetches_a_symbol_whose_cached_quote_was_pruned() {
        let now = utc(2026, 1, 3, 12, 0); // Saturday: the cycle only runs for uncached assets
        let store = store();
        let aapl = stock("AAPL");
        {
            let mut guard = lock_store(&store);
            guard
                .save_quotes(
                    &[quote(&aapl, 100.0, now - 8 * 86_400, "yahoo", "USD")],
                    now - 8 * 86_400,
                )
                .expect("old quote");
            guard
                .set_meta(&stock_seed_key("AAPL"), "1")
                .expect("seed marker");
        }
        let fake = FakeProvider::default();
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: Some(quote(&aapl, 101.0, now, "yahoo", "USD")),
            bars: Vec::new(),
        }));
        let (mut lane, _rx, _) =
            stock_lane(&fake, store.clone(), vec![aapl], LaneConfig::test(), now);
        lane.tick(now);
        assert_eq!(
            fake.calls(),
            vec![Call::Stock("AAPL".to_owned(), YahooRequest::Quote)]
        );
        assert_eq!(lock_store(&store).load_quotes().expect("quotes").len(), 1);
    }

    fn backfill_setup(now: i64) -> (Arc<Mutex<Store>>, FakeProvider) {
        let aapl = stock("AAPL");
        let store = store();
        lock_store(&store)
            .save_quotes(&[quote(&aapl, 100.0, now, "yahoo", "USD")], now)
            .expect("cached quote");
        let fake = FakeProvider::default();
        (store, fake)
    }

    #[test]
    fn explicit_backfill_saves_daily_and_hourly_bars_transactionally() {
        let now = utc(2026, 1, 3, 12, 0); // closed market
        let (store, fake) = backfill_setup(now);
        let aapl = stock("AAPL");
        let daily = stock_bar("AAPL", INTERVAL_1D, 1_700_000_000, 100.0);
        let hourly = stock_bar("AAPL", INTERVAL_1H, 1_700_003_600, 101.0);
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: vec![daily],
        }));
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: vec![hourly],
        }));
        let (mut lane, rx, yahoo) =
            stock_lane(&fake, store.clone(), vec![aapl], LaneConfig::test(), now);
        assert!(lane.queue_backfill("aapl"));
        assert!(!lane.queue_backfill("AAPL"));
        assert!(!lane.queue_backfill("UNKNOWN"));
        lane.tick(now);
        // Daily is held in memory; nothing is saved before hourly succeeds.
        assert!(
            lock_store(&store)
                .load_bars("AAPL", INTERVAL_1D)
                .expect("daily")
                .is_empty()
        );
        lane.tick(now + 1);
        assert_eq!(
            fake.calls(),
            vec![
                Call::Stock("AAPL".to_owned(), YahooRequest::DailyBackfill),
                Call::Stock("AAPL".to_owned(), YahooRequest::HourlyBackfill)
            ]
        );
        let guard = lock_store(&store);
        assert_eq!(
            guard.load_bars("AAPL", INTERVAL_1D).expect("daily").len(),
            1
        );
        assert_eq!(
            guard.load_bars("AAPL", INTERVAL_1H).expect("hourly").len(),
            1
        );
        drop(guard);
        assert_eq!(
            backfill_results(&rx),
            vec![("AAPL".to_owned(), BackfillResult::Success(2))]
        );
        assert_eq!(lock_health(&yahoo).failures(), 0);
    }

    #[test]
    fn backfill_hourly_failure_keeps_store_empty_all_or_nothing() {
        let now = utc(2026, 1, 3, 12, 0);
        let (store, fake) = backfill_setup(now);
        let aapl = stock("AAPL");
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: vec![stock_bar("AAPL", INTERVAL_1D, 1_700_000_000, 100.0)],
        }));
        fake.push_stock(Err(http_error(500)));
        let (mut lane, rx, yahoo) =
            stock_lane(&fake, store.clone(), vec![aapl], LaneConfig::test(), now);
        lane.queue_backfill("AAPL");
        lane.tick(now);
        lane.tick(now + 1);
        let guard = lock_store(&store);
        assert!(
            guard
                .load_bars("AAPL", INTERVAL_1D)
                .expect("daily")
                .is_empty()
        );
        assert!(
            guard
                .load_bars("AAPL", INTERVAL_1H)
                .expect("hourly")
                .is_empty()
        );
        drop(guard);
        assert_eq!(
            backfill_results(&rx),
            vec![(
                "AAPL".to_owned(),
                BackfillResult::Error("HTTP 500".to_owned())
            )]
        );
        assert_eq!(lock_health(&yahoo).failures(), 1);
    }

    #[test]
    fn backfill_empty_and_rate_limited_results_are_clear() {
        let now = utc(2026, 1, 3, 12, 0);
        let aapl = stock("AAPL");

        // Both requests succeed with no bars.
        let (store, fake) = backfill_setup(now);
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: Vec::new(),
        }));
        fake.push_stock(Ok(vigil_providers::YahooOutcome {
            quote: None,
            bars: Vec::new(),
        }));
        let (mut lane, rx, _) = stock_lane(
            &fake,
            store.clone(),
            vec![aapl.clone()],
            LaneConfig::test(),
            now,
        );
        lane.queue_backfill("AAPL");
        lane.tick(now);
        lane.tick(now + 1);
        assert_eq!(
            backfill_results(&rx),
            vec![("AAPL".to_owned(), BackfillResult::Empty)]
        );
        assert!(
            lock_store(&store)
                .load_bars("AAPL", INTERVAL_1H)
                .expect("bars")
                .is_empty()
        );

        // Daily request is rate limited; Retry-After blocks the provider and no hourly call is made.
        let (store, fake) = backfill_setup(now);
        fake.push_stock(Err(FetchError {
            status: Some(429),
            retry_after_secs: Some(120),
            message: "HTTP 429".to_owned(),
        }));
        let (mut lane, rx, yahoo) =
            stock_lane(&fake, store.clone(), vec![aapl], LaneConfig::test(), now);
        lane.queue_backfill("AAPL");
        lane.tick(now);
        assert_eq!(fake.calls().len(), 1);
        assert_eq!(
            backfill_results(&rx),
            vec![(
                "AAPL".to_owned(),
                BackfillResult::RateLimited("HTTP 429".to_owned())
            )]
        );
        assert!(!lock_health(&yahoo).allows(now + 119));
        assert!(lock_health(&yahoo).allows(now + 120));
        assert!(
            lock_store(&store)
                .load_bars("AAPL", INTERVAL_1D)
                .expect("bars")
                .is_empty()
        );
    }

    #[test]
    fn prune_runs_at_startup_and_every_24_hours() {
        let now = utc(2026, 1, 5, 12, 0);
        let store = store();
        let asset = stock("OLD");
        {
            let mut guard = lock_store(&store);
            guard
                .save_quotes(
                    &[quote(&asset, 1.0, now - 8 * 86_400, "yahoo", "USD")],
                    now - 8 * 86_400,
                )
                .expect("old quote");
            guard
                .save_bars(&[stock_bar(
                    "OLD",
                    INTERVAL_1H,
                    now - BAR_RETENTION_SECONDS - 1,
                    1.0,
                )])
                .expect("old bar");
        }
        let fake = FakeProvider::default();
        let (mut lane, _rx, _) =
            stock_lane(&fake, store.clone(), Vec::new(), LaneConfig::test(), now);
        lane.tick(now);
        {
            let guard = lock_store(&store);
            assert!(guard.load_quotes().expect("quotes").is_empty());
            assert!(
                guard
                    .load_bars("OLD", INTERVAL_1H)
                    .expect("bars")
                    .is_empty()
            );
        }
        {
            let mut guard = lock_store(&store);
            guard
                .save_quotes(&[quote(&asset, 2.0, now, "yahoo", "USD")], now - 8 * 86_400)
                .expect("old quote");
        }
        lane.tick(now + 86_399);
        assert_eq!(lock_store(&store).load_quotes().expect("quotes").len(), 1);
        lane.tick(now + 86_400);
        assert!(lock_store(&store).load_quotes().expect("quotes").is_empty());
    }

    #[test]
    fn manual_refresh_coalesces_and_is_rate_limited_to_the_interval() {
        let asset = stock("AAPL");
        let store = store();
        lock_store(&store)
            .set_meta(&stock_seed_key("AAPL"), "1")
            .expect("seed marker");
        let fake = FakeProvider::default();
        let now = utc(2026, 1, 5, 15, 0);
        for price in [100.0, 101.0] {
            fake.push_stock(Ok(vigil_providers::YahooOutcome {
                quote: Some(quote(&asset, price, now, "yahoo", "USD")),
                bars: Vec::new(),
            }));
        }
        let (mut lane, _rx, _) = stock_lane(&fake, store, vec![asset], LaneConfig::test(), now);
        lane.tick(now);
        assert_eq!(fake.calls().len(), 1);
        lane.request_refresh(now + 1);
        lane.request_refresh(now + 2);
        lane.tick(now + 2);
        assert_eq!(fake.calls().len(), 1);
        lane.tick(now + 60);
        assert_eq!(fake.calls().len(), 2);
    }
}
