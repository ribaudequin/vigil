//! Retry policy for provider failures: 60/120/300 s backoff, Retry-After and a circuit breaker.

use std::time::{Duration, Instant};

/// Backoff before the next attempt after `failures` consecutive failures (1-based).
pub fn backoff_seconds(failures: u32) -> u64 {
    match failures {
        0 => 0,
        1 => 60,
        2 => 120,
        _ => 300,
    }
}

/// Circuit breaker state, independent of any I/O so it can be tested deterministically.
#[derive(Clone, Debug, Default)]
pub struct Backoff {
    failures: u32,
    consecutive_circuit_trips: u32,
    open_until: Option<Instant>,
    next_attempt: Option<Instant>,
}

impl Backoff {
    /// Record a successful refresh: reset every counter.
    pub fn on_success(&mut self) {
        *self = Self::default();
    }

    /// Record a failed refresh and return how long the caller should wait before the next try.
    /// `retry_after_secs` is used when the server sent a 429 `Retry-After`.
    pub fn on_failure(&mut self, now: Instant, retry_after_secs: Option<u64>) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let base = backoff_seconds(self.failures);
        let retry = retry_after_secs.map(|v| v.clamp(1, 3600));
        // After three consecutive failures the circuit opens for at least 60 s.
        let wait = if self.failures >= 3 {
            self.consecutive_circuit_trips = self.consecutive_circuit_trips.saturating_add(1);
            let open = 60u64.saturating_mul(1u64 << (self.consecutive_circuit_trips - 1).min(4));
            self.open_until = Some(now + Duration::from_secs(open));
            base.max(open).max(retry.unwrap_or(0))
        } else {
            base.max(retry.unwrap_or(0))
        };
        self.next_attempt = Some(now + Duration::from_secs(wait));
        Duration::from_secs(wait)
    }

    /// Whether a refresh may start now.
    pub fn allows(&self, now: Instant) -> bool {
        self.next_attempt.is_none_or(|t| now >= t)
    }

    /// How long until a refresh is allowed again.
    pub fn remaining(&self, now: Instant) -> Duration {
        self.next_attempt
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or_default()
    }

    /// Whether the circuit breaker is currently open.
    pub fn circuit_open(&self, now: Instant) -> bool {
        self.open_until.is_some_and(|t| now < t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_schedule_matches_plan() {
        assert_eq!(backoff_seconds(0), 0);
        assert_eq!(backoff_seconds(1), 60);
        assert_eq!(backoff_seconds(2), 120);
        assert_eq!(backoff_seconds(3), 300);
        assert_eq!(backoff_seconds(9), 300);
    }

    #[test]
    fn first_failure_waits_sixty_seconds_and_429_uses_retry_after() {
        let now = Instant::now();
        let mut backoff = Backoff::default();
        assert!(backoff.allows(now));
        assert_eq!(backoff.on_failure(now, None), Duration::from_secs(60));
        assert!(!backoff.allows(now + Duration::from_secs(59)));
        assert!(backoff.allows(now + Duration::from_secs(60)));

        let mut backoff = Backoff::default();
        assert_eq!(backoff.on_failure(now, Some(10)), Duration::from_secs(60));
        assert_eq!(backoff.on_failure(now, Some(10)), Duration::from_secs(120));

        let mut backoff = Backoff::default();
        assert_eq!(
            backoff.on_failure(now + Duration::from_secs(60), Some(200)),
            Duration::from_secs(200)
        );
    }

    #[test]
    fn third_failure_opens_circuit_and_success_resets() {
        let now = Instant::now();
        let mut backoff = Backoff::default();
        backoff.on_failure(now, None);
        backoff.on_failure(now, None);
        let wait = backoff.on_failure(now, None);
        assert_eq!(wait, Duration::from_secs(300));
        assert!(backoff.circuit_open(now + Duration::from_secs(59)));
        assert!(!backoff.circuit_open(now + Duration::from_secs(60)));
        backoff.on_success();
        assert!(backoff.allows(now));
        assert!(!backoff.circuit_open(now));
    }
}
