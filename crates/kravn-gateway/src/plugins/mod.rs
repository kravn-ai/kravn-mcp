//! Los plugins: servidores MCP que Kravn trae incluidos y ganchos que miran cada pedido.

pub mod api;
pub mod cache;
pub mod js;
pub mod native;
#[cfg(test)]
pub mod replay;
pub mod sdk;
