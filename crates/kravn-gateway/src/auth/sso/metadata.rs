//! Lee los metadatos que publica un proveedor de SAML, para no tener que copiar sus datos a mano. Espejo de
//! `auth/saml-metadata.ts`.

use super::xmldsig::text_of;
use anyhow::{anyhow, ensure, Context, Result};
use roxmltree::{Document, Node};
use serde::Serialize;

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Metadata {
    pub entity_id: String,
    pub entry_point: String,
    pub idp_cert: String,
}

/// Certificados en PEM o en base64, a como se guardan: uno por línea, sin encabezados ni repetidos. Se
/// guardan todos los que publica el proveedor, que puede firmar con cualquiera de ellos.
pub fn normalize_certificates(raw: &str) -> String {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let pem: Vec<&str> = raw
        .split(BEGIN)
        .skip(1)
        .filter_map(|rest| rest.split_once(END))
        .map(|(body, _)| body)
        .collect();
    if pem.is_empty() {
        join(raw.lines())
    } else {
        join(pem)
    }
}

fn join(certificates: impl IntoIterator<Item = impl AsRef<str>>) -> String {
    let mut out: Vec<String> = Vec::new();
    for certificate in certificates {
        let clean: String = certificate.as_ref().split_whitespace().collect();
        if !clean.is_empty() && !out.contains(&clean) {
            out.push(clean);
        }
    }
    out.join("\n")
}

/// Hijos por nombre local: cada proveedor escribe los prefijos a su manera.
fn named<'a, 'i: 'a>(node: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |n| n.is_element() && n.tag_name().name() == name)
}

pub fn parse_metadata(xml: &str) -> Result<Metadata> {
    let doc = Document::parse(xml).map_err(|_| anyhow!("Document is not valid XML."))?;
    let root = doc.root_element();
    let entities: Vec<_> = match root.tag_name().name() {
        "EntityDescriptor" => vec![root],
        "EntitiesDescriptor" => named(root, "EntityDescriptor").collect(),
        _ => Vec::new(),
    };
    ensure!(
        !entities.is_empty(),
        "No EntityDescriptor found — is this SAML metadata?"
    );
    let (entity, idp) = entities
        .iter()
        .find_map(|e| Some((e, named(*e, "IDPSSODescriptor").next()?)))
        .context("No IDPSSODescriptor — this is not Identity Provider metadata.")?;

    let all: Vec<_> = named(idp, "KeyDescriptor").collect();
    let is_signing = |n: &&Node| matches!(n.attribute("use"), None | Some("signing"));
    let signing: Vec<_> = all.iter().filter(is_signing).copied().collect();
    let used = if signing.is_empty() { all } else { signing };
    let idp_cert = join(
        used.into_iter()
            .flat_map(|n| named(n, "KeyInfo"))
            .flat_map(|n| named(n, "X509Data"))
            .flat_map(|n| named(n, "X509Certificate"))
            .map(text_of),
    );
    ensure!(
        !idp_cert.is_empty(),
        "No signing certificate found in metadata."
    );

    let services: Vec<_> = named(idp, "SingleSignOnService").collect();
    let redirect = services.iter().find(|n| {
        n.attribute("Binding")
            .is_some_and(|b| b.ends_with("HTTP-Redirect"))
    });
    let entry_point = redirect
        .or(services.first())
        .and_then(|n| n.attribute("Location"))
        .filter(|location| !location.is_empty())
        .context("No SingleSignOnService (SSO URL) found in metadata.")?;
    Ok(Metadata {
        entity_id: entity.attribute("entityID").unwrap_or_default().to_owned(),
        entry_point: entry_point.to_owned(),
        idp_cert,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn certificates_are_kept_one_per_line_whatever_their_format() {
        let pem = |body: &str| {
            format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n")
        };
        let bag = format!(
            "Bag Attributes\n{}{}{}",
            pem("QU\r\nJD"),
            pem("REVG"),
            pem("QUJD")
        );
        assert_eq!(normalize_certificates(&bag), "QUJD\nREVG");
        assert_eq!(normalize_certificates(" QUJD \n\nREVG\nQUJD"), "QUJD\nREVG");
        assert_eq!(normalize_certificates("  \n"), "");
    }

    #[test]
    fn the_first_identity_provider_of_a_federation_is_used() {
        let entity = |id: &str, inside: &str| {
            format!(r#"<EntityDescriptor entityID="{id}">{inside}</EntityDescriptor>"#)
        };
        let idp = r#"<IDPSSODescriptor><KeyDescriptor><KeyInfo><X509Data><X509Certificate>QUJD</X509Certificate></X509Data></KeyInfo></KeyDescriptor><SingleSignOnService Binding="HTTP-POST" Location="https://idp/"/></IDPSSODescriptor>"#;
        let all = entity("sp", "<SPSSODescriptor/>") + &entity("idp", idp);
        let read = parse_metadata(&format!("<EntitiesDescriptor>{all}</EntitiesDescriptor>"));
        let expected = Metadata {
            entity_id: "idp".into(),
            entry_point: "https://idp/".into(),
            idp_cert: "QUJD".into(),
        };
        assert_eq!(read.unwrap(), expected);
        assert!(parse_metadata(&entity("sp", "<SPSSODescriptor/>")).is_err());
        assert!(parse_metadata(&entity("idp", "<IDPSSODescriptor/>")).is_err());
    }
}
