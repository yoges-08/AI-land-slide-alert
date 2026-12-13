//! Bounded sliding-window per-IP rate limiter preserving per-bucket expiration windows.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use dashmap::DashMap;

use crate::error::AppError;

const MAX_BUCKETS: usize = 1000;

#[derive(Debug, Clone)]
struct BucketState {
    hits: VecDeque<Instant>,
    window: Duration,
}

#[derive(Debug, Default)]
pub struct RateLimiter {
    buckets: DashMap<(String, String), BucketState>,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn client_ip(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
        Self::client_ip_with_trust(
            headers,
            peer,
            std::env::var("TRUST_PROXY").is_ok_and(|v| v == "true"),
        )
    }

    pub fn client_ip_with_trust(
        headers: &HeaderMap,
        peer: Option<SocketAddr>,
        trust_proxy: bool,
    ) -> String {
        if trust_proxy {
            if let Some(last) = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit(',').next())
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                return last.to_string();
            }
        }
        peer.map(|addr| addr.ip().to_string())
            .unwrap_or_else(|| "unknown".to_string())
    }

    pub fn check_and_record(
        &self,
        bucket: &str,
        client_ip: &str,
        max_calls: usize,
        window_seconds: u64,
    ) -> Result<(), AppError> {
        let now = Instant::now();
        self.check_and_record_at(bucket, client_ip, max_calls, window_seconds, now)
    }

    pub fn check_and_record_at(
        &self,
        bucket: &str,
        client_ip: &str,
        max_calls: usize,
        window_seconds: u64,
        now: Instant,
    ) -> Result<(), AppError> {
        if self.buckets.len() > MAX_BUCKETS {
            self.prune_stale(now);
        }

        let window = Duration::from_secs(window_seconds.max(1));
        let key = (bucket.to_string(), client_ip.to_string());
        let mut entry = self.buckets.entry(key).or_insert_with(|| BucketState {
            hits: VecDeque::new(),
            window,
        });
        entry.window = window;

        while let Some(&front) = entry.hits.front() {
            if now.saturating_duration_since(front) > window {
                entry.hits.pop_front();
            } else {
                break;
            }
        }

        if entry.hits.len() >= max_calls {
            let elapsed = entry
                .hits
                .front()
                .map(|&front| now.saturating_duration_since(front))
                .unwrap_or(Duration::ZERO);
            let remaining = window.saturating_sub(elapsed).as_secs().max(1);
            return Err(AppError::TooManyRequests {
                message: "Too many requests. Please try again later.".to_string(),
                retry_after_secs: remaining,
            });
        }

        entry.hits.push_back(now);
        Ok(())
    }

    pub fn reset(&self) {
        self.buckets.clear();
    }

    fn prune_stale(&self, now: Instant) {
        self.buckets.retain(|_, state| {
            state
                .hits
                .back()
                .is_some_and(|&last| now.saturating_duration_since(last) <= state.window)
        });

        if self.buckets.len() <= MAX_BUCKETS {
            return;
        }

        let excess = self.buckets.len() - MAX_BUCKETS;
        let mut entries: Vec<((String, String), Instant)> = self
            .buckets
            .iter()
            .map(|r| {
                let expiry = r
                    .value()
                    .hits
                    .back()
                    .copied()
                    .unwrap_or(now)
                    .checked_add(r.value().window)
                    .unwrap_or(now);
                (r.key().clone(), expiry)
            })
            .collect();
        entries.sort_by_key(|(_, exp)| *exp);
        for (key, _) in entries.into_iter().take(excess) {
            self.buckets.remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_excess_requests_and_preserves_long_window_buckets() {
        let limiter = RateLimiter::new();
        let t0 = Instant::now();

        assert!(limiter
            .check_and_record_at("subscribe", "1.2.3.4", 2, 3600, t0)
            .is_ok());
        assert!(limiter
            .check_and_record_at("subscribe", "1.2.3.4", 2, 3600, t0 + Duration::from_secs(1))
            .is_ok());
        assert!(matches!(
            limiter.check_and_record_at(
                "subscribe",
                "1.2.3.4",
                2,
                3600,
                t0 + Duration::from_secs(2)
            ),
            Err(AppError::TooManyRequests { .. })
        ));

        let t_later = t0 + Duration::from_secs(120);
        for i in 0..1010 {
            let ip = format!("10.0.{}.{}", i / 256, i % 256);
            let _ = limiter.check_and_record_at("chat", &ip, 20, 60, t_later);
        }
        // The 3600s subscribe bucket at t0 must still be retained after short 60s pruning!
        assert!(matches!(
            limiter.check_and_record_at(
                "subscribe",
                "1.2.3.4",
                2,
                3600,
                t_later + Duration::from_secs(5)
            ),
            Err(AppError::TooManyRequests { .. })
        ));
    }

    #[test]
    fn client_ip_ignores_untrusted_forwarded_header_and_uses_last_hop_when_trusted() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            "1.1.1.1, 198.51.100.42"
                .parse()
                .expect("valid header value"),
        );
        let peer: SocketAddr = "127.0.0.1:9000".parse().expect("valid addr");

        assert_eq!(
            RateLimiter::client_ip_with_trust(&headers, Some(peer), false),
            "127.0.0.1"
        );
        assert_eq!(
            RateLimiter::client_ip_with_trust(&headers, Some(peer), true),
            "198.51.100.42"
        );
    }
}
