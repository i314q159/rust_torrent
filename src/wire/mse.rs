//! MSE/PE（Message Stream Encryption / Protocol Encryption）纯逻辑模块。
//!
//! 本模块只包含握手常量、Diffie-Hellman 密钥交换、RC4 流、crypto 能力位、
//! A/B 握手报文的编解码、增量流式解析器与明文前缀检测；**不含任何 I/O**，
//! 也不依赖 session/peer 集成，便于在单元测试中覆盖全部边界。
//!
//! # 规范来源（实现前核对）
//!
//! - MSE/PE 规范 *Message Stream Encryption Protocol*（wiki.theory.org 与
//!   wiki.vuze.com 镜像）：报文布局、VC（Verification Constant）、crypto
//!   provide/select 位定义、RC4 密钥派生与“丢弃前 1024 字节密钥流”规则。
//! - DH 768-bit 素数 `p` 与生成元 `g = 2` 与 **RFC 2409 §6.1
//!   “First Oakley Default Group”（768-bit MODP）** 完全一致，亦为
//!   libtorrent / qBittorrent / Transmission 等主流实现采用；RFC 2409 原文
//!   已在 rfc-editor.org 核对（2026-12）。
//! - 完整 MSE 规范的 RC4 密钥为 `SHA1("keyA" || S || SKey)`（`SKey` 为
//!   InfoHash），并在握手前交换 `req1/req2/req3` 认证哈希。按 M5 Task 4
//!   计划，本纯逻辑模块仅实现 `SHA1("keyA" || S)` / `SHA1("keyB" || S)`；
//!   `SKey` 认证哈希与初始 payload（IA）由后续 peer 集成（Step 3）处理。
//!
//! # 安全说明
//!
//! 所有加密随机数（DH 私钥、随机填充）均使用 CSPRNG [`rand::rngs::OsRng`]，
//! 不复用项目内“时间 + pid + 计数器”派生的随机源。解析不可信输入时所有长度
//! 字段先校验再读取，任何越界/超长都返回 [`MseError`] 而不 panic。

use num_bigint::BigUint;
use rand::rngs::OsRng;
use rand::TryRngCore;
use sha1::{Digest, Sha1};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

/// DH 公钥 / 共享密钥的固定长度：96 字节 = 768 bit 大端整数。
pub const DH_KEY_LEN: usize = 96;

/// 单个填充字段（PadA / PadB / PadC / PadD）的最大长度（字节）。
pub const MAX_PAD: usize = 512;

/// VC（Verification Constant）字段长度。
pub const VC_LEN: usize = 8;
/// crypto provide/select 字段长度（4 字节大端位掩码）。
pub const CRYPTO_LEN: usize = 4;
/// 填充长度字段长度（2 字节大端 u16）。
pub const LEN_FIELD_LEN: usize = 2;

/// VC 明文形态：8 个 `0x00`（A 消息固定使用；B 在选择明文时使用）。
pub const VC_PLAINTEXT: [u8; VC_LEN] = [0u8; VC_LEN];
/// VC 的 RC4 形态：首字节 `0x01`、其余为 0（B 在选择 RC4 时使用）。
pub const VC_RC4: [u8; VC_LEN] = [1, 0, 0, 0, 0, 0, 0, 0];

/// RC4 建流后必须丢弃的前导密钥流字节数（MSE 规范，防 FMS 攻击）。
pub const RC4_DISCARD_BYTES: usize = 1024;

/// MSE/PE Diffie-Hellman 生成元 `g = 2`（MSE 规范 / RFC 2409 §6.1）。
pub const DH_GENERATOR: u32 = 2;

/// MSE/PE Diffie-Hellman 768-bit 素数 `p` 的大端十六进制表示（192 个 hex 字符）。
///
/// 与 RFC 2409 §6.1 First Oakley Default Group 完全相同，是 MSE 规范采用的
/// 768-bit 安全素数（`p = 2q + 1`）。
pub const DH_PRIME_HEX: &str = concat!(
    "FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD1",
    "29024E088A67CC74020BBEA63B139B22514A08798E3404DD",
    "EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245",
    "E485B576625E7EC6F44C42E9A63A3620FFFFFFFFFFFFFFFF"
);

/// 编译期把 [`DH_PRIME_HEX`] 解码为 96 字节大端素数。
pub const DH_PRIME: [u8; DH_KEY_LEN] = decode_hex_96(DH_PRIME_HEX);

/// 握手消息逐段上界（字节）。
///
/// 规范布局：`96 公钥 + ≤512 填充 + 8 VC + 4 crypto + 2 len + ≤512 填充`，
/// 故严格上界为 `96 + 512 + 8 + 4 + 2 + 512 = 1134`。
///
/// 计划草稿将其简写为 “96+512+8+512+2+512”，其中第 4 项应为 4 字节 crypto
/// 字段（草稿误写为 512）；这里按 MSE 规范逐段字段取严格上界 1134。
pub const MAX_HANDSHAKE_LEN: usize =
    DH_KEY_LEN + MAX_PAD + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN + MAX_PAD;

/// 最小合法握手长度（公钥 + VC + crypto + len，填充均为 0）：110 字节。
const MIN_HANDSHAKE_LEN: usize = DH_KEY_LEN + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN;

/// crypto 位掩码中已知的位（`0x01` 明文、`0x02` RC4）。
const CRYPTO_KNOWN_MASK: u32 = 0x03;

const _: () = assert!(DH_PRIME_HEX.len() == DH_KEY_LEN * 2);
const _: () = assert!(DH_PRIME.len() == DH_KEY_LEN);
const _: () = assert!(MAX_HANDSHAKE_LEN == 1134);
const _: () = assert!(MIN_HANDSHAKE_LEN == 110);

/// 编译期十六进制字符转半字节。
const fn hex_nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => 0,
    }
}

/// 编译期把长度恰为 `DH_KEY_LEN * 2` 的 hex 字符串解码为定长字节数组。
const fn decode_hex_96(hex: &str) -> [u8; DH_KEY_LEN] {
    let bytes = hex.as_bytes();
    let mut out = [0u8; DH_KEY_LEN];
    let mut i = 0;
    while i < DH_KEY_LEN {
        let hi = hex_nibble(bytes[i * 2]);
        let lo = hex_nibble(bytes[i * 2 + 1]);
        out[i] = (hi << 4) | lo;
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// 错误类型
// ---------------------------------------------------------------------------

/// MSE 纯逻辑模块的错误类型。所有解析失败均以错误返回，不 panic。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MseError {
    /// 公钥非法：长度不符、全 0、退化为 1 或超出 DH 素数范围。
    #[error("invalid MSE public key: {0}")]
    InvalidPublicKey(&'static str),
    /// 握手结构非法：找不到 VC、crypto 掩码非法、填充长度越界等。
    #[error("invalid MSE handshake: {0}")]
    InvalidHandshake(&'static str),
    /// 握手声明/缓冲长度超过 [`MAX_HANDSHAKE_LEN`]。
    #[error("MSE handshake length {0} exceeds limit {1}")]
    HandshakeTooLarge(usize, usize),
    /// 握手字节不足，尚不能解析出完整结构。
    #[error("MSE handshake truncated: {0}")]
    Truncated(&'static str),
    /// 操作系统 CSPRNG（OsRng）填充失败（极罕见，如系统熵源不可用）。
    #[error("CSPRNG (OsRng) fill failed: {0}")]
    RandomUnavailable(&'static str),
}

// ---------------------------------------------------------------------------
// Diffie-Hellman
// ---------------------------------------------------------------------------

/// 768-bit Diffie-Hellman 私钥（指数 `x`）及其公钥 `g^x mod p`。
///
/// 私钥由 CSPRNG（[`OsRng`]）生成，仅保存在内存中，不参与任何持久化。
#[derive(Debug, Clone)]
pub struct PrivateKey {
    exponent: BigUint,
    public: [u8; DH_KEY_LEN],
}

impl PrivateKey {
    /// 用 CSPRNG（[`OsRng`]）生成一个新的 DH 私钥并计算 96 字节公钥。
    ///
    /// 仅当操作系统随机源不可用时返回 [`MseError::RandomUnavailable`]。
    pub fn generate() -> Result<Self, MseError> {
        let exponent = random_exponent()?;
        let p = dh_prime_big();
        let public_big = BigUint::from(DH_GENERATOR).modpow(&exponent, &p);
        let public = encode_fixed_96(&public_big);
        Ok(Self { exponent, public })
    }

    /// 返回 96 字节大端公钥 `g^x mod p`。
    pub fn public_key(&self) -> [u8; DH_KEY_LEN] {
        self.public
    }

    /// 用对端 96 字节公钥计算共享密钥 `remote^x mod p`，编码为 96 字节大端。
    ///
    /// 对端公钥非法（全 0、退化为 1、`>= p`）时返回 [`MseError`]。
    pub fn shared_secret(
        &self,
        remote: &[u8; DH_KEY_LEN],
    ) -> Result<[u8; DH_KEY_LEN], MseError> {
        let remote_big = validate_public_key(remote)?;
        let p = dh_prime_big();
        let secret = remote_big.modpow(&self.exponent, &p);
        Ok(encode_fixed_96(&secret))
    }

    /// 与 [`PrivateKey::shared_secret`] 相同，但接受任意长度切片，便于在
    /// 流式解析中先做长度校验（长度不符返回 [`MseError::InvalidPublicKey`]）。
    pub fn shared_secret_from_slice(
        &self,
        remote: &[u8],
    ) -> Result<[u8; DH_KEY_LEN], MseError> {
        let remote = parse_public_key(remote)?;
        self.shared_secret(&remote)
    }
}

/// 校验并解析任意长度的公钥切片：长度必须恰为 96，且取值合法。
pub fn parse_public_key(bytes: &[u8]) -> Result<[u8; DH_KEY_LEN], MseError> {
    if bytes.len() != DH_KEY_LEN {
        return Err(MseError::InvalidPublicKey(
            "public key must be exactly 96 bytes",
        ));
    }
    let mut key = [0u8; DH_KEY_LEN];
    key.copy_from_slice(bytes);
    validate_public_key(&key)?;
    Ok(key)
}

/// 校验定长公钥的取值范围，返回其 [`BigUint`] 表示。
fn validate_public_key(remote: &[u8; DH_KEY_LEN]) -> Result<BigUint, MseError> {
    let y = BigUint::from_bytes_be(remote);
    if y == BigUint::from(0u8) {
        return Err(MseError::InvalidPublicKey("public key is all zero"));
    }
    // 拒绝退化值 1：否则共享密钥恒为 1，存在平凡子群攻击（见 MSE 安全分析）。
    if y == BigUint::from(1u8) {
        return Err(MseError::InvalidPublicKey("public key is the degenerate value 1"));
    }
    let p = dh_prime_big();
    if y >= p {
        return Err(MseError::InvalidPublicKey(
            "public key is not in the valid range [1, p)",
        ));
    }
    Ok(y)
}

/// 生成 `[2, p-2]` 范围内的随机 DH 指数（CSPRNG）。
///
/// MSE 规范建议指数至少 160 bit；这里按 Task 4 的“768-bit”要求生成完整
/// 96 字节随机数并对 `p-1` 取模，再把退化的 0/1 映射为 2。
fn random_exponent() -> Result<BigUint, MseError> {
    let mut buf = [0u8; DH_KEY_LEN];
    OsRng
        .try_fill_bytes(&mut buf)
        .map_err(|_| MseError::RandomUnavailable("OsRng fill_bytes failed"))?;

    let p = dh_prime_big();
    let order = p - BigUint::from(1u8);
    let mut x = BigUint::from_bytes_be(&buf) % order;
    if x < BigUint::from(2u8) {
        x = BigUint::from(2u8);
    }
    Ok(x)
}

/// 取 DH 素数的 [`BigUint`] 表示。
fn dh_prime_big() -> BigUint {
    BigUint::from_bytes_be(&DH_PRIME)
}

/// 把小于 `2^768` 的整数编码为 96 字节大端（左侧补 0）。
fn encode_fixed_96(value: &BigUint) -> [u8; DH_KEY_LEN] {
    let bytes = value.to_bytes_be();
    let mut out = [0u8; DH_KEY_LEN];
    let start = DH_KEY_LEN.saturating_sub(bytes.len());
    let copy_len = bytes.len().min(DH_KEY_LEN);
    out[start..start + copy_len].copy_from_slice(&bytes[..copy_len]);
    out
}

/// 生成 `0..=MAX_PAD` 长度的随机填充（CSPRNG），供 `encode_a`/`encode_b` 使用。
pub fn random_pad() -> Result<Vec<u8>, MseError> {
    let mut len_bytes = [0u8; 2];
    OsRng
        .try_fill_bytes(&mut len_bytes)
        .map_err(|_| MseError::RandomUnavailable("OsRng fill_bytes failed"))?;
    let len = u16::from_be_bytes(len_bytes) as usize % (MAX_PAD + 1);
    let mut pad = vec![0u8; len];
    OsRng
        .try_fill_bytes(&mut pad)
        .map_err(|_| MseError::RandomUnavailable("OsRng fill_bytes failed"))?;
    Ok(pad)
}

// ---------------------------------------------------------------------------
// RC4 流与密钥派生
// ---------------------------------------------------------------------------

/// MSE 方向密钥派生：`keyA = SHA1("keyA" || S)`（发起方发送 / 响应方接收）。
pub fn derive_key_a(secret: &[u8; DH_KEY_LEN]) -> [u8; 20] {
    derive_rc4_key(b"keyA", secret)
}

/// MSE 方向密钥派生：`keyB = SHA1("keyB" || S)`（响应方发送 / 发起方接收）。
pub fn derive_key_b(secret: &[u8; DH_KEY_LEN]) -> [u8; 20] {
    derive_rc4_key(b"keyB", secret)
}

fn derive_rc4_key(label: &[u8], secret: &[u8; DH_KEY_LEN]) -> [u8; 20] {
    let mut hasher = Sha1::new();
    hasher.update(label);
    hasher.update(secret);
    let digest = hasher.finalize();
    let mut key = [0u8; 20];
    key.copy_from_slice(digest.as_ref());
    key
}

/// 单方向 RC4 流（KSA + PRGA）。
///
/// 构造时按 MSE 规范自动丢弃前 [`RC4_DISCARD_BYTES`] 字节密钥流；加解密为同一
/// 操作（XOR 密钥流）。每个方向（keyA / keyB）应各自持有一个独立实例。
#[derive(Debug)]
pub struct Rc4Stream {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4Stream {
    /// 用密钥初始化 RC4（KSA），并丢弃前 1024 字节密钥流。
    ///
    /// 密钥长度任意（MSE 派生密钥固定为 20 字节）；空密钥也可安全初始化。
    pub fn new(key: &[u8]) -> Self {
        let mut state = [0u8; 256];
        for (i, slot) in state.iter_mut().enumerate() {
            *slot = i as u8;
        }

        let mut j: u8 = 0;
        for i in 0..256usize {
            let key_byte = if key.is_empty() {
                0
            } else {
                key[i % key.len()]
            };
            j = j.wrapping_add(state[i]).wrapping_add(key_byte);
            state.swap(i, j as usize);
        }

        let mut stream = Self {
            state,
            i: 0,
            j: 0,
        };

        // MSE 规范：握手完成、正式加解密前丢弃前 1024 字节 RC4 输出。
        let mut discard = [0u8; RC4_DISCARD_BYTES];
        stream.apply(&mut discard);
        stream
    }

    /// 用密钥流原地异或 `data`（加密与解密共用）。
    pub fn apply(&mut self, data: &mut [u8]) {
        for byte in data.iter_mut() {
            self.i = self.i.wrapping_add(1);
            let si = self.state[self.i as usize];
            self.j = self.j.wrapping_add(si);
            let sj = self.state[self.j as usize];
            self.state[self.i as usize] = sj;
            self.state[self.j as usize] = si;
            let keystream = self.state[(si.wrapping_add(sj)) as usize];
            *byte ^= keystream;
        }
    }
}

// ---------------------------------------------------------------------------
// crypto 能力位
// ---------------------------------------------------------------------------

/// MSE 协商的负载加密方法（crypto provide/select 字段的位值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum CryptoMethod {
    /// 明文（位 `0x01`）。
    Plaintext = 0x01,
    /// RC4 加密（位 `0x02`）。
    Rc4 = 0x02,
}

impl CryptoMethod {
    /// 从原始位值解析方法；未知位返回 `None`。
    pub const fn from_bits(bits: u32) -> Option<Self> {
        match bits {
            0x01 => Some(Self::Plaintext),
            0x02 => Some(Self::Rc4),
            _ => None,
        }
    }
}

/// crypto provide/select 的 4 字节位掩码（线上为大端 u32）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CryptoProvide(pub u32);

impl CryptoProvide {
    /// 空掩码（不提供任何方法）。
    pub const NONE: Self = Self(0);
    /// 仅明文。
    pub const PLAINTEXT: Self = Self(CryptoMethod::Plaintext as u32);
    /// 仅 RC4。
    pub const RC4: Self = Self(CryptoMethod::Rc4 as u32);
    /// 明文 + RC4（`0x03`）。
    pub const ALL: Self = Self(0x03);

    /// 以原始位值构造掩码。
    pub const fn new(bits: u32) -> Self {
        Self(bits)
    }

    /// 原始位值。
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// 是否包含指定加密方法。
    pub const fn contains(self, method: CryptoMethod) -> bool {
        self.0 & (method as u32) != 0
    }

    /// 掩码是否为空。
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// 掩码是否只含已知位（`0x01`/`0x02`）且至少一位。
    pub const fn is_valid_mask(self) -> bool {
        self.0 != 0 && (self.0 & !CRYPTO_KNOWN_MASK) == 0
    }

    /// 追加一个方法位。
    pub fn insert(&mut self, method: CryptoMethod) {
        self.0 |= method as u32;
    }
}

// ---------------------------------------------------------------------------
// 握手报文编解码
// ---------------------------------------------------------------------------

/// 解析出的完整握手（A/B 通用），包含公钥、填充、VC、crypto 字段与尾部填充。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHandshake {
    /// 96 字节对端公钥。
    pub public_key: [u8; DH_KEY_LEN],
    /// 定位到 VC 之前的随机填充（PadA / PadB）。
    pub pad: Vec<u8>,
    /// 8 字节验证常量。
    pub vc: [u8; VC_LEN],
    /// 4 字节 crypto provide/select 原始位掩码。
    pub crypto: u32,
    /// VC 之后的填充负载（PadC / PadD）。
    pub payload: Vec<u8>,
    /// 该握手在输入缓冲中占用的总字节数（其后可能紧跟加密 payload）。
    pub consumed: usize,
}

/// B 消息解析结果（计划接口）。
///
/// 注意：线上 B 消息的尾部填充在规范中称 PadD，这里按计划命名为 `pad_c`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedB {
    /// B 消息中 VC 之前的随机填充 PadB。
    pub pad_b: Vec<u8>,
    /// 8 字节验证常量（明文为全 0，选择 RC4 时为 [`VC_RC4`]）。
    pub vc: [u8; VC_LEN],
    /// 4 字节 crypto select 原始位值（`0x01` 明文 / `0x02` RC4）。
    pub crypto_select: u32,
    /// VC 之后的填充 PadD（计划字段名 `pad_c`）。
    pub pad_c: Vec<u8>,
}

/// 编码 A 消息（发起方 → 响应方）的明文结构：
/// `公钥(96) + PadA + VC(8) + crypto_provide(4) + len_C(2) + PadC`。
///
/// 调用方需保证 `pad_a`、`pad_c_payload` 长度均不超过 [`MAX_PAD`]
/// （可用 [`random_pad`] 生成）。
pub fn encode_a(
    public_key: &[u8; DH_KEY_LEN],
    pad_a: &[u8],
    vc: &[u8; VC_LEN],
    crypto_provide: CryptoProvide,
    pad_c_payload: &[u8],
) -> Vec<u8> {
    encode_handshake(public_key, pad_a, vc, crypto_provide, pad_c_payload)
}

/// 编码 B 消息（响应方 → 发起方）的明文结构：
/// `公钥(96) + PadB + VC(8) + crypto_select(4) + len_D(2) + PadD`。
///
/// 供后续 peer 集成的响应方使用；`pad_b`、`pad_d` 长度均不得超过 [`MAX_PAD`]。
pub fn encode_b(
    public_key: &[u8; DH_KEY_LEN],
    pad_b: &[u8],
    vc: &[u8; VC_LEN],
    crypto_select: CryptoProvide,
    pad_d: &[u8],
) -> Vec<u8> {
    encode_handshake(public_key, pad_b, vc, crypto_select, pad_d)
}

fn encode_handshake(
    public_key: &[u8; DH_KEY_LEN],
    pad: &[u8],
    vc: &[u8; VC_LEN],
    crypto: CryptoProvide,
    payload: &[u8],
) -> Vec<u8> {
    debug_assert!(pad.len() <= MAX_PAD, "pad exceeds MAX_PAD");
    debug_assert!(payload.len() <= MAX_PAD, "payload pad exceeds MAX_PAD");

    let total = DH_KEY_LEN + pad.len() + VC_LEN + CRYPTO_LEN + LEN_FIELD_LEN + payload.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(public_key);
    out.extend_from_slice(pad);
    out.extend_from_slice(vc);
    out.extend_from_slice(&crypto.bits().to_be_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// 解析完整的 B 消息字节（结构上与 A 同构，VC 可为两种已知形态）。
///
/// 要求输入恰好包含一个完整握手（长度不超过 [`MAX_HANDSHAKE_LEN`]）；若 B
/// 消息后还紧跟加密 payload，请改用 [`HandshakeReader`] 增量解析并通过
/// [`HandshakeReader::leftover`] 取回剩余字节。
pub fn decode_b(bytes: &[u8]) -> Result<ParsedB, MseError> {
    if bytes.len() < MIN_HANDSHAKE_LEN {
        return Err(MseError::Truncated(
            "handshake shorter than 96+8+4+2 bytes",
        ));
    }
    if bytes.len() > MAX_HANDSHAKE_LEN {
        return Err(MseError::HandshakeTooLarge(
            bytes.len(),
            MAX_HANDSHAKE_LEN,
        ));
    }

    match scan_handshake(bytes) {
        Scan::Complete(parsed) => Ok(ParsedB {
            pad_b: parsed.pad,
            vc: parsed.vc,
            crypto_select: parsed.crypto,
            pad_c: parsed.payload,
        }),
        Scan::NeedMore => Err(MseError::Truncated(
            "handshake incomplete or VC not located within the pad window",
        )),
        Scan::Error(err) => Err(err),
    }
}

/// 增量流式握手解析器。
///
/// 每次调用 [`HandshakeReader::feed`] 喂入任意长度字节：先累积满 96 字节公钥，
/// 再在 `0..=512` 字节填充窗口内定位 VC，随后读取 crypto/len/填充。缓冲超过
/// [`MAX_HANDSHAKE_LEN`] 仍无法完成时返回 [`MseError`]，避免一次性缓冲超限。
#[derive(Debug, Default)]
pub struct HandshakeReader {
    buf: Vec<u8>,
    consumed: usize,
    done: bool,
}

impl HandshakeReader {
    /// 创建空解析器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂入一段字节。
    ///
    /// - `Ok(Some(parsed))`：握手完整解析完成；
    /// - `Ok(None)`：尚未收齐，需要继续 `feed`；
    /// - `Err(_)`：长度/结构违规（含缓冲超限），不可恢复。
    pub fn feed(&mut self, chunk: &[u8]) -> Result<Option<ParsedHandshake>, MseError> {
        if self.done {
            // 握手已完成：后续字节作为 leftover 保留，不再重复解析。
            self.buf.extend_from_slice(chunk);
            return Ok(None);
        }

        self.buf.extend_from_slice(chunk);

        match scan_handshake(&self.buf) {
            Scan::Complete(parsed) => {
                self.consumed = parsed.consumed;
                self.done = true;
                Ok(Some(parsed))
            }
            Scan::NeedMore => {
                if self.buf.len() > MAX_HANDSHAKE_LEN {
                    return Err(MseError::HandshakeTooLarge(
                        self.buf.len(),
                        MAX_HANDSHAKE_LEN,
                    ));
                }
                Ok(None)
            }
            Scan::Error(err) => Err(err),
        }
    }

    /// 当前已缓冲但尚未消费的字节数。
    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    /// 握手完成后，返回未被握手消费的剩余字节（如紧随其后的加密 payload）。
    pub fn leftover(&self) -> &[u8] {
        if self.done {
            &self.buf[self.consumed..]
        } else {
            &[]
        }
    }

    /// 重置解析器以复用。
    pub fn reset(&mut self) {
        self.buf.clear();
        self.consumed = 0;
        self.done = false;
    }
}

/// 扫描结果三态：完整 / 需更多字节 / 硬错误。
enum Scan {
    Complete(ParsedHandshake),
    NeedMore,
    Error(MseError),
}

/// 在已缓冲字节中定位并校验一个完整握手。
///
/// 扫描 `pad_len ∈ 0..=MAX_PAD`，VC 起始位置为 `96 + pad_len`；对每个命中的
/// VC 候选，先校验 crypto 与 len 字段再读取后续字节。
fn scan_handshake(buf: &[u8]) -> Scan {
    if buf.len() < DH_KEY_LEN {
        return Scan::NeedMore;
    }

    let mut public_key = [0u8; DH_KEY_LEN];
    public_key.copy_from_slice(&buf[..DH_KEY_LEN]);

    let mut incomplete = false;
    let mut violation: Option<MseError> = None;

    for pad_len in 0..=MAX_PAD {
        let vc_start = DH_KEY_LEN + pad_len;
        let vc_end = vc_start + VC_LEN;
        if vc_end > buf.len() {
            // 更大的 pad_len 对应更靠后的 VC，必然也不完整。
            break;
        }

        let vc = &buf[vc_start..vc_end];
        if vc != VC_PLAINTEXT && vc != VC_RC4 {
            continue;
        }

        let crypto_start = vc_end;
        let len_start = crypto_start + CRYPTO_LEN;
        let pad_start = len_start + LEN_FIELD_LEN;

        // crypto(4) + len(2) 尚未收齐：等待更多字节。
        if pad_start > buf.len() {
            incomplete = true;
            break;
        }

        let crypto = read_u32(buf, crypto_start);
        let declared_len = read_u16(buf, len_start) as usize;

        // 长度字段先校验再读取：声明填充不得超过 MAX_PAD。
        if declared_len > MAX_PAD {
            violation = Some(MseError::InvalidHandshake(
                "declared pad length exceeds 512 bytes",
            ));
            continue;
        }

        // 声明长度必须 <= 剩余可读上限（Global Constraints）。
        let remaining = buf.len() - pad_start;
        if declared_len > remaining {
            incomplete = true;
            continue;
        }

        // crypto 位掩码必须非空且只含已知位。
        if crypto == 0 || (crypto & !CRYPTO_KNOWN_MASK) != 0 {
            violation = Some(MseError::InvalidHandshake(
                "invalid crypto provide/select mask",
            ));
            continue;
        }

        let total = pad_start + declared_len;
        if total > MAX_HANDSHAKE_LEN {
            return Scan::Error(MseError::HandshakeTooLarge(total, MAX_HANDSHAKE_LEN));
        }

        let mut pad = vec![0u8; pad_len];
        pad.copy_from_slice(&buf[DH_KEY_LEN..vc_start]);

        let mut payload = vec![0u8; declared_len];
        payload.copy_from_slice(&buf[pad_start..total]);

        let mut vc_arr = [0u8; VC_LEN];
        vc_arr.copy_from_slice(vc);

        return Scan::Complete(ParsedHandshake {
            public_key,
            pad,
            vc: vc_arr,
            crypto,
            payload,
            consumed: total,
        });
    }

    if let Some(err) = violation {
        // 若同时表现为半包，流式场景继续等待；完整切片由 decode_b 转为 Truncated。
        if incomplete {
            return Scan::NeedMore;
        }
        return Scan::Error(err);
    }

    if incomplete {
        return Scan::NeedMore;
    }

    // 尚未收齐整个 VC 搜索窗口（96 + 512 + 8）时，继续等待。
    if buf.len() < DH_KEY_LEN + MAX_PAD + VC_LEN {
        Scan::NeedMore
    } else {
        Scan::Error(MseError::InvalidHandshake(
            "verification constant not found within the 512-byte pad window",
        ))
    }
}

fn read_u16(buf: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32(buf: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

// ---------------------------------------------------------------------------
// 前缀检测
// ---------------------------------------------------------------------------

/// 连接首 20 字节的分类结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandshakeKind {
    /// 明文 BitTorrent 握手（`0x13` + `"BitTorrent protocol"`）。
    BitTorrent,
    /// 判定为 MSE/PE 加密握手（首字节不是明文协议长度字节 19）。
    Encrypted,
    /// 信息不足/歧义：首字节像 19 但协议名不匹配（可能是恰好以 0x13 开头的
    /// MSE 公钥，也可能是其它协议），交由上层继续读取后再判定。
    Unknown,
}

/// 依据连接前 20 字节判定握手类型。
///
/// 明文 BitTorrent 握手的前 20 字节固定为 `0x13` + 19 字节协议名；MSE 的首字段
/// 是 96 字节随机公钥、无固定魔数。因此：
/// - 完全匹配明文协议头 → [`HandshakeKind::BitTorrent`]；
/// - 首字节不是 `19` → [`HandshakeKind::Encrypted`]（明文握手首字节恒为 19）；
/// - 首字节为 `19` 但协议名不匹配 → [`HandshakeKind::Unknown`]（歧义，保守处理）。
pub fn detect_prefix(prefix: &[u8; 20]) -> HandshakeKind {
    let mut expected = [0u8; 20];
    expected[0] = 19;
    expected[1..20].copy_from_slice(super::PROTOCOL_NAME);

    if prefix == &expected {
        return HandshakeKind::BitTorrent;
    }

    if prefix[0] != 19 {
        HandshakeKind::Encrypted
    } else {
        HandshakeKind::Unknown
    }
}

#[cfg(test)]
#[path = "mse_tests.rs"]
mod mse_tests;
