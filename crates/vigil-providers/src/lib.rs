//! Market data providers: CoinGecko crypto lane and Yahoo stock client.

pub mod backoff;
pub mod coingecko;
pub mod yahoo;

pub use coingecko::{CoinGeckoClient, FetchOutcome};
pub use yahoo::{YahooClient, YahooOutcome, YahooRequest};

/// A failed provider fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    /// HTTP status when the server answered.
    pub status: Option<u16>,
    /// Server requested retry delay in seconds (only for 429).
    pub retry_after_secs: Option<u64>,
    /// Safe diagnostic message (never contains request headers or API keys).
    pub message: String,
}

impl FetchError {
    /// Whether this failure came from rate limiting.
    pub fn is_rate_limited(&self) -> bool {
        self.status == Some(429)
    }
}
