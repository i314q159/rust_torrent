//! 全局令牌桶限速器（limit 为 0/None 表示不限制）。
// 后续任务接入 Session 下载/上传路径前，先允许未使用告警。
#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(super) struct RateLimiter {
    limit: AtomicU64,
    state: Mutex<Bucket>,
}

struct Bucket {
    tokens: f64,
    last: Instant,
}

impl RateLimiter {
    pub(super) fn new(limit: Option<u64>) -> Self {
        Self {
            limit: AtomicU64::new(limit.unwrap_or(0)),
            state: Mutex::new(Bucket {
                tokens: 0.0,
                last: Instant::now(),
            }),
        }
    }

    pub(super) fn set_limit(&self, limit: Option<u64>) {
        self.limit.store(limit.unwrap_or(0), Ordering::Relaxed);
        let mut bucket = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bucket.tokens = 0.0;
        bucket.last = Instant::now();
    }

    pub(super) fn limit(&self) -> Option<u64> {
        match self.limit.load(Ordering::Relaxed) {
            0 => None,
            value => Some(value),
        }
    }

    /// 获取 `bytes` 字节配额；超过速率上限时等待令牌。
    pub(super) async fn acquire(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        loop {
            let limit = self.limit.load(Ordering::Relaxed);
            if limit == 0 {
                return;
            }
            let wait_seconds = {
                let mut bucket = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = Instant::now();
                let elapsed = now.duration_since(bucket.last).as_secs_f64();
                bucket.last = now;
                // 允许单次超过 1 秒配额的请求累积到足以完成（否则 bytes > limit 时永远无法满足）。
                let cap = (limit as f64).max(bytes as f64);
                bucket.tokens = (bucket.tokens + elapsed * limit as f64).min(cap);
                if bucket.tokens >= bytes as f64 {
                    bucket.tokens -= bytes as f64;
                    return;
                }
                (bytes as f64 - bucket.tokens) / limit as f64
            };
            tokio::time::sleep(Duration::from_secs_f64(wait_seconds.max(0.001))).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test]
    async fn unlimited_acquire_returns_immediately() {
        let limiter = RateLimiter::new(None);
        let start = Instant::now();
        limiter.acquire(1024 * 1024).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(limiter.limit(), None);
    }

    #[tokio::test]
    async fn limited_acquire_waits_for_tokens() {
        let limiter = RateLimiter::new(Some(2_000));
        let start = Instant::now();
        limiter.acquire(400).await;
        let elapsed = start.elapsed();
        assert!(elapsed >= Duration::from_millis(150), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    }

    #[tokio::test]
    async fn acquire_larger_than_limit_does_not_hang() {
        let limiter = RateLimiter::new(Some(5_000));
        let start = Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(3), limiter.acquire(5_500)).await;
        let elapsed = start.elapsed();
        assert!(result.is_ok(), "acquire timed out after {elapsed:?}");
        assert!(elapsed >= Duration::from_secs(1), "elapsed {elapsed:?}");
        assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    }

    #[tokio::test]
    async fn set_limit_changes_rate_and_unlimited_bypasses() {
        let limiter = RateLimiter::new(Some(1_000));
        limiter.set_limit(None);
        assert_eq!(limiter.limit(), None);
        let start = Instant::now();
        limiter.acquire(10_000).await;
        assert!(start.elapsed() < Duration::from_millis(200));
        limiter.set_limit(Some(4_000));
        assert_eq!(limiter.limit(), Some(4_000));
    }
}
