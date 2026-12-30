//! De quién viene cada pedido cuando hay un proxy adelante. Mismas reglas que `trustProxy` de Fastify.
//!
//! La IP decide los límites de intentos de ingreso. Creerle a `X-Forwarded-For` sin más dejaría que
//! cualquiera la invente: por eso solo se saltean los saltos en los que se confía.

use anyhow::{Context, Result};
use ipnet::IpNet;
use std::net::IpAddr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustProxy {
    /// Cantidad de proxies propios delante. 0: el pedido llega directo.
    Hops(usize),
    All,
    /// Solo estas redes son proxies.
    Networks(Vec<IpNet>),
}

impl TrustProxy {
    pub fn parse(value: &str) -> Result<Self> {
        let value = value.trim();
        Ok(match value {
            "false" | "" => Self::Hops(0),
            "true" => Self::All,
            _ if value.bytes().all(|b| b.is_ascii_digit()) => Self::Hops(value.parse()?),
            _ => {
                let mut networks = Vec::new();
                for item in value.split(',').map(str::trim) {
                    networks.extend(network(item)?);
                }
                Self::Networks(networks)
            }
        })
    }

    fn trusts(&self, address: &str, hop: usize) -> bool {
        match self {
            Self::Hops(n) => hop < *n,
            Self::All => true,
            Self::Networks(networks) => address
                .parse::<IpAddr>()
                .is_ok_and(|ip| networks.iter().any(|n| n.contains(&ip.to_canonical()))),
        }
    }

    /// La IP del cliente: se recorre la cadena desde la conexión hacia atrás hasta la primera dirección
    /// que no es un proxy de confianza.
    pub fn client_ip(&self, peer: IpAddr, forwarded_for: Option<&str>) -> String {
        let mut current = peer.to_canonical().to_string();
        let chain = forwarded_for.unwrap_or_default().rsplit(',').map(str::trim);
        for (hop, next) in chain.filter(|a| !a.is_empty()).enumerate() {
            if !self.trusts(&current, hop) {
                break;
            }
            current = next.to_owned();
        }
        current
    }
}

fn network(item: &str) -> Result<Vec<IpNet>> {
    let named: &[&str] = match item {
        "loopback" => &["127.0.0.1/8", "::1/128"],
        "linklocal" => &["169.254.0.0/16", "fe80::/10"],
        "uniquelocal" => &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"],
        _ => &[item],
    };
    named
        .iter()
        .map(|text| {
            text.parse::<IpNet>()
                .or_else(|_| text.parse::<IpAddr>().map(IpNet::from))
                .with_context(|| format!("KRAVN_TRUST_PROXY: {text:?} is not an IP or a network"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(config: &str, peer: &str, forwarded: Option<&str>) -> String {
        TrustProxy::parse(config)
            .unwrap()
            .client_ip(peer.parse().unwrap(), forwarded)
    }

    #[test]
    fn with_one_hop_an_invented_header_does_not_change_the_ip() {
        // El cliente mandó 6.6.6.6 y el proxy propio agregó la real al final.
        assert_eq!(ip("1", "10.0.0.1", Some("6.6.6.6, 1.2.3.4")), "1.2.3.4");
        assert_eq!(ip("1", "10.0.0.1", None), "10.0.0.1");
    }

    #[test]
    fn exposed_directly_the_header_is_ignored() {
        assert_eq!(ip("false", "1.2.3.4", Some("6.6.6.6")), "1.2.3.4");
        assert_eq!(ip("0", "1.2.3.4", Some("6.6.6.6")), "1.2.3.4");
    }

    #[test]
    fn trusting_everyone_takes_the_first_address() {
        assert_eq!(ip("true", "10.0.0.1", Some("6.6.6.6, 1.2.3.4")), "6.6.6.6");
        assert_eq!(ip("5", "10.0.0.1", Some("6.6.6.6, 1.2.3.4")), "6.6.6.6");
    }

    #[test]
    fn with_networks_only_those_proxies_are_skipped() {
        let config = "10.0.0.0/8, 192.168.1.1";
        assert_eq!(
            ip(config, "10.0.0.1", Some("6.6.6.6, 1.2.3.4, 192.168.1.1")),
            "1.2.3.4"
        );
        assert_eq!(ip(config, "9.9.9.9", Some("6.6.6.6")), "9.9.9.9");
        assert_eq!(ip("loopback", "127.0.0.1", Some("1.2.3.4")), "1.2.3.4");
    }

    #[test]
    fn an_ipv4_inside_ipv6_is_written_as_ipv4() {
        assert_eq!(ip("false", "::ffff:1.2.3.4", None), "1.2.3.4");
    }

    #[test]
    fn a_bad_network_stops_the_boot() {
        assert!(TrustProxy::parse("10.0.0.0/99").is_err());
        assert!(TrustProxy::parse("proxy.interno").is_err());
    }
}
