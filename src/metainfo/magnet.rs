use std::collections::BTreeSet;

use percent_encoding::percent_decode_str;

use super::{InfoHash, MetainfoError};

/// 解析后的 magnet URI。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MagnetLink {
    pub info_hash: InfoHash,
    pub display_name: Option<String>,
    pub trackers: Vec<String>,
    pub web_seeds: Vec<String>,
}

impl MagnetLink {
    /// 解析 `magnet:?` URI；识别 `xt=urn:btih:`（40 位十六进制或 32 位 base32）。
    pub fn parse(uri: &str) -> Result<MagnetLink, MetainfoError> {
        let uri = uri.trim();
        let bytes = uri.as_bytes();
        if bytes.len() < 8 || !bytes[..7].eq_ignore_ascii_case(b"magnet:") || bytes[7] != b'?' {
            return Err(invalid("not a magnet URI"));
        }
        let query = &uri[8..];

        let mut info_hash: Option<InfoHash> = None;
        let mut display_name: Option<String> = None;
        let mut trackers: Vec<String> = Vec::new();
        let mut web_seeds: Vec<String> = Vec::new();
        let mut seen_trackers: BTreeSet<String> = BTreeSet::new();
        let mut seen_web_seeds: BTreeSet<String> = BTreeSet::new();
        // 单值参数的重复策略（BF-BMW-05，固化如下）：
        // - `tr`/`ws` 是多值参数，重复值去重、首值保留（见 push_unique）；
        // - `xt`（btih 精确主题）与 `dn`（显示名）是单值参数，同一 URI 中出现
        //   两次及以上时无法判定唯一身份/名称，采用 fail-closed：整个 URI 拒绝
        //   并返回 InvalidField，而不是静默 last-wins（与 tr/ws 的去重策略对齐，
        //   避免重复身份被后者覆盖）。
        // - 无法识别的 `xt`（如非 btih 的 `urn:btmh:`、畸形哈希）按既有行为忽略，
        //   不计入重复计数；只有成功解析的 btih `xt` 才参与唯一性判定。
        let mut seen_btih_xt = false;
        let mut seen_display_name = false;

        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
            let key = decode_component(raw_key)?;
            let value = decode_component(raw_value)?;
            match key.as_str() {
                "xt" => {
                    if let Some(hash) = parse_exact_topic(&value) {
                        if seen_btih_xt {
                            return Err(invalid("duplicate xt=urn:btih parameter"));
                        }
                        seen_btih_xt = true;
                        info_hash = Some(hash);
                    }
                }
                "dn" => {
                    if !value.is_empty() {
                        if seen_display_name {
                            return Err(invalid("duplicate dn parameter"));
                        }
                        seen_display_name = true;
                        display_name = Some(value);
                    }
                }
                "tr" => push_unique(&mut trackers, &mut seen_trackers, value),
                "ws" => push_unique(&mut web_seeds, &mut seen_web_seeds, value),
                _ => {}
            }
        }

        let info_hash = info_hash.ok_or(MetainfoError::MissingField("xt=urn:btih:<hash>"))?;
        Ok(MagnetLink {
            info_hash,
            display_name,
            trackers,
            web_seeds,
        })
    }
}

fn parse_exact_topic(value: &str) -> Option<InfoHash> {
    let lower = value.to_ascii_lowercase();
    let hash_part = lower.strip_prefix("urn:btih:")?;
    match hash_part.len() {
        40 => InfoHash::from_hex(hash_part),
        32 => decode_base32_sha1(hash_part).map(InfoHash),
        _ => None,
    }
}

fn decode_base32_sha1(input: &str) -> Option<[u8; 20]> {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = [0u8; 20];
    let mut buffer: u64 = 0;
    let mut bits: u32 = 0;
    let mut index = 0usize;
    for byte in input.bytes() {
        let byte = byte.to_ascii_lowercase();
        let value = ALPHABET.iter().position(|&c| c == byte)? as u64;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            if index >= out.len() {
                return None;
            }
            out[index] = ((buffer >> bits) & 0xff) as u8;
            index += 1;
        }
    }
    if bits != 0 || index != out.len() {
        return None;
    }
    Some(out)
}

fn decode_component(raw: &str) -> Result<String, MetainfoError> {
    percent_decode_str(raw)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .map_err(|_| invalid("parameter is not valid UTF-8 after percent-decoding"))
}

fn push_unique(list: &mut Vec<String>, seen: &mut BTreeSet<String>, value: String) {
    if value.is_empty() {
        return;
    }
    if seen.insert(value.clone()) {
        list.push(value);
    }
}

fn invalid(reason: &'static str) -> MetainfoError {
    MetainfoError::InvalidField {
        field: "magnet",
        reason: reason.to_owned(),
    }
}
