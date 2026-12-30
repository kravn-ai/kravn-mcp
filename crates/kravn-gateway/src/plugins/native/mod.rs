//! Las integraciones incluidas en Kravn. Cada una es un archivo de código y un `.json` con su ficha y sus
//! herramientas.

pub mod argocd;
pub mod atlassian;
pub mod aws;
pub mod azure;
pub mod confluence;
pub mod gcp;
pub mod gmail;
pub mod http;
pub mod interpreter;
pub mod jira;
pub mod jira_sm;
pub mod kubernetes;
pub mod linkedin;
pub mod mail;
pub mod microsoft;
pub mod oauth;
pub mod odoo;
pub mod outlook;
pub mod sharepoint;
pub mod teams;
pub mod tempo;
pub mod testmo;
pub mod zoho;

use super::api::Host;
use super::manager::Code;
use std::sync::Arc;

/// Todas, en el orden en que las muestra el panel. Una sola vez por proceso: algunas guardan adentro las
/// fichas de acceso que piden.
pub fn servers(host: &Arc<dyn Host>) -> Vec<Code> {
    let host = || host.clone();
    vec![
        Code::Server(Arc::new(sharepoint::Sharepoint::new(host()))),
        Code::Server(Arc::new(teams::Teams::new(host()))),
        Code::Server(Arc::new(jira::Jira(host()))),
        Code::Server(Arc::new(tempo::Tempo(host()))),
        Code::Server(Arc::new(testmo::Testmo(host()))),
        Code::Server(Arc::new(confluence::Confluence(host()))),
        Code::Server(Arc::new(odoo::Odoo::new(host()))),
        Code::Server(Arc::new(zoho::Zoho::new(host()))),
        Code::Server(Arc::new(azure::Azure::new(host()))),
        Code::Server(Arc::new(aws::Aws(host()))),
        Code::Server(Arc::new(gcp::Gcp::new(host()))),
        Code::Server(Arc::new(kubernetes::Kubernetes::new(host()))),
        Code::Server(Arc::new(argocd::ArgoCd(host()))),
        Code::Server(Arc::new(gmail::Gmail::new(host()))),
        Code::Server(Arc::new(outlook::Outlook::new(host()))),
        Code::Server(Arc::new(linkedin::LinkedIn::new(host()))),
        Code::Server(Arc::new(http::Http(host()))),
    ]
}
