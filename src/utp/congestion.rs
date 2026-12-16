//! LEDBAT 拥塞控制（BEP 29）。
//!
//! 实现 BEP 29 “Congestion Control” 一节给出的公式，并核对 libtorrent/uTP
//! 的常量取值：
//!
//! - `CCONTROL_TARGET = 100_000 µs`（100 ms）：BEP 29 公式常量；libtorrent
//!   `settings_pack.cpp` 中 `utp_target_delay` 默认 100 ms，RC_2_0
//!   `utp_stream.cpp` `do_ledbat()` 使用同一目标。
//! - `MAX_CWND_INCREASE_PACKETS_PER_RTT = 1`：BEP 29 公式常量（每个 RTT
//!   最多增加 1 个包的窗口）；libtorrent 经典实现同名常量为 1。
//! - `base_delay` 取最近 2 分钟滑动窗口内的最小延迟：BEP 29
//!   “sliding minimum of the lowest value for the last two minutes”；
//!   libtorrent 用 `m_their_delay_hist`/`m_delay_hist` 维护该窗口。
//! - 丢包后 `max_window *= 0.5`：BEP 29 2012 年更新的 post-history 规则。
//! - 超时把 `packet_size` 与 `max_window` 降到最小 150 字节：BEP 29
//!   “set its packet_size and max_window to the smallest packet size (150 bytes)”。
//! - 包大小自适应区间 `150..=1400`：BEP 29 packet sizes 节；libtorrent
//!   `MIN_PACKET_SIZE=150`、`MAX_PACKET_SIZE=1400`。
//! - RTO：`max(rtt + rtt_var*4, 500ms)`，初始 1000 ms，连续超时翻倍：
//!   BEP 29 “Retransmission timeout”；libtorrent `utp_min_timeout` 默认
//!   500 ms、`utp_connect_timeout` 默认 3000 ms，RC_2_0 `packet_timeout()`
//!   同样以 500 ms 为下限并在超时时指数退避（上限 60 s）。
//!
//! 说明：BEP 29 伪代码中 `window_factor = outstanding_packet / max_window`
//! 未显式乘 MSS；本实现严格按计划给出的公式以 `f64` 计算（`max_window`
//! 以字节计，`outstanding_bytes` 为在途字节数，二者同量纲，因子无量纲）。
//! libtorrent 实际代码以 `acked_bytes * MSS / cwnd` 做包量级缩放，语义一致。

use std::collections::VecDeque;

/// LEDBAT 目标排队延迟（微秒）：100 ms。
pub const CCONTROL_TARGET_US: u64 = 100_000;
/// 每个 RTT 允许的最大窗口增长（包数）。
pub const MAX_CWND_INCREASE_PACKETS_PER_RTT: f64 = 1.0;
/// `base_delay` 滑动窗口长度（微秒）：最近 2 分钟。
pub const BASE_DELAY_WINDOW_US: u64 = 120_000_000;
/// 最小包大小（字节）。
pub const MIN_PACKET_SIZE: u32 = 150;
/// 最大包大小（字节）。
pub const MAX_PACKET_SIZE: u32 = 1400;
/// 丢包时窗口乘性下降因子。
pub const LOSS_FACTOR: f64 = 0.5;
/// 初始 RTO（毫秒）。
pub const INITIAL_RTO_MS: u64 = 1000;
/// RTO 下限（毫秒）。
pub const MIN_RTO_MS: u64 = 500;
/// RTO 指数退避上限（毫秒），对齐 libtorrent RC_2_0 的 60 s 上限。
pub const MAX_RTO_MS: u64 = 60_000;
/// 包大小自适应步进（字节）。
pub const PACKET_SIZE_STEP: u32 = 150;
/// 初始拥塞窗口（字节）：2 个满包，与旧版 Rust uTP 实现 `INIT_CWND=2*MSS` 一致。
pub const INITIAL_CWND_BYTES: f64 = 2.0 * MAX_PACKET_SIZE as f64;

/// LEDBAT 拥塞控制器（纯逻辑，时间由调用方注入，便于单测）。
#[derive(Debug, Clone)]
pub struct Ledbat {
    /// `(采样时刻 monotonic_us, timestamp_difference_us)` 滑动窗口。
    delay_samples: VecDeque<(u64, u32)>,
    /// 窗口内最小延迟（微秒）。
    base_delay_us: u32,
    /// 本次样本相对 base_delay 的排队延迟（微秒，非负）。
    our_delay_us: i64,
    /// `CCONTROL_TARGET - our_delay`（微秒）。
    off_target_us: i64,
    /// `off_target / CCONTROL_TARGET`，范围约 [-1, 1]。
    delay_factor: f64,
    /// `outstanding_bytes / max_window`。
    window_factor: f64,
    /// 本次计算出的窗口增量。
    scaled_gain: f64,
    /// 拥塞窗口（字节），下限 0。
    max_window: f64,
    /// 当前包大小（字节），始终在 150..=1400。
    packet_size: u32,
    /// 平滑 RTT（毫秒）。
    rtt_ms: f64,
    /// RTT 方差（毫秒）。
    rtt_var_ms: f64,
    /// 当前重传超时（毫秒）。
    rto_ms: u64,
    /// 连续超时次数（收到有效 ACK 后清零）。
    consecutive_timeouts: u32,
    /// 最近一次延迟样本（微秒），便于观测/测试。
    last_sample_delay_us: u32,
}

impl Default for Ledbat {
    fn default() -> Self {
        Self::new()
    }
}

impl Ledbat {
    /// 使用默认初始窗口与包大小构造。
    pub fn new() -> Self {
        Self {
            delay_samples: VecDeque::new(),
            base_delay_us: 0,
            our_delay_us: 0,
            off_target_us: 0,
            delay_factor: 0.0,
            window_factor: 0.0,
            scaled_gain: 0.0,
            max_window: INITIAL_CWND_BYTES,
            packet_size: MAX_PACKET_SIZE,
            rtt_ms: 0.0,
            rtt_var_ms: 0.0,
            rto_ms: INITIAL_RTO_MS,
            consecutive_timeouts: 0,
            last_sample_delay_us: 0,
        }
    }

    /// 以指定初始窗口构造（测试/调优用）。
    pub(crate) fn with_initial_window(max_window: f64, packet_size: u32) -> Self {
        let mut this = Self::new();
        this.max_window = max_window.max(0.0);
        this.packet_size = clamp_packet_size(packet_size);
        this
    }

    /// 当前拥塞窗口（字节）。
    pub fn max_window(&self) -> f64 {
        self.max_window
    }

    /// 当前包大小（字节）。
    pub fn packet_size(&self) -> u32 {
        self.packet_size
    }

    /// 当前 RTO（毫秒）。
    pub fn rto_ms(&self) -> u64 {
        self.rto_ms
    }

    /// 连续超时次数。
    pub fn consecutive_timeouts(&self) -> u32 {
        self.consecutive_timeouts
    }

    /// 最近一次 `our_delay`（微秒）。
    pub fn our_delay_us(&self) -> i64 {
        self.our_delay_us
    }

    /// 最近一次 `off_target`（微秒）。
    pub fn off_target_us(&self) -> i64 {
        self.off_target_us
    }

    /// 最近一次 `delay_factor`。
    pub fn delay_factor(&self) -> f64 {
        self.delay_factor
    }

    /// 最近一次 `window_factor`。
    pub fn window_factor(&self) -> f64 {
        self.window_factor
    }

    /// 最近一次 `scaled_gain`。
    pub fn scaled_gain(&self) -> f64 {
        self.scaled_gain
    }

    /// 当前 `base_delay`（微秒）。
    pub fn base_delay_us(&self) -> u32 {
        self.base_delay_us
    }

    /// 最近一次原始延迟样本（微秒）。
    pub fn last_sample_delay_us(&self) -> u32 {
        self.last_sample_delay_us
    }

    /// 记录一个延迟样本并按 BEP 29 公式更新窗口。
    ///
    /// - `timestamp_difference_us`：收到报文头中的 `timestamp_difference`。
    /// - `now_us`：单调时钟微秒（调用方注入，便于测试）。
    /// - `outstanding_bytes`：当前在途字节数（BEP 的 `cur_window`）。
    pub fn record_delay_sample(
        &mut self,
        timestamp_difference_us: u32,
        now_us: u64,
        outstanding_bytes: u64,
    ) {
        // 1) 滑动窗口：剔除超过 2 分钟的旧样本。
        while let Some((sample_time, _)) = self.delay_samples.front() {
            if now_us.saturating_sub(*sample_time) > BASE_DELAY_WINDOW_US {
                self.delay_samples.pop_front();
            } else {
                break;
            }
        }
        self.delay_samples
            .push_back((now_us, timestamp_difference_us));
        self.last_sample_delay_us = timestamp_difference_us;

        // 2) base_delay = 窗口内最小值。
        self.base_delay_us = self
            .delay_samples
            .iter()
            .map(|(_, delay)| *delay)
            .min()
            .unwrap_or(timestamp_difference_us);

        // 3) our_delay = timestamp_difference - base_delay（非负）。
        self.our_delay_us =
            (timestamp_difference_us as i64 - self.base_delay_us as i64).max(0);

        // 4) off_target = CCONTROL_TARGET - our_delay。
        self.off_target_us = CCONTROL_TARGET_US as i64 - self.our_delay_us;

        // 5) delay_factor = off_target / CCONTROL_TARGET。
        self.delay_factor = self.off_target_us as f64 / CCONTROL_TARGET_US as f64;

        // 6) window_factor = outstanding / max_window。
        self.window_factor = if self.max_window > 0.0 {
            outstanding_bytes as f64 / self.max_window
        } else {
            0.0
        };

        // 7) scaled_gain = MAX_CWND_INCREASE_PACKETS_PER_RTT * delay_factor * window_factor。
        self.scaled_gain = MAX_CWND_INCREASE_PACKETS_PER_RTT
            * self.delay_factor
            * self.window_factor;

        // 8) max_window += scaled_gain，下限 0。
        self.max_window = (self.max_window + self.scaled_gain).max(0.0);
    }

    /// 丢包（快速重传/SACK 判定）：窗口减半，下限 0。
    pub fn on_packet_loss(&mut self) {
        self.max_window = (self.max_window * LOSS_FACTOR).max(0.0);
    }

    /// 超时：窗口与包大小降到最小 150 字节，RTO 翻倍并记录连续超时。
    pub fn on_timeout(&mut self) {
        self.packet_size = MIN_PACKET_SIZE;
        self.max_window = MIN_PACKET_SIZE as f64;
        self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        self.rto_ms = self.rto_ms.saturating_mul(2).min(MAX_RTO_MS);
    }

    /// 收到有效 ACK 并测得 RTT 样本（毫秒）后更新 RTT 估计与 RTO。
    ///
    /// 采用 BEP 29 / Jacobson 公式：
    /// `rtt_var += (|rtt - sample| - rtt_var) / 4`
    /// `rtt += (sample - rtt) / 8`
    /// `rto = max(rtt + rtt_var*4, 500ms)`。
    pub fn update_rtt(&mut self, sample_rtt_ms: f64) {
        let delta = sample_rtt_ms - self.rtt_ms;
        self.rtt_var_ms += (delta.abs() - self.rtt_var_ms) / 4.0;
        self.rtt_ms += delta / 8.0;
        let rto = self.rtt_ms + self.rtt_var_ms * 4.0;
        self.rto_ms = rto.max(MIN_RTO_MS as f64) as u64;
        self.consecutive_timeouts = 0;
    }

    /// 低延迟时尝试增大包大小（向 1400 靠拢）。
    pub fn grow_packet_size(&mut self) {
        self.packet_size = clamp_packet_size(self.packet_size.saturating_add(PACKET_SIZE_STEP));
    }

    /// 拥塞时减小包大小（向 150 靠拢）。
    pub fn shrink_packet_size(&mut self) {
        self.packet_size = clamp_packet_size(self.packet_size / 2);
    }

    /// 计算当前窗口允许再发送的字节数（同时受本地 cwnd 与对端通告窗口限制）。
    pub fn available_bytes(&self, bytes_in_flight: u64, remote_wnd: u32) -> u64 {
        let cwnd_room = (self.max_window as u64).saturating_sub(bytes_in_flight);
        let wnd_room = remote_wnd as u64;
        cwnd_room.min(wnd_room)
    }
}

/// 把包大小限制在 `150..=1400`。
pub fn clamp_packet_size(size: u32) -> u32 {
    size.clamp(MIN_PACKET_SIZE, MAX_PACKET_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_delay_grows_window_high_delay_shrinks() {
        let mut ledbat = Ledbat::with_initial_window(1000.0, 1400);

        // 低延迟样本：base=1000，our_delay=0，off_target=100000，factor=1。
        ledbat.record_delay_sample(1000, 0, 1000);
        let before = ledbat.max_window();
        assert!(ledbat.delay_factor() > 0.99);
        assert!(ledbat.scaled_gain() > 0.0);
        ledbat.record_delay_sample(1000, 1_000_000, 1000);
        assert!(ledbat.max_window() > before, "low delay must grow cwnd");

        // 高延迟样本（仍在 2 分钟窗口内，base 保持 1000）：our_delay 远超目标。
        let before = ledbat.max_window();
        ledbat.record_delay_sample(500_000, 2_000_000, 1000);
        assert!(ledbat.our_delay_us() > CCONTROL_TARGET_US as i64);
        assert!(ledbat.delay_factor() < 0.0);
        assert!(ledbat.max_window() < before, "high delay must shrink cwnd");
    }

    #[test]
    fn loss_halves_window_toward_zero() {
        let mut ledbat = Ledbat::with_initial_window(1000.0, 1400);
        ledbat.on_packet_loss();
        assert!((ledbat.max_window() - 500.0).abs() < f64::EPSILON);
        ledbat.on_packet_loss();
        assert!((ledbat.max_window() - 250.0).abs() < f64::EPSILON);

        // 连续丢包按 0.5 衰减，渐近 0 且永不为负（纯乘法不会精确到 0）。
        for _ in 0..60 {
            ledbat.on_packet_loss();
        }
        assert!(ledbat.max_window() >= 0.0);
        assert!(ledbat.max_window() < 1e-9);
    }

    #[test]
    fn negative_gain_clamps_window_to_zero() {
        let mut ledbat = Ledbat::with_initial_window(100.0, 1400);
        // 先建立 base_delay=1000（首个样本自身即最小值，our_delay=0）。
        ledbat.record_delay_sample(1000, 0, 0);
        // 高延迟样本：our_delay≈199000，delay_factor≈-0.99，
        // window_factor=100000/100=1000，scaled_gain≈-990，窗口被下限 0 截断。
        ledbat.record_delay_sample(200_000, 1000, 100_000);
        assert_eq!(ledbat.max_window(), 0.0);
    }

    #[test]
    fn timeout_resets_window_and_packet_size_and_doubles_rto() {
        let mut ledbat = Ledbat::new();
        ledbat.update_rtt(100.0); // rto 至少 500ms
        let rto_after_ack = ledbat.rto_ms();
        assert!(rto_after_ack >= MIN_RTO_MS);

        ledbat.on_timeout();
        assert_eq!(ledbat.packet_size(), MIN_PACKET_SIZE);
        assert_eq!(ledbat.max_window(), MIN_PACKET_SIZE as f64);
        assert_eq!(ledbat.rto_ms(), rto_after_ack.saturating_mul(2));
        assert_eq!(ledbat.consecutive_timeouts(), 1);

        ledbat.on_timeout();
        assert_eq!(ledbat.rto_ms(), rto_after_ack.saturating_mul(4));
        assert_eq!(ledbat.consecutive_timeouts(), 2);

        // 上限 60s。
        for _ in 0..20 {
            ledbat.on_timeout();
        }
        assert_eq!(ledbat.rto_ms(), MAX_RTO_MS);
    }

    #[test]
    fn packet_size_stays_in_range() {
        let mut ledbat = Ledbat::new();
        for _ in 0..20 {
            ledbat.grow_packet_size();
        }
        assert_eq!(ledbat.packet_size(), MAX_PACKET_SIZE);
        for _ in 0..20 {
            ledbat.shrink_packet_size();
        }
        assert_eq!(ledbat.packet_size(), MIN_PACKET_SIZE);
        assert_eq!(clamp_packet_size(10), MIN_PACKET_SIZE);
        assert_eq!(clamp_packet_size(99999), MAX_PACKET_SIZE);
    }

    #[test]
    fn base_delay_sliding_window_expires_after_two_minutes() {
        let mut ledbat = Ledbat::new();
        ledbat.record_delay_sample(1000, 0, 0);
        assert_eq!(ledbat.base_delay_us(), 1000);
        // 119 秒后低样本仍在窗口内。
        ledbat.record_delay_sample(5000, 119_000_000, 0);
        assert_eq!(ledbat.base_delay_us(), 1000);
        // 超过 120 秒后旧样本被剔除，base 抬升到当前最小值。
        ledbat.record_delay_sample(5000, 121_000_000, 0);
        assert_eq!(ledbat.base_delay_us(), 5000);
    }

    #[test]
    fn rto_formula_floor_and_rtt_update() {
        let mut ledbat = Ledbat::new();
        // 极小 RTT 也必须被 500ms 下限托底。
        ledbat.update_rtt(0.1);
        assert_eq!(ledbat.rto_ms(), MIN_RTO_MS);
        // 大 RTT 时 rto = rtt + 4*rtt_var（首样本 rtt_var=sample/4）。
        let mut ledbat = Ledbat::new();
        ledbat.update_rtt(1000.0);
        assert!(ledbat.rto_ms() >= 1000);
        assert_eq!(ledbat.consecutive_timeouts(), 0);
    }
}
