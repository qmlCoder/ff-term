//! FF Term — 一个用 GPUI Kit 写的简洁终端与 SSH 设备管理器。
//!
//! 左侧是设备列表，右侧是真实终端。程序是纯原生 Rust：没有 WebView，
//! 没有 JavaScript，也没有后台常驻服务。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod devices;
mod session;
mod terminal;
mod theme;
#[cfg(test)]
mod tests;
mod window_chrome;

fn main() {
    app::run();
}
