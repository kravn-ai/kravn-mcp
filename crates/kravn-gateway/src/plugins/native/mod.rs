//! Las integraciones incluidas en Kravn. Están en `kravn-connectors`, que comparten el editor y la app; acá queda el
//! intérprete, que necesita el Python del gateway.

pub mod interpreter;

use super::api::Host;
use super::manager::Code;
use std::sync::Arc;

/// Todas, en el orden en que las muestra el panel. Una sola vez por proceso: algunas guardan adentro las
/// fichas de acceso que piden.
pub fn servers(host: &Arc<dyn Host>) -> Vec<Code> {
    let servers = kravn_connectors::servers::servers(host);
    servers.into_iter().map(Code::Server).collect()
}
