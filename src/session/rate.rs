//! 会话级令牌桶限速器。
//!
//! 桶容量固定为 1 秒配额（`limit` 字节），与 M2「1 秒配额」约定一致；单次请求
//! 超过桶容量时由后台调度器分多次发放令牌，不会因为 `bytes > limit` 而永久阻塞。
//!
//! 所有 `acquire` 调用都进入同一个 FIFO 等待队列，由单一后台任务按令牌到达节奏
//! 发放，从而保证跨 torrent / 跨 peer 的排队公平，避免大请求在旧的「各自睡眠、
//! 醒来重抢」实现中被持续到达的小请求饿死。

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};

/// 单次发放给一个等待者的最大令牌数（字节）。大请求被拆成多个量子轮询发放，
/// 避免单个超大请求长期霸占令牌、饿死队列后方的小请求。
const GRANT_QUANTUM: f64 = 16.0 * 1024.0;
/// 无令牌可发时的最小唤醒间隔，避免极端情况下忙等。
const MIN_WAKEUP: Duration = Duration::from_millis(1);

enum Control {
    Acquire {
        bytes: usize,
        reply: oneshot::Sender<()>,
    },
    /// 限速值被修改：清空桶内累积令牌并重置计时起点，与旧实现语义一致。
    Reset,
}

struct Waiter {
    remaining: f64,
    reply: oneshot::Sender<()>,
}

/// 共享限速器：`None` 表示不限速。
pub(super) struct RateLimiter {
    limit: Arc<AtomicU64>,
    tx: mpsc::UnboundedSender<Control>,
    /// 后台调度器接收端：惰性启动时取出并 move 进任务（避免在无 runtime 的同步单测中 spawn）。
    rx: std::sync::Mutex<Option<mpsc::UnboundedReceiver<Control>>>,
    spawned: std::sync::Once,
}

impl RateLimiter {
    pub(super) fn new(limit: Option<u64>) -> Self {
        let limit = Arc::new(AtomicU64::new(limit.unwrap_or(0)));
        let (tx, rx) = mpsc::unbounded_channel();
        // 不在构造时 spawn：SessionInner 可能在没有 Tokio runtime 的同步 `#[test]` 中构造，
        // 此时 tokio::spawn 会 panic。后台调度器改为首次 acquire（必在 async 上下文）时惰性启动。
        Self {
            limit,
            tx,
            rx: std::sync::Mutex::new(Some(rx)),
            spawned: std::sync::Once::new(),
        }
    }

    /// 惰性启动唯一的后台调度任务；重复调用安全（Once）。
    fn ensure_worker(&self) {
        self.spawned.call_once(|| {
            let mut guard = self.rx.lock().expect("rate limiter rx lock poisoned");
            if let Some(rx) = guard.take() {
                tokio::spawn(run_limiter(Arc::clone(&self.limit), rx));
            }
        });
    }

    pub(super) fn set_limit(&self, limit: Option<u64>) {
        self.limit.store(limit.unwrap_or(0), Ordering::Relaxed);
        let _ = self.tx.send(Control::Reset);
    }

    pub(super) fn limit(&self) -> Option<u64> {
        match self.limit.load(Ordering::Relaxed) {
            0 => None,
            value => Some(value),
        }
    }

    /// 等待并消耗 `bytes` 个令牌。不限速或 `bytes == 0` 时立即返回。
    ///
    /// 该方法只负责把请求放入公平队列并等待发放，调用方（peer 事件循环）不会
    /// 因为限速而阻塞：实际等待发生在限速器后台任务中。
    pub(super) async fn acquire(&self, bytes: usize) {
        if bytes == 0 || self.limit.load(Ordering::Relaxed) == 0 {
            return;
        }
        self.ensure_worker();
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(Control::Acquire {
                bytes,
                reply: reply_tx,
            })
            .is_err()
        {
            // 后台任务已退出（理论上仅发生在会话关闭后）：放行以避免调用方永久等待。
            return;
        }
        let _ = reply_rx.await;
    }
}

async fn run_limiter(limit: Arc<AtomicU64>, mut rx: mpsc::UnboundedReceiver<Control>) {
    // 桶内可用令牌（浮点以支持亚字节速率），上限恒为当前 limit（1 秒配额）。
    let mut tokens = 0.0f64;
    let mut last = Instant::now();
    let mut waiters: VecDeque<Waiter> = VecDeque::new();

    loop {
        // 1. 按经过时间补充令牌，桶容量固定为 limit。
        let now = Instant::now();
        let rate = limit.load(Ordering::Relaxed) as f64;
        let elapsed = now.duration_since(last).as_secs_f64();
        last = now;
        if rate > 0.0 {
            tokens = (tokens + elapsed * rate).min(rate);
        }

        // 2. 发放令牌。
        if rate == 0.0 {
            // 不限速：立即满足全部等待者。
            for waiter in waiters.drain(..) {
                let _ = waiter.reply.send(());
            }
            tokens = 0.0;
        } else {
            // 轮询（round-robin）发放：每轮每个等待者最多取 GRANT_QUANTUM，
            // 未完成的等待者排到队尾，保证混合大小请求都能持续推进、不被饿死。
            let mut requeued: VecDeque<Waiter> = VecDeque::new();
            let mut budget = tokens;
            while budget > 0.0 {
                let Some(mut waiter) = waiters.pop_front() else {
                    break;
                };
                let grant = budget.min(waiter.remaining).min(GRANT_QUANTUM);
                budget -= grant;
                waiter.remaining -= grant;
                if waiter.remaining <= 0.0 {
                    let _ = waiter.reply.send(());
                } else {
                    requeued.push_back(waiter);
                }
            }
            // 本轮未被处理的等待者仍在 `waiters` 中（位于队首），已处理但未完成的
            // 排到队尾，形成公平轮转。
            waiters.extend(requeued);
            tokens = budget;
        }

        // 3. 等待新请求/重置，或睡到下一批令牌可用。
        let delay = next_wakeup(&waiters, tokens, rate);
        match delay {
            None => {
                let Some(message) = rx.recv().await else {
                    return;
                };
                handle_control(message, &mut waiters, &mut tokens, &mut last);
            }
            Some(delay) => {
                tokio::select! {
                    message = rx.recv() => {
                        let Some(message) = message else { return };
                        handle_control(message, &mut waiters, &mut tokens, &mut last);
                    }
                    _ = tokio::time::sleep(delay) => {}
                }
            }
        }
    }
}

fn handle_control(
    message: Control,
    waiters: &mut VecDeque<Waiter>,
    tokens: &mut f64,
    last: &mut Instant,
) {
    match message {
        Control::Acquire { bytes, reply } => {
            waiters.push_back(Waiter {
                remaining: bytes as f64,
                reply,
            });
        }
        Control::Reset => {
            *tokens = 0.0;
            *last = Instant::now();
        }
    }
}

/// 计算下一次唤醒时长：队列空时返回 `None`（阻塞等待新消息）；否则睡到队首
/// 等待者至少能拿到一个量子/剩余令牌。
fn next_wakeup(waiters: &VecDeque<Waiter>, tokens: f64, rate: f64) -> Option<Duration> {
    if waiters.is_empty() || rate <= 0.0 {
        return None;
    }
    let Some(head) = waiters.front() else {
        return None;
    };
    let needed = head.remaining.min(GRANT_QUANTUM);
    let deficit = (needed - tokens).max(0.0);
    if deficit <= 0.0 {
        return Some(Duration::ZERO);
    }
    let secs = deficit / rate;
    Some(Duration::from_secs_f64(secs).max(MIN_WAKEUP))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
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

    /// BF-RATE-01：大请求与多个小请求混合排队时，轮询发放保证小请求不被饿死，
    /// 且所有请求都在有界时间内完成（桶容量固定为 limit，大请求拆量子发放）。
    #[tokio::test]
    async fn rate_limiter_mixed_size_requests_do_not_starve() {
        let limiter = Arc::new(RateLimiter::new(Some(2_000)));
        let order = Arc::new(Mutex::new(Vec::<usize>::new()));
        let mut handles = Vec::new();

        // 大请求先入队。
        let big_limiter = Arc::clone(&limiter);
        let big_order = Arc::clone(&order);
        handles.push(tokio::spawn(async move {
            big_limiter.acquire(4_000).await;
            big_order.lock().unwrap().push(0);
        }));
        // 给大请求一点时间进入等待队列，再并发提交小请求，制造混合大小排队。
        tokio::time::sleep(Duration::from_millis(100)).await;
        for id in 1..=8usize {
            let limiter = Arc::clone(&limiter);
            let order = Arc::clone(&order);
            handles.push(tokio::spawn(async move {
                limiter.acquire(100).await;
                order.lock().unwrap().push(id);
            }));
        }

        let all = tokio::time::timeout(Duration::from_secs(15), async {
            for handle in handles {
                let _ = handle.await;
            }
        })
        .await;
        assert!(all.is_ok(), "all mixed-size acquires must complete within 15s");

        let order = order.lock().unwrap();
        assert!(order.contains(&0), "big request must complete: {order:?}");
        assert_eq!(order.len(), 9, "all 9 requests must complete: {order:?}");
        let big_pos = order.iter().position(|&id| id == 0).unwrap();
        let smalls_before_big = order[..big_pos].iter().filter(|&&id| id != 0).count();
        assert!(
            smalls_before_big >= 1,
            "small requests should interleave before the large one (not strict FIFO): {order:?}"
        );
    }
}
