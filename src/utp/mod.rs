//! uTP（BEP 29）传输：报文、连接状态机与 LEDBAT 拥塞控制。
//!
//! 本文件在 M5 Wave 1 脚手架阶段仅占位，具体实现由 uTP 任务补齐。

pub mod congestion;
pub mod packet;
pub mod socket;

#[cfg(test)]
mod tests;
