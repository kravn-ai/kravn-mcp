//! Los plugins: servidores MCP que Kravn trae incluidos y ganchos que miran cada pedido.

pub mod api;
pub mod approval_gate;
pub mod cache;
mod config;
pub mod engine;
pub mod hooks;
pub mod js;
pub mod manager;
pub mod names;
pub mod native;
pub mod native_hooks;
pub mod patterns;
#[cfg(test)]
pub mod replay;
pub mod sdk;
