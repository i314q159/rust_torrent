//! IP 过滤表（eMule/P2P `ipfilter.dat` 语法与 `start-end` 简写）。
//!
//! 语法（参考 eMule 官方帮助与 aMule 文件格式文档）：
//! - 完整行：`start - end , level , name`，例如
//!   `1.2.3.0 - 1.2.3.255 , 127 , Blocklist`；
//! - 简写：`start-end`（无逗号、无 level/name）；
//! - `//` 或 `#` 起始的整行为注释，行内 `//` 之后内容忽略；空行忽略；
//! - 非法行计入 [`FilterStats::skipped_lines`]，不中断加载。
//!
//! 数据模型只保存合并后的区间（不保存 level），因此按本任务约定：**所有合法
//! 区间均为拒绝区间**，[`IpFilter::allows`] 对落在任一区间内的地址返回 `false`。
//! eMule 原生“level 低于阈值才封锁”的分级语义未纳入该结构（见最终报告偏差说明）。
//!
//! 硬上限（Global Constraints）：文件 ≤ 32 MiB、行数 ≤ 1_000_000。

// 本模块是 Task 11 的协议本体；Session 集成（按配置加载、应用到出入站与 DHT）
// 由后续任务完成，在此之前模块尚未被非测试代码引用。为保持“编译/测试零警告”，
// 对本模块暂存的公开 API 允许 dead_code；待 Session 集成接入后可移除本属性。
#![allow(dead_code)]

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use thiserror::Error;

/// ipfilter 文件大小硬上限：32 MiB。
pub const MAX_FILTER_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// 行数硬上限：1_000_000。
pub const MAX_FILTER_LINES: usize = 1_000_000;

/// IP 过滤加载错误。
#[derive(Debug, Error)]
pub enum FilterError {
    /// 文件超过 32 MiB 硬上限。
    #[error("ipfilter file too large: {size} bytes (limit {limit} bytes)")]
    FileTooLarge {
        /// 实际文件大小。
        size: u64,
        /// 大小上限。
        limit: u64,
    },
    /// 行数超过 1_000_000 硬上限。
    #[error("ipfilter has too many lines (limit {limit})")]
    TooManyLines {
        /// 行数上限。
        limit: usize,
    },
    /// 文件不是合法 UTF-8。
    #[error("ipfilter is not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    /// 读取文件失败。
    #[error("failed to read ipfilter: {0}")]
    Io(#[from] std::io::Error),
}

/// 过滤表统计信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterStats {
    /// 合并后的区间总数（v4 + v6）。
    pub ranges: usize,
    /// 被跳过的非法行数（注释/空行不计入）。
    pub skipped_lines: usize,
}

/// IP 过滤表：v4/v6 区间均按起点排序并合并重叠区间。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpFilter {
    ranges_v4: Vec<(u32, u32)>,
    ranges_v6: Vec<(u128, u128)>,
    skipped_lines: usize,
}

impl IpFilter {
    /// 从文本解析过滤表（行数受 [`MAX_FILTER_LINES`] 限制）。
    pub fn from_str(text: &str) -> Result<Self, FilterError> {
        Self::parse(text, MAX_FILTER_LINES)
    }

    /// 从文件加载过滤表：先校验大小 ≤ 32 MiB，再读取并解析。
    pub fn from_file(path: &Path) -> Result<Self, FilterError> {
        let metadata = fs::metadata(path)?;
        let size = metadata.len();
        if size > MAX_FILTER_FILE_BYTES {
            return Err(FilterError::FileTooLarge {
                size,
                limit: MAX_FILTER_FILE_BYTES,
            });
        }
        let bytes = fs::read(path)?;
        let text = std::str::from_utf8(&bytes)?;
        Self::parse(text, MAX_FILTER_LINES)
    }

    /// 判断地址是否允许通过（落在任一拒绝区间内返回 `false`）。
    ///
    /// 二分查找，复杂度 O(log n)。IPv4-mapped IPv6（`::ffff:a.b.c.d`）
    /// 会同时按 v6 表与 v4 表判定。
    pub fn allows(&self, ip: IpAddr) -> bool {
        match ip {
            IpAddr::V4(v4) => !contains_range(&self.ranges_v4, u32::from(v4)),
            IpAddr::V6(v6) => {
                if contains_range(&self.ranges_v6, u128::from(v6)) {
                    return false;
                }
                if let Some(mapped) = v6.to_ipv4_mapped() {
                    if contains_range(&self.ranges_v4, u32::from(mapped)) {
                        return false;
                    }
                }
                true
            }
        }
    }

    /// 统计信息：合并后区间数与跳过的非法行数。
    pub fn stats(&self) -> FilterStats {
        FilterStats {
            ranges: self.ranges_v4.len() + self.ranges_v6.len(),
            skipped_lines: self.skipped_lines,
        }
    }

    /// 已合并的 IPv4 区间（起点, 终点），供调试/集成使用。
    pub fn v4_ranges(&self) -> &[(u32, u32)] {
        &self.ranges_v4
    }

    /// 已合并的 IPv6 区间（起点, 终点），供调试/集成使用。
    pub fn v6_ranges(&self) -> &[(u128, u128)] {
        &self.ranges_v6
    }

    fn parse(text: &str, max_lines: usize) -> Result<Self, FilterError> {
        let mut ranges_v4 = Vec::new();
        let mut ranges_v6 = Vec::new();
        let mut skipped_lines = 0usize;
        let mut line_count = 0usize;

        // `str::lines()` 按 `\n`/`\r\n` 切分，且不会为末尾换行额外产生空行，
        // 避免“恰好 max_lines 行且带末尾换行”被误判为超限。
        for raw_line in text.lines() {
            line_count += 1;
            if line_count > max_lines {
                return Err(FilterError::TooManyLines { limit: max_lines });
            }

            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            // 整行注释：`//` 或 `#`。
            if line.starts_with("//") || line.starts_with('#') {
                continue;
            }
            // 行内 `//` 注释（IP 与 level 字段均不含 `/`，可安全截断）。
            let line = match line.find("//") {
                Some(pos) => line[..pos].trim(),
                None => line,
            };
            if line.is_empty() {
                continue;
            }

            match parse_line(line) {
                Some((start, end)) => match (start, end) {
                    (IpAddr::V4(s), IpAddr::V4(e)) => {
                        let (s, e) = (u32::from(s), u32::from(e));
                        if s <= e {
                            ranges_v4.push((s, e));
                        } else {
                            skipped_lines += 1;
                        }
                    }
                    (IpAddr::V6(s), IpAddr::V6(e)) => {
                        let (s, e) = (u128::from(s), u128::from(e));
                        if s <= e {
                            ranges_v6.push((s, e));
                        } else {
                            skipped_lines += 1;
                        }
                    }
                    // 起止地址族不一致（v4 与 v6 混用）视为非法行。
                    _ => skipped_lines += 1,
                },
                None => skipped_lines += 1,
            }
        }

        merge_ranges(&mut ranges_v4);
        merge_ranges(&mut ranges_v6);

        Ok(Self {
            ranges_v4,
            ranges_v6,
            skipped_lines,
        })
    }
}

impl std::str::FromStr for IpFilter {
    type Err = FilterError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text, MAX_FILTER_LINES)
    }
}

/// 解析单行：`start - end` 或 `start - end , level , name`。
///
/// 返回 `(start, end)`；任何语法/地址非法都返回 `None`（调用方计入 skipped）。
fn parse_line(line: &str) -> Option<(IpAddr, IpAddr)> {
    let mut fields = line.split(',');
    let range_part = fields.next()?.trim();

    // 若存在 level 字段，校验其为 0..=255 的整数（eMule 访问级别范围）。
    if let Some(level_field) = fields.next() {
        let level = level_field.trim();
        if !level.is_empty() {
            let level: u32 = level.parse().ok()?;
            if level > 255 {
                return None;
            }
        }
    }
    // name 字段（第二个逗号之后）自由格式，忽略。

    // IPv6 地址不含 '-'，可安全按首个 '-' 切分起止。
    let (start_str, end_str) = range_part.split_once('-')?;
    let start = parse_ip(start_str.trim())?;
    let end = parse_ip(end_str.trim())?;
    Some((start, end))
}

/// 解析单个 IP：IPv4 严格点分四段（允许 eMule 常见的前导零，按十进制），
/// IPv6 交给标准库。
fn parse_ip(s: &str) -> Option<IpAddr> {
    if s.contains(':') {
        let v6: Ipv6Addr = s.parse().ok()?;
        return Some(IpAddr::V6(v6));
    }

    let mut octets = [0u8; 4];
    let mut parts = s.split('.');
    for octet in &mut octets {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        // 前导零（如 064）按十进制解析，与 eMule 列表一致。
        *octet = part.parse::<u8>().ok()?;
    }
    // 必须恰好四段，拒绝多余的点分段。
    if parts.next().is_some() {
        return None;
    }
    Some(IpAddr::V4(Ipv4Addr::from(octets)))
}

/// 按起点排序并合并重叠区间（相邻但不重叠的区间保持独立）。
fn merge_ranges<T: Ord + Copy>(ranges: &mut Vec<(T, T)>) {
    ranges.sort_unstable_by_key(|(start, _)| *start);
    let mut merged: Vec<(T, T)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges.drain(..) {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                if end > last.1 {
                    last.1 = end;
                }
                continue;
            }
        }
        merged.push((start, end));
    }
    *ranges = merged;
}

/// 二分判断 key 是否落在任一区间内：最后一个 `start <= key` 的区间。
fn contains_range<T: Ord>(ranges: &[(T, T)], key: T) -> bool {
    let idx = ranges.partition_point(|(start, _)| *start <= key);
    idx > 0 && ranges[idx - 1].1 >= key
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::path::PathBuf;

    use proptest::prelude::*;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    }

    fn v6(s: &str) -> IpAddr {
        s.parse().expect("valid ipv6 literal")
    }

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "rust_torrent_ipfilter_{}_{}",
            std::process::id(),
            name
        ));
        path
    }

    #[test]
    fn parses_comments_blank_lines_and_shorthand() {
        let text = "\
# hash comment
// slash comment

1.2.3.0 - 1.2.3.255 , 127 , Blocklist
10.0.0.0-10.0.0.255
";
        let filter = IpFilter::from_str(text).expect("parse");
        assert_eq!(filter.stats().ranges, 2);
        assert_eq!(filter.stats().skipped_lines, 0);
        assert!(!filter.allows(v4(1, 2, 3, 5)));
        assert!(!filter.allows(v4(1, 2, 3, 255)));
        assert!(!filter.allows(v4(10, 0, 0, 1)));
        assert!(filter.allows(v4(8, 8, 8, 8)));
        assert!(filter.allows(v4(10, 0, 1, 1)));
    }

    #[test]
    fn crlf_line_endings_are_handled() {
        let text = "1.2.3.0 - 1.2.3.255 , 127 , x\r\n10.0.0.0-10.0.0.255\r\n";
        let filter = IpFilter::from_str(text).expect("crlf parse");
        assert_eq!(filter.stats().ranges, 2);
        assert!(!filter.allows(v4(1, 2, 3, 1)));
    }

    #[test]
    fn inline_slash_comment_is_stripped() {
        let text = "1.2.3.0 - 1.2.3.255 // this is a comment\n";
        let filter = IpFilter::from_str(text).expect("inline comment");
        assert_eq!(filter.stats().ranges, 1);
        assert!(!filter.allows(v4(1, 2, 3, 1)));
    }

    #[test]
    fn invalid_lines_are_skipped_without_aborting() {
        let text = "\
this is garbage
1.2.3.0 - 1.2.3.255 , 127 , ok
not-an-ip - 9.9.9.9
1.2.3.0 - 1.2.3.255 , abc , bad level
1.2.3.0 - 1.2.3.255 , 300 , level too high
";
        let filter = IpFilter::from_str(text).expect("parse continues");
        assert_eq!(filter.stats().skipped_lines, 4);
        assert_eq!(filter.stats().ranges, 1);
        assert!(!filter.allows(v4(1, 2, 3, 100)));
        assert!(filter.allows(v4(9, 9, 9, 9)));
    }

    #[test]
    fn merges_overlapping_and_contained_ranges() {
        let text = "\
1.2.3.0 - 1.2.3.10
1.2.3.5 - 1.2.3.20
1.2.3.15 - 1.2.3.18
";
        let filter = IpFilter::from_str(text).expect("merge parse");
        assert_eq!(filter.stats().ranges, 1);
        let start = u32::from(Ipv4Addr::new(1, 2, 3, 0));
        let end = u32::from(Ipv4Addr::new(1, 2, 3, 20));
        assert_eq!(filter.v4_ranges(), &[(start, end)]);
        assert!(!filter.allows(v4(1, 2, 3, 0)));
        assert!(!filter.allows(v4(1, 2, 3, 20)));
        assert!(filter.allows(v4(1, 2, 3, 21)));
    }

    #[test]
    fn adjacent_ranges_remain_separate_under_overlap_only_merge() {
        // 任务要求“合并重叠”：相邻但不重叠的区间保持两条，二分结果仍正确。
        let text = "1.2.3.0 - 1.2.3.10\n1.2.3.11 - 1.2.3.20\n";
        let filter = IpFilter::from_str(text).expect("adjacent parse");
        assert_eq!(filter.stats().ranges, 2);
        assert!(!filter.allows(v4(1, 2, 3, 10)));
        assert!(!filter.allows(v4(1, 2, 3, 11)));
        assert!(filter.allows(v4(1, 2, 3, 21)));
    }

    #[test]
    fn boundary_endpoints_are_blocked() {
        let filter = IpFilter::from_str("192.168.0.10 - 192.168.0.20").expect("boundary");
        assert!(!filter.allows(v4(192, 168, 0, 10)));
        assert!(!filter.allows(v4(192, 168, 0, 20)));
        assert!(filter.allows(v4(192, 168, 0, 9)));
        assert!(filter.allows(v4(192, 168, 0, 21)));
    }

    #[test]
    fn ipv6_ranges_are_supported() {
        let text = "2001:db8::1 - 2001:db8::ffff\n::1 - ::1\n";
        let filter = IpFilter::from_str(text).expect("ipv6 parse");
        assert_eq!(filter.stats().ranges, 2);
        assert!(!filter.allows(v6("2001:db8::1")));
        assert!(!filter.allows(v6("2001:db8::ffff")));
        assert!(filter.allows(v6("2001:db9::1")));
        assert!(!filter.allows(v6("::1")));
        assert!(filter.allows(v6("::2")));
    }

    #[test]
    fn leading_zero_octets_accepted_like_emule() {
        let filter =
            IpFilter::from_str("064.094.089.000 - 064.094.089.255 , 000 , Gator.com")
                .expect("leading zeros");
        assert!(!filter.allows(v4(64, 94, 89, 1)));
        assert!(!filter.allows(v4(64, 94, 89, 255)));
        assert!(filter.allows(v4(64, 94, 90, 0)));
    }

    #[test]
    fn reversed_range_is_skipped() {
        let filter = IpFilter::from_str("1.2.3.255 - 1.2.3.0").expect("reversed parse");
        assert_eq!(filter.stats().skipped_lines, 1);
        assert_eq!(filter.stats().ranges, 0);
        assert!(filter.allows(v4(1, 2, 3, 1)));
    }

    #[test]
    fn mixed_family_range_is_skipped() {
        let filter = IpFilter::from_str("1.2.3.0 - 2001:db8::1").expect("mixed family");
        assert_eq!(filter.stats().skipped_lines, 1);
        assert_eq!(filter.stats().ranges, 0);
    }

    #[test]
    fn from_file_roundtrip_and_stats() {
        let path = temp_path("ok.dat");
        fs::write(&path, "1.2.3.0 - 1.2.3.255 , 127 , x\n").expect("write temp");
        let filter = IpFilter::from_file(&path).expect("from_file");
        assert_eq!(filter.stats().ranges, 1);
        assert!(!filter.allows(v4(1, 2, 3, 4)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn from_file_rejects_oversized_file() {
        let path = temp_path("oversized.dat");
        let file = fs::File::create(&path).expect("create temp");
        file.set_len(MAX_FILTER_FILE_BYTES + 1).expect("sparse extend");
        drop(file);

        let err = IpFilter::from_file(&path).expect_err("oversized must fail");
        assert!(matches!(err, FilterError::FileTooLarge { .. }));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn from_file_rejects_invalid_utf8() {
        let path = temp_path("bad_utf8.dat");
        fs::write(&path, [0xffu8, 0xfe, 0x00]).expect("write bytes");
        let err = IpFilter::from_file(&path).expect_err("invalid utf8 must fail");
        assert!(matches!(err, FilterError::InvalidUtf8(_)));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn line_limit_is_enforced() {
        let text = "\
1.2.3.0 - 1.2.3.1
1.2.3.2 - 1.2.3.3
1.2.3.4 - 1.2.3.5
1.2.3.6 - 1.2.3.7
";
        let err = IpFilter::parse(text, 3).expect_err("line limit");
        assert!(matches!(err, FilterError::TooManyLines { limit: 3 }));
        // 恰好上限行数且带末尾换行不应被误拒（末尾换行不产生额外空行）。
        assert!(IpFilter::parse(&"garbage\n".repeat(3), 3).is_ok());
        assert_eq!(MAX_FILTER_LINES, 1_000_000);
        assert_eq!(MAX_FILTER_FILE_BYTES, 32 * 1024 * 1024);
    }

    #[test]
    fn from_str_trait_impl_matches_inherent() {
        let filter: IpFilter = "1.2.3.0 - 1.2.3.255".parse().expect("parse trait");
        assert!(!filter.allows(v4(1, 2, 3, 9)));
    }

    proptest! {
        #[test]
        fn random_text_never_panics(
            bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..2000)
        ) {
            let text = String::from_utf8_lossy(&bytes);
            let _ = IpFilter::from_str(&text);
        }

        #[test]
        fn allows_never_panics_for_any_ip(
            bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..500),
            ip_v4 in proptest::arbitrary::any::<u32>(),
            ip_v6 in proptest::arbitrary::any::<u128>(),
            use_v6 in proptest::arbitrary::any::<bool>(),
        ) {
            let text = String::from_utf8_lossy(&bytes);
            if let Ok(filter) = IpFilter::from_str(&text) {
                let ip = if use_v6 {
                    IpAddr::V6(Ipv6Addr::from(ip_v6))
                } else {
                    IpAddr::V4(Ipv4Addr::from(ip_v4))
                };
                let _ = filter.allows(ip);
            }
        }
    }
}
