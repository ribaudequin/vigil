//! Retry schedule for provider failures: 60/120/300 s, from `PLAN.md` §3.4.
//!
//! The schedule is pure and clock-free on purpose: the service scheduler owns the time and
//! the circuit, and calls [`backoff_seconds`] when a server rate limit has no `Retry-After`.

/// Backoff before the next attempt after `failures` consecutive failures (1-based).
///
/// A rate limit without a `Retry-After` header waits this long; the plain HTTP client keeps
/// no state of its own.
pub fn backoff_seconds(failures: u32) -> u64 {
    match failures {
        0 => 0,
        1 => 60,
        2 => 120,
        _ => 300,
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
}
