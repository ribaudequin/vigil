//! Per-provider failure state: circuit breaker, Retry-After and single probe.

use std::sync::{Mutex, MutexGuard};

use vigil_providers::FetchError;
use vigil_providers::backoff::backoff_seconds;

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

pub(super) fn lock_health(health: &Mutex<ProviderHealth>) -> MutexGuard<'_, ProviderHealth> {
    health.lock().unwrap_or_else(|err| err.into_inner())
}

pub(super) fn provider_ready_at(health: &Mutex<ProviderHealth>, now: i64) -> i64 {
    let health = lock_health(health);
    if health.next_allowed > now {
        health.next_allowed
    } else {
        now
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_error(status: u16) -> FetchError {
        FetchError {
            status: Some(status),
            retry_after_secs: None,
            message: format!("HTTP {status}"),
        }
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
}
