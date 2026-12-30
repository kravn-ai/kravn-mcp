//! Los plugins: servidores MCP que Kravn trae incluidos y ganchos que miran cada pedido.

pub mod approval_gate;
mod config;
pub mod engine;
pub mod hooks;
pub mod manager;
pub mod names;
pub mod native;
pub mod native_hooks;
pub mod patterns;

#[cfg(test)]
pub use kravn_connectors::testing as replay;
pub use kravn_connectors::{api, js, sdk};
