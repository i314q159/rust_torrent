# M0 基础骨架 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成设计 spec 中 M0 里程碑：在单 package 内搭好 `src/` 模块骨架，从零实现 bencode 编解码与 `.torrent` / magnet 解析，并补齐 MIT LICENSE 与测试。

**Architecture:** 保持单个 Cargo package（根 `Cargo.toml`），`src/` 下按设计 spec 的模块边界组织代码。本计划只实现 `bencode` 与 `metainfo` 两个纯逻辑模块，其余模块仅创建空骨架，不引入 tokio / eframe。M1–M7 各自另出实施计划。

**Tech Stack:** Rust edition 2024（本机 rustc 1.99.1）、thiserror 2.0.21、sha1 0.10、hex 0.4.3、percent-encoding 2.3.2、proptest 1.12.0（dev）。

## Global Constraints

- 单 git 仓库、单 Cargo package：不得创建 Cargo workspace 或第二份 `Cargo.toml`。
- 从零实现 BitTorrent 协议逻辑，不引入 librqbit、libtorrent 等 BT 引擎依赖；M0 只新增 Tech Stack 列出的依赖。
- 解析不可信输入不 panic、不使用 `unwrap` / `expect`（测试代码除外）；bencode 嵌套深度上限 `MAX_DEPTH = 64`。
- 分片长度必须为 2 的幂且不超过 32 MiB（`32 * 1024 * 1024`）。
- 许可证为 MIT（2026-12-15 已确认）：`Cargo.toml` 写 `license = "MIT"` 并添加 `LICENSE`。
- 面向 Windows 优先环境，命令按 PowerShell（pwsh）语法执行；每个任务结束都要 git commit。
- `bencode`、`metainfo` 模块不依赖 tokio，保持同步、可单测。

## File Structure

- `Cargo.toml`（修改）：添加 MIT license 与 M0 依赖
- `LICENSE`（新建）：MIT 许可文本
- `src/lib.rs`（新建）：模块声明
- `src/main.rs`（修改）：最小桌面端入口占位
- `src/bencode/mod.rs`（新建/修改）：`Value`、`BencodeError`、`MAX_DEPTH`、导出
- `src/bencode/encode.rs`（新建）：`Value` 编码器
- `src/bencode/decode.rs`（新建）：解码器与 `raw_dict_value`
- `src/bencode/tests.rs`（新建）：单元测试与 proptest
- `src/metainfo/mod.rs`（新建/修改）：`InfoHash`、`MetainfoError`、导出
- `src/metainfo/path.rs`（新建）：路径组件校验
- `src/metainfo/torrent.rs`（新建）：`TorrentMeta` / `FileEntry` 解析
- `src/metainfo/magnet.rs`（新建）：`MagnetLink` 解析
- `src/metainfo/tests.rs`（新建）：单元测试
- `src/tracker/mod.rs`、`src/wire/mod.rs`、`src/dht/mod.rs`、`src/picker/mod.rs`、`src/storage/mod.rs`、`src/session/mod.rs`、`src/ui/mod.rs`（新建）：空骨架（各自所属里程碑实现）
- `tests/m0_acceptance.rs`（新建）：M0 公共 API 验收测试

---

### Task 1: 基线工程（依赖、LICENSE、模块骨架）

**Files:**
- Modify: `Cargo.toml`
- Create: `LICENSE`
- Create: `src/lib.rs`
- Modify: `src/main.rs`
- Create: `src/bencode/mod.rs`（占位，Task 2 替换）
- Create: `src/metainfo/mod.rs`（占位，Task 5 替换）
- Create: `src/tracker/mod.rs`、`src/wire/mod.rs`、`src/dht/mod.rs`、`src/picker/mod.rs`、`src/storage/mod.rs`、`src/session/mod.rs`、`src/ui/mod.rs`

**Interfaces:**
- Consumes: 无
- Produces: 可编译的单 package 骨架；模块声明 `rust_torrent::{bencode, dht, metainfo, picker, session, storage, tracker, ui, wire}`；`Cargo.toml` 依赖与 `license = "MIT"`。

- [ ] **Step 1: 写入基线文件**

`Cargo.toml` 完整内容：

```toml
[package]
name = "rust_torrent"
version = "0.1.0"
edition = "2024"
license = "MIT"

[dependencies]
thiserror = "2.0.21"
sha1 = "0.10"
hex = "0.4.3"
percent-encoding = "2.3.2"

[dev-dependencies]
proptest = "1.12.0"
```

`LICENSE` 完整内容：

```text
MIT License

Copyright (c) 2026 rust_torrent contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`src/lib.rs` 完整内容：

```rust
//! rust_torrent：从零实现的 BitTorrent 客户端内核与桌面界面。
//!
//! 模块依赖方向：`ui → session → {metainfo, tracker, wire, dht, picker, storage} → bencode`。

pub mod bencode;
pub mod dht;
pub mod metainfo;
pub mod picker;
pub mod session;
pub mod storage;
pub mod tracker;
pub mod ui;
pub mod wire;
```

`src/main.rs` 完整内容：

```rust
//! 桌面端入口；M4 起在此接入 eframe。

fn main() {}
```

其余骨架文件（每份只有一行文档注释）：

- `src/bencode/mod.rs`：`//! Bencode 编解码（M0 实现）。`
- `src/metainfo/mod.rs`：`//! .torrent 与 magnet 元信息解析（M0 实现）。`
- `src/tracker/mod.rs`：`//! Tracker 客户端（HTTP(S) / UDP），M1 实现。`
- `src/wire/mod.rs`：`//! Peer 握手、消息编解码与扩展协议，M1/M3 实现。`
- `src/dht/mod.rs`：`//! Mainline DHT（BEP 5），M3 实现。`
- `src/picker/mod.rs`：`//! 分片挑选与文件优先级映射，M1 实现。`
- `src/storage/mod.rs`：`//! 文件布局、分片读写校验与续传数据，M1 实现。`
- `src/session/mod.rs`：`//! Session 与任务调度，M1 实现。`
- `src/ui/mod.rs`：`//! egui 桌面界面，M4 实现。`

- [ ] **Step 2: 构建并确认骨架可编译**

Run: `cargo test`
Expected: 编译成功并输出 `test result: ok. 0 passed; 0 failed`（单元测试与 doc-tests 均为 0）。首次运行会更新 `Cargo.lock` 并下载依赖。

- [ ] **Step 3: 提交**

```powershell
git add Cargo.toml Cargo.lock LICENSE .gitignore src
git commit -m "chore: 初始化 rust_torrent 包、MIT 许可与模块骨架"
```

---

### Task 2: bencode 值类型与编码器

**Files:**
- Create: `src/bencode/encode.rs`
- Modify: `src/bencode/mod.rs`
- Create: `src/bencode/tests.rs`

**Interfaces:**
- Consumes: `thiserror`
- Produces:
  - `bencode::{Value, BencodeError, MAX_DEPTH, encode}`
  - `Value::{Int(i64), Bytes(Vec<u8>), List(Vec<Value>), Dict(BTreeMap<Vec<u8>, Value>)}`
  - `Value::as_int(&self) -> Option<i64>`、`Value::as_bytes(&self) -> Option<&[u8]>`、`Value::as_list(&self) -> Option<&[Value]>`、`Value::as_dict(&self) -> Option<&BTreeMap<Vec<u8>, Value>>`
  - `encode(&Value) -> Vec<u8>`
  - `BencodeError::{UnexpectedEof(usize), Invalid(usize, &'static str), DepthLimit { offset: usize, limit: usize }, DuplicateKey(usize), TrailingData(usize)}`

- [ ] **Step 1: 写失败测试与 API 骨架**

把 `src/bencode/mod.rs` 替换为：

```rust
//! Bencode 编解码。
//!
//! 本模块不依赖 tokio，可直接同步调用。

mod encode;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

pub use encode::encode;

/// bencode 解析的嵌套深度上限。
pub const MAX_DEPTH: usize = 64;

/// 任意 bencode 值。字典使用 `BTreeMap`，编码时键按字节序排序。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i64),
    Bytes(Vec<u8>),
    List(Vec<Value>),
    Dict(BTreeMap<Vec<u8>, Value>),
}

impl Value {
    /// 若为整数则返回值。
    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// 若为字节串则返回切片。
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Value::Bytes(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// 若为列表则返回元素切片。
    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(items) => Some(items),
            _ => None,
        }
    }

    /// 若为字典则返回映射引用。
    pub fn as_dict(&self) -> Option<&BTreeMap<Vec<u8>, Value>> {
        match self {
            Value::Dict(map) => Some(map),
            _ => None,
        }
    }
}

/// bencode 编解码错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BencodeError {
    #[error("unexpected end of input at offset {0}")]
    UnexpectedEof(usize),
    #[error("invalid bencode at offset {0}: {1}")]
    Invalid(usize, &'static str),
    #[error("nesting depth exceeds {limit} at offset {offset}")]
    DepthLimit { offset: usize, limit: usize },
    #[error("duplicate dictionary key at offset {0}")]
    DuplicateKey(usize),
    #[error("trailing data after value at offset {0}")]
    TrailingData(usize),
}
```

创建 `src/bencode/encode.rs` 骨架（本步骤先让测试可编译）：

```rust
use super::Value;

/// 将 `Value` 编码为 bencode 字节。
pub fn encode(_value: &Value) -> Vec<u8> {
    unimplemented!()
}
```

创建 `src/bencode/tests.rs`：

```rust
use std::collections::BTreeMap;

use super::*;

#[test]
fn encodes_ints_and_bytes() {
    assert_eq!(encode(&Value::Int(42)), b"i42e");
    assert_eq!(encode(&Value::Int(-7)), b"i-7e");
    assert_eq!(encode(&Value::Bytes(b"spam".to_vec())), b"4:spam");
    assert_eq!(encode(&Value::Bytes(Vec::new())), b"0:");
}

#[test]
fn encodes_lists() {
    let list = Value::List(vec![
        Value::Int(1),
        Value::Bytes(b"a".to_vec()),
        Value::List(vec![]),
    ]);
    assert_eq!(encode(&list), b"li1e1:alee");
}

#[test]
fn encodes_dict_with_sorted_keys() {
    let mut map = BTreeMap::new();
    map.insert(b"foo".to_vec(), Value::Int(1));
    map.insert(b"bar".to_vec(), Value::Bytes(b"x".to_vec()));
    assert_eq!(encode(&Value::Dict(map)), b"d3:bar1:x3:fooi1ee");
}

#[test]
fn value_accessors_return_expected_types() {
    let mut map = BTreeMap::new();
    map.insert(b"k".to_vec(), Value::Int(5));
    let dict = Value::Dict(map);
    assert_eq!(
        dict.as_dict()
            .and_then(|m| m.get(b"k".as_slice()))
            .and_then(Value::as_int),
        Some(5)
    );
    assert_eq!(Value::Bytes(b"xy".to_vec()).as_bytes(), Some(&b"xy"[..]));
    assert!(Value::List(vec![]).as_list().unwrap().is_empty());
    assert_eq!(Value::Int(1).as_bytes(), None);
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib bencode::tests`
Expected: FAIL，4 个测试 panic，信息包含 `not implemented`。

- [ ] **Step 3: 实现编码器**

把 `src/bencode/encode.rs` 替换为：

```rust
use super::Value;

/// 将 `Value` 编码为 bencode 字节。
pub fn encode(value: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    encode_into(value, &mut out);
    out
}

fn encode_into(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Int(n) => {
            out.push(b'i');
            out.extend_from_slice(n.to_string().as_bytes());
            out.push(b'e');
        }
        Value::Bytes(bytes) => {
            out.extend_from_slice(bytes.len().to_string().as_bytes());
            out.push(b':');
            out.extend_from_slice(bytes);
        }
        Value::List(items) => {
            out.push(b'l');
            for item in items {
                encode_into(item, out);
            }
            out.push(b'e');
        }
        Value::Dict(map) => {
            out.push(b'd');
            for (key, val) in map {
                out.extend_from_slice(key.len().to_string().as_bytes());
                out.push(b':');
                out.extend_from_slice(key);
                encode_into(val, out);
            }
            out.push(b'e');
        }
    }
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib bencode::tests`
Expected: PASS，`test result: ok. 4 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/bencode
git commit -m "feat: 实现 bencode 值类型与编码器"
```

---

### Task 3: bencode 解码器

**Files:**
- Create: `src/bencode/decode.rs`
- Modify: `src/bencode/mod.rs`
- Modify: `src/bencode/tests.rs`

**Interfaces:**
- Consumes: `Value`、`BencodeError`、`MAX_DEPTH`（Task 2）
- Produces: `bencode::decode(&[u8]) -> Result<Value, BencodeError>`

- [ ] **Step 1: 写失败测试与解码器骨架**

在 `src/bencode/mod.rs` 中，把 `mod encode;` 一行替换为两行：

```rust
mod decode;
mod encode;
```

并把 `pub use encode::encode;` 替换为：

```rust
pub use decode::decode;
pub use encode::encode;
```

创建 `src/bencode/decode.rs` 骨架：

```rust
use super::{BencodeError, Value};

/// 解码一个完整的 bencode 值；输入末尾有多余数据时报错。
pub fn decode(_input: &[u8]) -> Result<Value, BencodeError> {
    unimplemented!()
}
```

在 `src/bencode/tests.rs` 末尾追加：

```rust
#[test]
fn decodes_ints() {
    assert_eq!(decode(b"i0e").unwrap(), Value::Int(0));
    assert_eq!(decode(b"i42e").unwrap(), Value::Int(42));
    assert_eq!(decode(b"i-7e").unwrap(), Value::Int(-7));
    assert_eq!(
        decode(b"i-9223372036854775808e").unwrap(),
        Value::Int(i64::MIN)
    );
    assert_eq!(
        decode(b"i9223372036854775807e").unwrap(),
        Value::Int(i64::MAX)
    );
}

#[test]
fn rejects_invalid_ints() {
    for input in [
        &b"ie"[..],
        &b"i03e"[..],
        &b"i-0e"[..],
        &b"i-03e"[..],
        &b"i+1e"[..],
        &b"i 1e"[..],
        &b"i1xe"[..],
        &b"i9223372036854775808e"[..],
        &b"i"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}

#[test]
fn decodes_byte_strings() {
    assert_eq!(decode(b"4:spam").unwrap(), Value::Bytes(b"spam".to_vec()));
    assert_eq!(decode(b"0:").unwrap(), Value::Bytes(Vec::new()));
    assert_eq!(
        decode(b"3:\x00\xff\x01").unwrap(),
        Value::Bytes(vec![0, 0xff, 1])
    );
}

#[test]
fn rejects_bad_byte_strings() {
    for input in [
        &b"4:spa"[..],
        &b"-1:a"[..],
        &b"01:a"[..],
        &b"00:a"[..],
        &b":a"[..],
        &b"3a"[..],
        &b"18446744073709551616:a"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}

#[test]
fn decodes_containers_and_dicts() {
    let input = b"d3:bar4:spam3:foo1:z4:listli1ei-2e1:xee";
    let mut expected = BTreeMap::new();
    expected.insert(b"bar".to_vec(), Value::Bytes(b"spam".to_vec()));
    expected.insert(b"foo".to_vec(), Value::Bytes(b"z".to_vec()));
    expected.insert(
        b"list".to_vec(),
        Value::List(vec![
            Value::Int(1),
            Value::Int(-2),
            Value::Bytes(b"x".to_vec()),
        ]),
    );
    assert_eq!(decode(input).unwrap(), Value::Dict(expected));
}

#[test]
fn decodes_unsorted_dict_keys() {
    assert_eq!(
        decode(b"d1:bi1e1:ai2ee").unwrap(),
        decode(b"d1:ai2e1:bi1ee").unwrap()
    );
}

#[test]
fn rejects_duplicate_dict_key() {
    assert_eq!(
        decode(b"d1:ai1e1:ai2ee"),
        Err(BencodeError::DuplicateKey(7))
    );
}

#[test]
fn rejects_trailing_data() {
    assert_eq!(decode(b"i1ei2e"), Err(BencodeError::TrailingData(3)));
}

#[test]
fn enforces_depth_limit() {
    let mut ok = vec![b'l'; MAX_DEPTH];
    ok.extend_from_slice(b"i1e");
    ok.extend(std::iter::repeat_n(b'e', MAX_DEPTH));
    assert!(decode(&ok).is_ok());

    let mut too_deep = vec![b'l'; MAX_DEPTH + 1];
    too_deep.extend_from_slice(b"i1e");
    too_deep.extend(std::iter::repeat_n(b'e', MAX_DEPTH + 1));
    assert!(matches!(
        decode(&too_deep),
        Err(BencodeError::DepthLimit {
            limit: MAX_DEPTH,
            ..
        })
    ));
}

#[test]
fn rejects_malformed_structure() {
    for input in [
        &b""[..],
        &b"l"[..],
        &b"d"[..],
        &b"d1:ae"[..],
        &b"d1:ai1e"[..],
        &b"x"[..],
        &b"l1:a"[..],
        &b"d1:a"[..],
    ] {
        assert!(decode(input).is_err(), "should reject {input:?}");
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib bencode::tests`
Expected: FAIL，10 个新测试 panic（`not implemented`），Task 2 的 4 个测试通过。

- [ ] **Step 3: 实现解码器**

把 `src/bencode/decode.rs` 替换为：

```rust
use std::collections::BTreeMap;

use super::{BencodeError, MAX_DEPTH, Value};

/// 解码一个完整的 bencode 值；输入末尾有多余数据时报错。
pub fn decode(input: &[u8]) -> Result<Value, BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    let value = parser.value(0)?;
    if parser.pos != input.len() {
        return Err(BencodeError::TrailingData(parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    input: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.pos).copied()
    }

    fn value(&mut self, depth: usize) -> Result<Value, BencodeError> {
        if depth > MAX_DEPTH {
            return Err(BencodeError::DepthLimit {
                offset: self.pos,
                limit: MAX_DEPTH,
            });
        }
        match self.peek() {
            None => Err(BencodeError::UnexpectedEof(self.pos)),
            Some(b'i') => self.integer(),
            Some(b'l') => self.list(depth),
            Some(b'd') => self.dict(depth),
            Some(b'0'..=b'9') => self.byte_string().map(Value::Bytes),
            Some(_) => Err(BencodeError::Invalid(self.pos, "unexpected token")),
        }
    }

    fn integer(&mut self) -> Result<Value, BencodeError> {
        let start = self.pos;
        self.pos += 1; // 'i'
        let body_start = self.pos;
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => break,
                Some(_) => self.pos += 1,
            }
        }
        let body = &self.input[body_start..self.pos];
        self.pos += 1; // 'e'
        parse_int_body(body)
            .map(Value::Int)
            .ok_or(BencodeError::Invalid(start, "invalid integer"))
    }

    fn byte_string(&mut self) -> Result<Vec<u8>, BencodeError> {
        let start = self.pos;
        let mut len: usize = 0;
        let mut saw_digit = false;
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b':') => break,
                Some(b @ b'0'..=b'9') => {
                    saw_digit = true;
                    len = len
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(usize::from(b - b'0')))
                        .ok_or(BencodeError::Invalid(start, "string length overflow"))?;
                    self.pos += 1;
                }
                Some(_) => return Err(BencodeError::Invalid(start, "invalid string length")),
            }
        }
        if !saw_digit {
            return Err(BencodeError::Invalid(start, "missing string length"));
        }
        let digits = &self.input[start..self.pos];
        if digits.len() > 1 && digits[0] == b'0' {
            return Err(BencodeError::Invalid(start, "leading zero in string length"));
        }
        self.pos += 1; // ':'
        let end = self
            .pos
            .checked_add(len)
            .ok_or(BencodeError::Invalid(start, "string length overflow"))?;
        if end > self.input.len() {
            return Err(BencodeError::UnexpectedEof(self.input.len()));
        }
        let bytes = self.input[self.pos..end].to_vec();
        self.pos = end;
        Ok(bytes)
    }

    fn list(&mut self, depth: usize) -> Result<Value, BencodeError> {
        self.pos += 1; // 'l'
        let mut items = Vec::new();
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => {
                    self.pos += 1;
                    return Ok(Value::List(items));
                }
                Some(_) => items.push(self.value(depth + 1)?),
            }
        }
    }

    fn dict(&mut self, depth: usize) -> Result<Value, BencodeError> {
        self.pos += 1; // 'd'
        let mut map = BTreeMap::new();
        loop {
            match self.peek() {
                None => return Err(BencodeError::UnexpectedEof(self.pos)),
                Some(b'e') => {
                    self.pos += 1;
                    return Ok(Value::Dict(map));
                }
                Some(b'0'..=b'9') => {
                    let key_start = self.pos;
                    let key = self.byte_string()?;
                    if map.contains_key(&key) {
                        return Err(BencodeError::DuplicateKey(key_start));
                    }
                    let value = self.value(depth + 1)?;
                    map.insert(key, value);
                }
                Some(_) => return Err(BencodeError::Invalid(self.pos, "invalid dictionary key")),
            }
        }
    }
}

fn parse_int_body(body: &[u8]) -> Option<i64> {
    let digits = if body.first() == Some(&b'-') {
        &body[1..]
    } else {
        body
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if digits.len() > 1 && digits[0] == b'0' {
        return None;
    }
    if body.first() == Some(&b'-') && digits == b"0" {
        return None;
    }
    std::str::from_utf8(body).ok()?.parse::<i64>().ok()
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib bencode::tests`
Expected: PASS，`test result: ok. 14 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/bencode
git commit -m "feat: 实现 bencode 解码器"
```

---

### Task 4: bencode 原始值定位与 proptest

**Files:**
- Modify: `src/bencode/decode.rs`
- Modify: `src/bencode/mod.rs`
- Modify: `src/bencode/tests.rs`

**Interfaces:**
- Consumes: `decode`、`encode`、`Value`、`BencodeError`
- Produces: `bencode::raw_dict_value<'a>(input: &'a [u8], key: &[u8]) -> Result<Option<&'a [u8]>, BencodeError>`（完整校验顶层字典，返回顶层字典中 `key` 对应值的原始字节切片）

- [ ] **Step 1: 写失败测试与函数骨架**

在 `src/bencode/mod.rs` 中，把 `pub use decode::decode;` 替换为：

```rust
pub use decode::{decode, raw_dict_value};
```

在 `src/bencode/decode.rs` 末尾追加骨架：

```rust
/// 返回顶层字典中 `key` 对应值的原始字节切片（用于计算 info hash）。
pub fn raw_dict_value<'a>(
    _input: &'a [u8],
    _key: &[u8],
) -> Result<Option<&'a [u8]>, BencodeError> {
    unimplemented!()
}
```

在 `src/bencode/tests.rs` 末尾追加：

```rust
use proptest::prelude::*;

#[test]
fn raw_dict_value_returns_exact_slice() {
    let input = b"d4:infod1:ai1eee";
    assert_eq!(
        raw_dict_value(input, b"info").unwrap(),
        Some(&b"d1:ai1ee"[..])
    );
    assert_eq!(raw_dict_value(input, b"missing").unwrap(), None);
}

#[test]
fn raw_dict_value_rejects_bad_input() {
    assert!(matches!(
        raw_dict_value(b"li1ee", b"info"),
        Err(BencodeError::Invalid(0, _))
    ));
    assert!(matches!(
        raw_dict_value(b"d3:fooi1e", b"info"),
        Err(BencodeError::UnexpectedEof(_))
    ));
    assert!(matches!(
        raw_dict_value(b"d1:ai1e1:ai2ee", b"a"),
        Err(BencodeError::DuplicateKey(_))
    ));
    assert!(matches!(
        raw_dict_value(b"d3:fooi1ee!", b"info"),
        Err(BencodeError::TrailingData(_))
    ));
}

fn value_strategy() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        proptest::arbitrary::any::<i64>().prop_map(Value::Int),
        proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..16)
            .prop_map(Value::Bytes),
    ];
    leaf.prop_recursive(4, 64, 4, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::List),
            proptest::collection::btree_map(
                proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..8),
                inner,
                0..6,
            )
            .prop_map(Value::Dict),
        ]
    })
}

proptest! {
    #[test]
    fn roundtrips_arbitrary_values(value in value_strategy()) {
        let encoded = encode(&value);
        prop_assert_eq!(decode(&encoded).unwrap(), value);
    }

    #[test]
    fn decode_never_panics(
        bytes in proptest::collection::vec(proptest::arbitrary::any::<u8>(), 0..64)
    ) {
        let _ = decode(&bytes);
        let _ = raw_dict_value(&bytes, b"info");
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib bencode::tests`
Expected: FAIL，3 个新测试失败（`raw_dict_value_returns_exact_slice`、`raw_dict_value_rejects_bad_input`、`decode_never_panics` 触发 `not implemented`），`roundtrips_arbitrary_values` 与原有 14 个测试通过。

- [ ] **Step 3: 实现 raw_dict_value**

把 `src/bencode/decode.rs` 末尾的 `raw_dict_value` 骨架替换为：

```rust
/// 返回顶层字典中 `key` 对应值的原始字节切片（用于计算 info hash）。
/// 同时完整校验顶层字典的结构、重复键与尾部数据。
pub fn raw_dict_value<'a>(
    input: &'a [u8],
    key: &[u8],
) -> Result<Option<&'a [u8]>, BencodeError> {
    let mut parser = Parser { input, pos: 0 };
    if parser.peek() != Some(b'd') {
        return Err(BencodeError::Invalid(0, "top-level value is not a dictionary"));
    }
    parser.pos += 1; // 'd'
    let mut found: Option<(usize, usize)> = None;
    let mut seen: Vec<Vec<u8>> = Vec::new();
    loop {
        match parser.peek() {
            None => return Err(BencodeError::UnexpectedEof(parser.pos)),
            Some(b'e') => {
                parser.pos += 1;
                break;
            }
            Some(b'0'..=b'9') => {
                let key_start = parser.pos;
                let entry_key = parser.byte_string()?;
                if seen.iter().any(|existing| existing == &entry_key) {
                    return Err(BencodeError::DuplicateKey(key_start));
                }
                let value_start = parser.pos;
                let _ = parser.value(1)?;
                let value_end = parser.pos;
                if entry_key == key {
                    found = Some((value_start, value_end));
                }
                seen.push(entry_key);
            }
            Some(_) => return Err(BencodeError::Invalid(parser.pos, "invalid dictionary key")),
        }
    }
    if parser.pos != input.len() {
        return Err(BencodeError::TrailingData(parser.pos));
    }
    Ok(found.map(|(start, end)| &input[start..end]))
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib bencode::tests`
Expected: PASS，`test result: ok. 18 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/bencode
git commit -m "feat: 添加 bencode 原始值定位与属性测试"
```

---

### Task 5: metainfo 基础类型（InfoHash、错误类型、路径校验）

**Files:**
- Modify: `src/metainfo/mod.rs`
- Create: `src/metainfo/path.rs`
- Create: `src/metainfo/tests.rs`

**Interfaces:**
- Consumes: `bencode::BencodeError`、`hex`
- Produces:
  - `metainfo::InfoHash(pub [u8; 20])`（派生 `Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord`）
  - `InfoHash::from_hex(&str) -> Option<Self>`、`InfoHash::to_hex(&self) -> String`、`impl Display for InfoHash`
  - `metainfo::MetainfoError { Bencode(BencodeError), MissingField(&'static str), InvalidField { field: &'static str, reason: String }, Unsupported(&'static str) }`
  - `metainfo::validate_path_component(&str) -> Result<(), &'static str>`

- [ ] **Step 1: 写失败测试**

把 `src/metainfo/mod.rs` 替换为临时占位：

```rust
//! `.torrent` 元信息、magnet URI 与 info hash 解析。

#[cfg(test)]
mod tests;
```

创建 `src/metainfo/tests.rs`：

```rust
use super::*;

#[test]
fn info_hash_hex_roundtrip() {
    let hex = "0123456789abcdef0123456789abcdef01234567";
    let hash = InfoHash::from_hex(hex).unwrap();
    assert_eq!(hash.to_hex(), hex);
    assert_eq!(hash.to_string(), hex);
    assert_eq!(
        InfoHash::from_hex("0123456789ABCDEF0123456789ABCDEF01234567").unwrap(),
        hash
    );
}

#[test]
fn info_hash_rejects_bad_hex() {
    assert!(InfoHash::from_hex("deadbeef").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456g").is_none());
    assert!(InfoHash::from_hex("0123456789abcdef0123456789abcdef0123456").is_none());
}

#[test]
fn accepts_normal_path_components() {
    for name in ["movie.mp4", "Season 1", "中文名.txt", "a.b.c", ".gitignore"] {
        assert!(
            validate_path_component(name).is_ok(),
            "{name:?} should be accepted"
        );
    }
}

#[test]
fn rejects_dangerous_path_components() {
    for name in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "bad:name",
        "bad?name",
        "bad*name",
        "ctrl\u{0007}",
        "trailing.",
        "trailing ",
        "CON",
        "con.txt",
        "NUL.tar.gz",
        "COM1",
        "LPT9.bin",
        "x<y",
    ] {
        assert!(
            validate_path_component(name).is_err(),
            "{name:?} should be rejected"
        );
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib metainfo::tests`
Expected: FAIL，编译错误提示找不到 `InfoHash`、`validate_path_component` 等（预期的失败测试状态）。

- [ ] **Step 3: 实现基础类型与路径校验**

把 `src/metainfo/mod.rs` 替换为：

```rust
//! `.torrent` 元信息、magnet URI 与 info hash 解析。
//!
//! 本模块不依赖 tokio，可直接同步调用。

mod path;

#[cfg(test)]
mod tests;

pub use path::validate_path_component;

use std::fmt;

use crate::bencode::BencodeError;

/// BitTorrent v1 info hash（20 字节 SHA-1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InfoHash(pub [u8; 20]);

impl InfoHash {
    /// 从 40 位十六进制字符串解析（大小写不敏感）。
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 40 || !s.is_ascii() {
            return None;
        }
        let bytes = hex::decode(s).ok()?;
        let arr: [u8; 20] = bytes.try_into().ok()?;
        Some(InfoHash(arr))
    }

    /// 小写十六进制表示。
    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl fmt::Display for InfoHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// metainfo 解析错误。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetainfoError {
    #[error("bencode error: {0}")]
    Bencode(#[from] BencodeError),
    #[error("missing field: {0}")]
    MissingField(&'static str),
    #[error("invalid field {field}: {reason}")]
    InvalidField { field: &'static str, reason: String },
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
}
```

创建 `src/metainfo/path.rs`：

```rust
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 校验种子内的单个路径组件，防止路径穿越并拒绝 Windows 非法名称。
pub fn validate_path_component(component: &str) -> Result<(), &'static str> {
    if component.is_empty() {
        return Err("empty path component");
    }
    if component == "." || component == ".." {
        return Err("path traversal component");
    }
    if component.chars().any(|c| {
        c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
    }) {
        return Err("illegal character");
    }
    if component.ends_with(' ') || component.ends_with('.') {
        return Err("trailing space or dot");
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    if RESERVED_NAMES.contains(&stem.as_str()) {
        return Err("reserved device name");
    }
    Ok(())
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib metainfo::tests`
Expected: PASS，`test result: ok. 4 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/metainfo
git commit -m "feat: 添加 InfoHash、metainfo 错误类型与路径校验"
```

---

### Task 6: .torrent 解析（TorrentMeta / FileEntry）

**Files:**
- Create: `src/metainfo/torrent.rs`
- Modify: `src/metainfo/mod.rs`
- Modify: `src/metainfo/tests.rs`

**Interfaces:**
- Consumes: `bencode::{Value, decode, raw_dict_value}`、`InfoHash`、`MetainfoError`、`validate_path_component`、`sha1`
- Produces:
  - `metainfo::FileEntry { pub path: Vec<String>, pub length: u64, pub offset: u64 }`，`FileEntry::display_path(&self) -> String`
  - `metainfo::TorrentMeta { pub info_hash: InfoHash, pub name: String, pub piece_length: u32, pub pieces: Vec<[u8; 20]>, pub files: Vec<FileEntry>, pub total_length: u64, pub trackers: Vec<String>, pub private: bool }`
  - `TorrentMeta::from_bytes(data: &[u8]) -> Result<TorrentMeta, MetainfoError>`

- [ ] **Step 1: 写失败测试**

在 `src/metainfo/tests.rs` 顶部（`use super::*;` 之前）加入：

```rust
use std::collections::BTreeMap;

use crate::bencode::{Value, decode, encode};
```

在 `src/metainfo/tests.rs` 末尾追加：

```rust
fn sha1_of(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};

    let digest = Sha1::digest(data);
    let mut out = [0u8; 20];
    out.copy_from_slice(digest.as_slice());
    out
}

fn dict(entries: &[(&[u8], Value)]) -> Value {
    let mut map = BTreeMap::new();
    for (key, value) in entries {
        map.insert(key.to_vec(), value.clone());
    }
    Value::Dict(map)
}

fn base_info() -> BTreeMap<Vec<u8>, Value> {
    let mut map = BTreeMap::new();
    map.insert(b"length".to_vec(), Value::Int(10));
    map.insert(b"name".to_vec(), Value::Bytes(b"a.bin".to_vec()));
    map.insert(b"piece length".to_vec(), Value::Int(16));
    map.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 20]));
    map
}

fn torrent_from_info_map(info: BTreeMap<Vec<u8>, Value>) -> Vec<u8> {
    let mut root = BTreeMap::new();
    root.insert(b"info".to_vec(), Value::Dict(info));
    encode(&Value::Dict(root))
}

fn assert_invalid_field(info: &BTreeMap<Vec<u8>, Value>, expected_field: &'static str) {
    let err = TorrentMeta::from_bytes(&torrent_from_info_map(info.clone())).unwrap_err();
    assert!(
        matches!(&err, MetainfoError::InvalidField { field, .. } if *field == expected_field),
        "unexpected error: {err:?}"
    );
}

#[test]
fn parses_single_file_torrent() {
    let data = b"hello world";
    let info = dict(&[
        (b"length", Value::Int(data.len() as i64)),
        (b"name", Value::Bytes(b"hello.txt".to_vec())),
        (b"piece length", Value::Int(16)),
        (b"pieces", Value::Bytes(sha1_of(data).to_vec())),
    ]);
    let torrent = encode(&dict(&[
        (
            b"announce",
            Value::Bytes(b"http://tracker.example/announce".to_vec()),
        ),
        (
            b"announce-list",
            Value::List(vec![
                Value::List(vec![Value::Bytes(
                    b"udp://tracker.example:80".to_vec(),
                )]),
                Value::List(vec![
                    Value::Bytes(b"http://tracker.example/announce".to_vec()),
                    Value::Bytes(b"http://tracker2.example/announce".to_vec()),
                ]),
            ]),
        ),
        (b"info", info.clone()),
        (b"comment", Value::Bytes(b"ignored".to_vec())),
    ]));

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.info_hash, InfoHash(sha1_of(&encode(&info))));
    assert_eq!(meta.name, "hello.txt");
    assert_eq!(meta.piece_length, 16);
    assert_eq!(meta.pieces, vec![sha1_of(data)]);
    assert_eq!(meta.total_length, 11);
    assert_eq!(
        meta.files,
        vec![FileEntry {
            path: vec!["hello.txt".to_string()],
            length: 11,
            offset: 0,
        }]
    );
    assert_eq!(
        meta.trackers,
        vec![
            "http://tracker.example/announce".to_string(),
            "udp://tracker.example:80".to_string(),
            "http://tracker2.example/announce".to_string(),
        ]
    );
    assert!(!meta.private);
}

#[test]
fn parses_multi_file_torrent() {
    let content = b"abcdefgh";
    let info = dict(&[
        (
            b"files",
            Value::List(vec![
                dict(&[
                    (b"length", Value::Int(4)),
                    (
                        b"path",
                        Value::List(vec![
                            Value::Bytes(b"dir".to_vec()),
                            Value::Bytes(b"a.bin".to_vec()),
                        ]),
                    ),
                ]),
                dict(&[
                    (b"length", Value::Int(4)),
                    (
                        b"path",
                        Value::List(vec![Value::Bytes(b"b.bin".to_vec())]),
                    ),
                ]),
            ]),
        ),
        (b"name", Value::Bytes(b"bundle".to_vec())),
        (b"piece length", Value::Int(8)),
        (b"pieces", Value::Bytes(sha1_of(content).to_vec())),
        (b"private", Value::Int(1)),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.name, "bundle");
    assert!(meta.private);
    assert_eq!(meta.total_length, 8);
    assert_eq!(meta.files.len(), 2);
    assert_eq!(
        meta.files[0],
        FileEntry {
            path: vec!["dir".to_string(), "a.bin".to_string()],
            length: 4,
            offset: 0,
        }
    );
    assert_eq!(
        meta.files[1],
        FileEntry {
            path: vec!["b.bin".to_string()],
            length: 4,
            offset: 4,
        }
    );
    assert_eq!(meta.files[0].display_path(), "dir/a.bin");
    assert!(meta.trackers.is_empty());
}

#[test]
fn info_hash_uses_raw_info_bytes() {
    let info_raw: &[u8] =
        b"d4:name1:x6:lengthi1e12:piece lengthi16e6:pieces20:01234567890123456789e";
    let mut torrent = b"d4:info".to_vec();
    torrent.extend_from_slice(info_raw);
    torrent.push(b'e');

    let meta = TorrentMeta::from_bytes(&torrent).unwrap();
    assert_eq!(meta.info_hash, InfoHash(sha1_of(info_raw)));
    assert_eq!(meta.name, "x");
    assert_eq!(meta.total_length, 1);
    assert_ne!(encode(&decode(info_raw).unwrap()), info_raw.to_vec());
}

#[test]
fn rejects_invalid_torrents() {
    assert!(matches!(
        TorrentMeta::from_bytes(b"i1e"),
        Err(MetainfoError::InvalidField { field: "root", .. })
    ));

    let root = encode(&dict(&[(
        b"announce",
        Value::Bytes(b"http://tracker.example/announce".to_vec()),
    )]));
    assert_eq!(
        TorrentMeta::from_bytes(&root),
        Err(MetainfoError::MissingField("info"))
    );

    let torrent = encode(&dict(&[(b"info", Value::Int(1))]));
    assert!(matches!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::InvalidField { field: "info", .. })
    ));

    let mut bad = base_info();
    bad.insert(b"piece length".to_vec(), Value::Int(24));
    assert_invalid_field(&bad, "info.piece length");

    let mut bad = base_info();
    bad.insert(b"piece length".to_vec(), Value::Int(64 * 1024 * 1024));
    assert_invalid_field(&bad, "info.piece length");

    let mut bad = base_info();
    bad.insert(b"pieces".to_vec(), Value::Bytes(vec![0u8; 19]));
    assert_invalid_field(&bad, "info.pieces");

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(100));
    assert_invalid_field(&bad, "info.pieces");

    let mut bad = base_info();
    bad.insert(b"files".to_vec(), Value::List(vec![]));
    assert_invalid_field(&bad, "info");

    let mut bad = base_info();
    bad.remove(b"length".as_slice());
    assert_eq!(
        TorrentMeta::from_bytes(&torrent_from_info_map(bad)),
        Err(MetainfoError::MissingField("info.length or info.files"))
    );

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(-1));
    assert_invalid_field(&bad, "info.length");

    let mut bad = base_info();
    bad.insert(b"length".to_vec(), Value::Int(0));
    assert_invalid_field(&bad, "info");

    let mut bad = base_info();
    bad.remove(b"length".as_slice());
    bad.insert(
        b"files".to_vec(),
        Value::List(vec![dict(&[
            (b"length", Value::Int(10)),
            (
                b"path",
                Value::List(vec![
                    Value::Bytes(b"..".to_vec()),
                    Value::Bytes(b"evil".to_vec()),
                ]),
            ),
        ])]),
    );
    assert_invalid_field(&bad, "info.files[].path");

    let mut bad = base_info();
    bad.insert(b"name".to_vec(), Value::Bytes(b"CON".to_vec()));
    assert_invalid_field(&bad, "info.name");

    let mut bad = base_info();
    bad.insert(b"name".to_vec(), Value::Bytes(vec![0xff]));
    assert_invalid_field(&bad, "info.name");

    let info = dict(&[
        (b"meta version", Value::Int(2)),
        (b"name", Value::Bytes(b"v2.bin".to_vec())),
        (b"piece length", Value::Int(16384)),
        (b"file tree", Value::Dict(BTreeMap::new())),
    ]);
    let torrent = encode(&dict(&[(b"info", info)]));
    assert_eq!(
        TorrentMeta::from_bytes(&torrent),
        Err(MetainfoError::Unsupported("BitTorrent v2-only torrents"))
    );
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib metainfo::tests`
Expected: FAIL，编译错误提示找不到 `TorrentMeta`、`FileEntry`（预期的失败测试状态）。

- [ ] **Step 3: 实现 .torrent 解析**

创建 `src/metainfo/torrent.rs`：

```rust
use std::collections::{BTreeMap, BTreeSet};

use sha1::{Digest, Sha1};

use super::{InfoHash, MetainfoError, validate_path_component};
use crate::bencode::{Value, decode, raw_dict_value};

/// 分片长度上限（32 MiB）。
const MAX_PIECE_LENGTH: u32 = 32 * 1024 * 1024;

/// `.torrent` 中的单个文件条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// 相对路径组件（已通过路径校验）。
    pub path: Vec<String>,
    /// 文件长度（字节）。
    pub length: u64,
    /// 在 torrent 字节流中的起始偏移。
    pub offset: u64,
}

impl FileEntry {
    /// 用于显示的相对路径（以 `/` 连接）。
    pub fn display_path(&self) -> String {
        self.path.join("/")
    }
}

/// 解析后的 `.torrent` 元信息（BitTorrent v1；hybrid 种子按 v1 解析）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentMeta {
    pub info_hash: InfoHash,
    pub name: String,
    pub piece_length: u32,
    pub pieces: Vec<[u8; 20]>,
    pub files: Vec<FileEntry>,
    pub total_length: u64,
    pub trackers: Vec<String>,
    pub private: bool,
}

impl TorrentMeta {
    /// 解析 `.torrent` 字节；当前只支持 BitTorrent v1。
    pub fn from_bytes(data: &[u8]) -> Result<Self, MetainfoError> {
        let root = decode(data)?;
        let root_dict = root
            .as_dict()
            .ok_or_else(|| invalid("root", "top-level value must be a dictionary"))?;

        let info = root_dict
            .get(b"info".as_slice())
            .ok_or(MetainfoError::MissingField("info"))?;
        let info_dict = info
            .as_dict()
            .ok_or_else(|| invalid("info", "must be a dictionary"))?;

        if !info_dict.contains_key(b"pieces".as_slice())
            && info_dict.contains_key(b"meta version".as_slice())
        {
            return Err(MetainfoError::Unsupported("BitTorrent v2-only torrents"));
        }

        let raw_info = raw_dict_value(data, b"info")?
            .ok_or(MetainfoError::MissingField("info"))?;
        let digest = Sha1::digest(raw_info);
        let mut hash = [0u8; 20];
        hash.copy_from_slice(digest.as_slice());
        let info_hash = InfoHash(hash);

        let name_value = info_dict
            .get(b"name".as_slice())
            .ok_or(MetainfoError::MissingField("info.name"))?;
        let name = string_value(name_value, "info.name")?;
        validate_path_component(name).map_err(|reason| invalid("info.name", reason))?;

        let piece_length_int = info_dict
            .get(b"piece length".as_slice())
            .and_then(Value::as_int)
            .ok_or(MetainfoError::MissingField("info.piece length"))?;
        if piece_length_int <= 0 || piece_length_int > i64::from(MAX_PIECE_LENGTH) {
            return Err(invalid("info.piece length", "out of range"));
        }
        let piece_length = u32::try_from(piece_length_int)
            .map_err(|_| invalid("info.piece length", "out of range"))?;
        if !piece_length.is_power_of_two() {
            return Err(invalid("info.piece length", "must be a power of two"));
        }

        let pieces_bytes = info_dict
            .get(b"pieces".as_slice())
            .and_then(Value::as_bytes)
            .ok_or(MetainfoError::MissingField("info.pieces"))?;
        if pieces_bytes.is_empty() || pieces_bytes.len() % 20 != 0 {
            return Err(invalid(
                "info.pieces",
                "length must be a positive multiple of 20",
            ));
        }
        let mut pieces = Vec::with_capacity(pieces_bytes.len() / 20);
        for chunk in pieces_bytes.chunks_exact(20) {
            let mut piece_hash = [0u8; 20];
            piece_hash.copy_from_slice(chunk);
            pieces.push(piece_hash);
        }

        let (files, total_length) = match (
            info_dict.get(b"length".as_slice()),
            info_dict.get(b"files".as_slice()),
        ) {
            (Some(length_value), None) => {
                let length = non_negative_u64(length_value, "info.length")?;
                let files = vec![FileEntry {
                    path: vec![name.to_owned()],
                    length,
                    offset: 0,
                }];
                (files, length)
            }
            (None, Some(files_value)) => parse_files(files_value)?,
            (Some(_), Some(_)) => {
                return Err(invalid("info", "both length and files present"));
            }
            (None, None) => {
                return Err(MetainfoError::MissingField("info.length or info.files"));
            }
        };

        if total_length == 0 {
            return Err(invalid("info", "torrent has zero total length"));
        }
        let expected_pieces = total_length.div_ceil(u64::from(piece_length));
        if expected_pieces != pieces.len() as u64 {
            return Err(invalid(
                "info.pieces",
                "piece count does not match total length",
            ));
        }

        let trackers = parse_trackers(root_dict)?;
        let private = matches!(info_dict.get(b"private".as_slice()), Some(Value::Int(1)));

        Ok(TorrentMeta {
            info_hash,
            name: name.to_owned(),
            piece_length,
            pieces,
            files,
            total_length,
            trackers,
            private,
        })
    }
}

fn parse_files(value: &Value) -> Result<(Vec<FileEntry>, u64), MetainfoError> {
    let list = value
        .as_list()
        .ok_or_else(|| invalid("info.files", "must be a list"))?;
    if list.is_empty() {
        return Err(invalid("info.files", "must not be empty"));
    }
    let mut files = Vec::with_capacity(list.len());
    let mut offset: u64 = 0;
    for entry in list {
        let dict = entry
            .as_dict()
            .ok_or_else(|| invalid("info.files", "file entry must be a dictionary"))?;
        let length_value = dict
            .get(b"length".as_slice())
            .ok_or(MetainfoError::MissingField("info.files[].length"))?;
        let length = non_negative_u64(length_value, "info.files[].length")?;
        let path_value = dict
            .get(b"path".as_slice())
            .ok_or(MetainfoError::MissingField("info.files[].path"))?;
        let path_list = path_value
            .as_list()
            .ok_or_else(|| invalid("info.files[].path", "must be a list"))?;
        if path_list.is_empty() {
            return Err(invalid("info.files[].path", "must not be empty"));
        }
        let mut components = Vec::with_capacity(path_list.len());
        for component_value in path_list {
            let component = component_value
                .as_bytes()
                .ok_or_else(|| invalid("info.files[].path", "component must be a string"))?;
            let component_str = std::str::from_utf8(component)
                .map_err(|_| invalid("info.files[].path", "component is not valid UTF-8"))?;
            validate_path_component(component_str)
                .map_err(|reason| invalid("info.files[].path", reason))?;
            components.push(component_str.to_owned());
        }
        files.push(FileEntry {
            path: components,
            length,
            offset,
        });
        offset = offset
            .checked_add(length)
            .ok_or_else(|| invalid("info.files", "total length overflow"))?;
    }
    Ok((files, offset))
}

fn parse_trackers(root: &BTreeMap<Vec<u8>, Value>) -> Result<Vec<String>, MetainfoError> {
    let mut trackers = Vec::new();
    let mut seen = BTreeSet::new();
    if let Some(announce) = root.get(b"announce".as_slice()) {
        let bytes = announce
            .as_bytes()
            .ok_or_else(|| invalid("announce", "must be a string"))?;
        push_tracker(bytes, &mut trackers, &mut seen)?;
    }
    if let Some(list) = root.get(b"announce-list".as_slice()) {
        let tiers = list
            .as_list()
            .ok_or_else(|| invalid("announce-list", "must be a list"))?;
        for tier in tiers {
            let tier_list = tier
                .as_list()
                .ok_or_else(|| invalid("announce-list", "tier must be a list"))?;
            for url in tier_list {
                let bytes = url
                    .as_bytes()
                    .ok_or_else(|| invalid("announce-list", "tracker must be a string"))?;
                push_tracker(bytes, &mut trackers, &mut seen)?;
            }
        }
    }
    Ok(trackers)
}

fn push_tracker(
    raw: &[u8],
    trackers: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), MetainfoError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| invalid("announce", "tracker URL is not valid UTF-8"))?
        .trim();
    if !text.is_empty() && seen.insert(text.to_owned()) {
        trackers.push(text.to_owned());
    }
    Ok(())
}

fn string_value<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, MetainfoError> {
    let bytes = value
        .as_bytes()
        .ok_or_else(|| invalid(field, "must be a string"))?;
    std::str::from_utf8(bytes).map_err(|_| invalid(field, "not valid UTF-8"))
}

fn non_negative_u64(value: &Value, field: &'static str) -> Result<u64, MetainfoError> {
    let number = value
        .as_int()
        .ok_or_else(|| invalid(field, "must be an integer"))?;
    if number < 0 {
        return Err(invalid(field, "must be non-negative"));
    }
    Ok(number as u64)
}

fn invalid(field: &'static str, reason: impl Into<String>) -> MetainfoError {
    MetainfoError::InvalidField {
        field,
        reason: reason.into(),
    }
}
```

在 `src/metainfo/mod.rs` 中，把 `mod path;` 替换为：

```rust
mod path;
mod torrent;
```

把 `pub use path::validate_path_component;` 替换为：

```rust
pub use path::validate_path_component;
pub use torrent::{FileEntry, TorrentMeta};
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib metainfo::tests`
Expected: PASS，`test result: ok. 8 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/metainfo
git commit -m "feat: 实现 .torrent 元信息解析"
```

---

### Task 7: magnet URI 解析（MagnetLink）

**Files:**
- Create: `src/metainfo/magnet.rs`
- Modify: `src/metainfo/mod.rs`
- Modify: `src/metainfo/tests.rs`

**Interfaces:**
- Consumes: `InfoHash`、`MetainfoError`、`percent-encoding`
- Produces:
  - `metainfo::MagnetLink { pub info_hash: InfoHash, pub display_name: Option<String>, pub trackers: Vec<String>, pub web_seeds: Vec<String> }`
  - `MagnetLink::parse(uri: &str) -> Result<MagnetLink, MetainfoError>`

- [ ] **Step 1: 写失败测试**

在 `src/metainfo/tests.rs` 末尾追加：

```rust
#[test]
fn parses_magnet_with_trackers_and_display_name() {
    let uri = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=My%20File&tr=udp%3A%2F%2Ftracker.example%3A80&tr=http%3A%2F%2Ft2.example%2Fannounce&tr=udp%3A%2F%2Ftracker.example%3A80&ws=https%3A%2F%2Fseed.example%2Ffile";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(
        magnet.info_hash.to_hex(),
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(magnet.display_name.as_deref(), Some("My File"));
    assert_eq!(
        magnet.trackers,
        vec![
            "udp://tracker.example:80".to_string(),
            "http://t2.example/announce".to_string(),
        ]
    );
    assert_eq!(
        magnet.web_seeds,
        vec!["https://seed.example/file".to_string()]
    );
}

#[test]
fn parses_base32_info_hash_and_case_insensitive_scheme() {
    let uri = "MAGNET:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(magnet.info_hash, InfoHash([0u8; 20]));
}

#[test]
fn ignores_unrelated_xt_values_and_unknown_params() {
    let uri = "magnet:?xt=urn:btmh:1220abcd&xt=urn:btih:0123456789abcdef0123456789abcdef01234567&foo=bar";
    let magnet = MagnetLink::parse(uri).unwrap();
    assert_eq!(
        magnet.info_hash.to_hex(),
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert!(magnet.display_name.is_none());
}

#[test]
fn rejects_invalid_magnet_uris() {
    for uri in [
        "",
        "http://example.com",
        "magnet:",
        "magnet:?dn=name",
        "magnet:?xt=urn:btih:1234",
        "magnet:?xt=urn:btih:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
    ] {
        assert!(MagnetLink::parse(uri).is_err(), "should reject {uri:?}");
    }

    let bad_base32 = format!("magnet:?xt=urn:btih:{}", "a".repeat(31) + "1");
    assert!(MagnetLink::parse(&bad_base32).is_err());

    let bad_utf8 =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=%ff";
    assert!(MagnetLink::parse(bad_utf8).is_err());
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test --lib metainfo::tests`
Expected: FAIL，编译错误提示找不到 `MagnetLink`（预期的失败测试状态）。

- [ ] **Step 3: 实现 magnet 解析**

创建 `src/metainfo/magnet.rs`：

```rust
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
                        info_hash = Some(hash);
                    }
                }
                "dn" => {
                    if !value.is_empty() {
                        display_name = Some(value);
                    }
                }
                "tr" => push_unique(&mut trackers, value),
                "ws" => push_unique(&mut web_seeds, value),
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

fn push_unique(list: &mut Vec<String>, value: String) {
    if !value.is_empty() && !list.iter().any(|item| item == &value) {
        list.push(value);
    }
}

fn invalid(reason: &'static str) -> MetainfoError {
    MetainfoError::InvalidField {
        field: "magnet",
        reason: reason.to_owned(),
    }
}
```

在 `src/metainfo/mod.rs` 中，把 `mod path;` 一行替换为：

```rust
mod magnet;
mod path;
```

把 `pub use path::validate_path_component;` 替换为：

```rust
pub use magnet::MagnetLink;
pub use path::validate_path_component;
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test --lib metainfo::tests`
Expected: PASS，`test result: ok. 12 passed; 0 failed`。

- [ ] **Step 5: 提交**

```powershell
git add src/metainfo
git commit -m "feat: 实现 magnet URI 解析"
```

---

### Task 8: M0 验收集成测试

**Files:**
- Create: `tests/m0_acceptance.rs`

**Interfaces:**
- Consumes: `rust_torrent::bencode::{Value, decode, encode, raw_dict_value}`、`rust_torrent::metainfo::{InfoHash, MagnetLink, TorrentMeta}`
- Produces: M0 公共 API 端到端验收测试

- [ ] **Step 1: 写验收测试**

创建 `tests/m0_acceptance.rs`：

```rust
use std::collections::BTreeMap;

use rust_torrent::bencode::{Value, decode, encode, raw_dict_value};
use rust_torrent::metainfo::{InfoHash, MagnetLink, TorrentMeta};

fn sha1_of(data: &[u8]) -> [u8; 20] {
    use sha1::{Digest, Sha1};

    let digest = Sha1::digest(data);
    let mut out = [0u8; 20];
    out.copy_from_slice(digest.as_slice());
    out
}

#[test]
fn m0_acceptance_torrent_and_magnet() {
    let content = b"hello rust_torrent";
    let mut info_map = BTreeMap::new();
    info_map.insert(b"length".to_vec(), Value::Int(content.len() as i64));
    info_map.insert(b"name".to_vec(), Value::Bytes(b"hello.txt".to_vec()));
    info_map.insert(b"piece length".to_vec(), Value::Int(16384));
    info_map.insert(b"pieces".to_vec(), Value::Bytes(sha1_of(content).to_vec()));
    let info = Value::Dict(info_map);

    let mut root = BTreeMap::new();
    root.insert(
        b"announce".to_vec(),
        Value::Bytes(b"udp://tracker.example:80".to_vec()),
    );
    root.insert(b"info".to_vec(), info.clone());
    let torrent_bytes = encode(&Value::Dict(root));

    let raw_info = raw_dict_value(&torrent_bytes, b"info").unwrap().unwrap();
    assert_eq!(encode(&decode(raw_info).unwrap()).as_slice(), raw_info);

    let meta = TorrentMeta::from_bytes(&torrent_bytes).unwrap();
    let expected_hash = InfoHash(sha1_of(&encode(&info)));
    assert_eq!(meta.info_hash, expected_hash);
    assert_eq!(meta.name, "hello.txt");
    assert_eq!(meta.total_length, content.len() as u64);
    assert_eq!(
        meta.trackers,
        vec!["udp://tracker.example:80".to_string()]
    );

    let magnet_uri = format!(
        "magnet:?xt=urn:btih:{}&dn=hello.txt",
        expected_hash.to_hex()
    );
    let magnet = MagnetLink::parse(&magnet_uri).unwrap();
    assert_eq!(magnet.info_hash, expected_hash);
    assert_eq!(magnet.display_name.as_deref(), Some("hello.txt"));
}
```

- [ ] **Step 2: 运行验收测试**

Run: `cargo test --test m0_acceptance`
Expected: PASS，`test result: ok. 1 passed; 0 failed`。

- [ ] **Step 3: 运行完整测试套件**

Run: `cargo test`
Expected: PASS；单元测试 `bencode::tests` 18 个、`metainfo::tests` 12 个全部通过，集成测试 1 个通过，doc-tests 0 个。

- [ ] **Step 4: 提交**

```powershell
git add tests/m0_acceptance.rs
git commit -m "test: 添加 M0 验收集成测试"
```

---

## 后续计划

- 本计划只覆盖 M0。M1（tracker / wire / picker / storage / session 单任务下载）在 M0 验收通过后另出实施计划；M2–M7 同理，避免单个计划过长无法审阅。
- M0 完成后的验收口径：`cargo test` 全绿；`LICENSE` 为 MIT；`src/` 下 9 个模块全部存在且 `bencode`、`metainfo` 已实现并测试覆盖。
