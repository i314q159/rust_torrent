//! rust_torrent：从零实现的 BitTorrent 客户端内核与桌面界面。
//!
//! 模块依赖方向：`ui → session → {metainfo, tracker, wire, dht, picker, storage} → bencode`。

pub mod bencode;
pub mod dht;
pub mod lsd;
pub mod metainfo;
pub mod picker;
pub mod session;
pub mod storage;
pub mod tracker;
pub mod ui;
pub mod utp;
pub mod wire;
