//! Market data providers. Phase 4 ships the CoinGecko crypto lane.

pub mod backoff;
pub mod coingecko;

pub use coingecko::{CoinGeckoClient, FetchError, FetchOutcome};
