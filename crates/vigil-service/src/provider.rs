//! Provider boundary used by the scheduler: the live implementation wraps the HTTP
//! clients, while tests inject a deterministic fake.

use vigil_core::{Asset, Bar};
use vigil_providers::{
    CoinGeckoClient, FetchError, FetchOutcome, YahooClient, YahooOutcome, YahooRequest,
};

pub(crate) trait Provider {
    fn crypto_quotes(&self, assets: &[Asset]) -> Result<FetchOutcome, FetchError>;
    fn crypto_history(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError>;
    fn stock(&self, asset: &Asset, request: YahooRequest) -> Result<YahooOutcome, FetchError>;
}

impl<T: Provider + ?Sized> Provider for &T {
    fn crypto_quotes(&self, assets: &[Asset]) -> Result<FetchOutcome, FetchError> {
        (**self).crypto_quotes(assets)
    }

    fn crypto_history(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
        (**self).crypto_history(asset, now_ts)
    }

    fn stock(&self, asset: &Asset, request: YahooRequest) -> Result<YahooOutcome, FetchError> {
        (**self).stock(asset, request)
    }
}

pub(crate) struct LiveProvider {
    crypto: CoinGeckoClient,
    stocks: YahooClient,
}

impl LiveProvider {
    pub(crate) fn new(api_key: Option<String>) -> Self {
        Self {
            crypto: CoinGeckoClient::new(api_key),
            stocks: YahooClient::new(),
        }
    }
}

impl Provider for LiveProvider {
    fn crypto_quotes(&self, assets: &[Asset]) -> Result<FetchOutcome, FetchError> {
        self.crypto.fetch(assets)
    }

    fn crypto_history(&self, asset: &Asset, now_ts: i64) -> Result<Vec<Bar>, FetchError> {
        self.crypto.fetch_market_chart(asset, now_ts)
    }

    fn stock(&self, asset: &Asset, request: YahooRequest) -> Result<YahooOutcome, FetchError> {
        self.stocks.fetch(asset, request)
    }
}
