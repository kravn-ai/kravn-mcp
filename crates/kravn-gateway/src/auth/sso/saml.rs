//! SAML 2.0: el pedido de ingreso y la lectura de la respuesta. Hace lo que hacía `@node-saml/node-saml`
//! con la configuración del TS, y además exige lo que esa biblioteca dejaba pasar: el emisor configurado,
//! el destinatario y la vigencia de la confirmación.

use super::xmldsig::{children, is_signed, keys, parse, text_of, verified, write_value};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::{write::DeflateEncoder, Compression};
use roxmltree::Node;
use std::io::Write;
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use url::Url;

const PROTOCOL: &str = "urn:oasis:names:tc:SAML:2.0:protocol";
const ASSERTION: &str = "urn:oasis:names:tc:SAML:2.0:assertion";
const SUCCESS: &str = "urn:oasis:names:tc:SAML:2.0:status:Success";
const BEARER: &str = "urn:oasis:names:tc:SAML:2.0:cm:bearer";

/// Lo que se espera del proveedor.
pub struct Provider<'a> {
    /// Con qué nombre nos conoce. Es también la audiencia de lo que firma.
    pub audience: &'a str,
    /// Cómo se llama él. Vacío: cualquiera que firme con sus claves.
    pub issuer: &'a str,
    pub certificates: &'a str,
    /// Adónde manda la respuesta.
    pub callback_url: &'a str,
    pub email_attribute: &'a str,
}

/// Quién ingresó, según el proveedor.
#[derive(Debug, PartialEq)]
pub struct Identity {
    pub email: String,
    pub name: String,
    /// Quién firmó y con qué identificador: una misma respuesta vale una sola vez.
    pub assertion: String,
}

/// La dirección del proveedor con el pedido de ingreso. `relay_state` vuelve con la respuesta.
pub fn request_url(entry_point: &str, provider: &Provider, relay_state: &str) -> Result<String> {
    let mut url = Url::parse(entry_point).map_err(|_| anyhow!("Invalid URL"))?;
    ensure!(matches!(url.scheme(), "http" | "https"), "Invalid URL");
    let id: String = rand::random::<[u8; 20]>()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let xml = request_xml(
        entry_point,
        provider,
        &format!("_{id}"),
        &crate::db::timestamp(OffsetDateTime::now_utc()),
    );
    let mut deflate = DeflateEncoder::new(Vec::new(), Compression::default());
    deflate.write_all(xml.as_bytes())?;
    let request = STANDARD.encode(deflate.finish()?);
    let ours = ["SAMLRequest", "RelayState"];
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .into_owned()
        .filter(|(name, _)| !ours.contains(&name.as_str()))
        .collect();
    url.query_pairs_mut()
        .clear()
        .extend_pairs(kept)
        .append_pair("SAMLRequest", &request)
        .append_pair("RelayState", relay_state);
    Ok(url.into())
}

fn request_xml(entry_point: &str, provider: &Provider, id: &str, at: &str) -> String {
    let mut xml = format!(r#"<?xml version="1.0"?><samlp:AuthnRequest xmlns:samlp="{PROTOCOL}""#);
    for (name, value) in [
        ("ID", id),
        ("Version", "2.0"),
        ("IssueInstant", at),
        (
            "ProtocolBinding",
            "urn:oasis:names:tc:SAML:2.0:bindings:HTTP-POST",
        ),
        ("Destination", entry_point),
        ("AssertionConsumerServiceURL", provider.callback_url),
    ] {
        xml.push(' ');
        xml.push_str(name);
        write_value(value, &mut xml);
    }
    let issuer = provider
        .audience
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    xml + &format!(
        r#"><saml:Issuer xmlns:saml="{ASSERTION}">{issuer}</saml:Issuer><samlp:NameIDPolicy xmlns:samlp="{PROTOCOL}" AllowCreate="true" Format="urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress"/><samlp:RequestedAuthnContext xmlns:samlp="{PROTOCOL}" Comparison="exact"><saml:AuthnContextClassRef xmlns:saml="{ASSERTION}">urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></samlp:RequestedAuthnContext></samlp:AuthnRequest>"#
    )
}

/// Comprueba la respuesta que trajo el navegador y dice quién es.
///
/// La firma tiene que estar en la aserción. La de la respuesta entera es optativa, porque Entra no la pone;
/// pero si está, también tiene que valer.
pub fn read_response(encoded: &str, provider: &Provider, now: OffsetDateTime) -> Result<Identity> {
    let encoded: String = encoded.split_ascii_whitespace().collect();
    let xml = STANDARD
        .decode(encoded)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .context("Not a valid SAML response")?;
    let doc = parse(&xml)?;
    let response = doc.root_element();
    ensure!(
        response.has_tag_name((PROTOCOL, "Response")),
        "Unknown SAML response message"
    );
    check_status(response)?;
    if let Some(destination) = response.attribute("Destination").filter(|d| !d.is_empty()) {
        check_address(destination, provider)?;
    }

    // Por nombre local, para contar también una aserción de otro espacio de nombres.
    let assertions: Vec<_> = response
        .children()
        .filter(|n| matches!(n.tag_name().name(), "Assertion" | "EncryptedAssertion"))
        .collect();
    let assertion = match assertions[..] {
        [] => bail!("Missing SAML assertion"),
        [one] if one.has_tag_name((ASSERTION, "Assertion")) => one,
        [_] => bail!("No decryption key for encrypted SAML response"),
        _ => bail!("Invalid signature: multiple assertions"),
    };
    let keys = keys(provider.certificates);
    ensure!(
        !keys.is_empty(),
        "The identity provider's signing certificate is missing or not usable"
    );
    if is_signed(response) {
        verified(response, &keys).context("Invalid document signature")?;
    }
    ensure!(is_signed(assertion), "Invalid signature");
    // De acá en más, nada sale del documento recibido: solo de lo que cubrió la firma.
    let signed = verified(assertion, &keys)?;
    read_assertion(parse(&signed)?.root_element(), provider, now)
}

fn code_of<'a, 'i>(node: Node<'a, 'i>) -> Option<(Node<'a, 'i>, &'a str)> {
    let code = children(node, PROTOCOL, "StatusCode").next()?;
    Some((code, code.attribute("Value").unwrap_or_default()))
}

fn check_status(response: Node) -> Result<()> {
    let Some(status) = children(response, PROTOCOL, "Status").next() else {
        return Ok(());
    };
    let Some((code, value)) = code_of(status).filter(|(_, value)| *value != SUCCESS) else {
        return Ok(());
    };
    let last = |value: &str| value.rsplit(':').next().unwrap_or_default().to_owned();
    let detail = children(status, PROTOCOL, "StatusMessage")
        .next()
        .map(text_of)
        .filter(|message| !message.is_empty())
        .or_else(|| code_of(code).map(|(_, value)| last(value)))
        .unwrap_or_else(|| "unspecified".into());
    bail!("SAML provider returned {} error: {detail}", last(value));
}

fn check_address(address: &str, provider: &Provider) -> Result<()> {
    let same = match (Url::parse(address), Url::parse(provider.callback_url)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    ensure!(
        same,
        "The SAML response is for {address}, but this Kravn answers at {}. Check the public URL in the settings and the reply URL at the identity provider",
        provider.callback_url
    );
    Ok(())
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> Option<Node<'a, 'i>> {
    children(node, ASSERTION, name).next()
}

/// Dentro de `NotBefore` y `NotOnOrAfter`, sin margen, como el TS. El fin es obligatorio.
fn check_window(node: Node, now: OffsetDateTime) -> Result<()> {
    let date = |name: &str| -> Result<Option<OffsetDateTime>> {
        let Some(text) = node.attribute(name) else {
            return Ok(None);
        };
        OffsetDateTime::parse(text, &Rfc3339)
            .map(Some)
            .map_err(|_| anyhow!("Error parsing {name}: '{text}' is not a valid date"))
    };
    if date("NotBefore")?.is_some_and(|start| now < start) {
        bail!("SAML assertion not yet valid");
    }
    match date("NotOnOrAfter")? {
        None => bail!("The SAML assertion does not say until when it is valid"),
        Some(end) if now >= end => bail!("SAML assertion expired: clocks skewed too much"),
        Some(_) => Ok(()),
    }
}

fn read_assertion(assertion: Node, provider: &Provider, now: OffsetDateTime) -> Result<Identity> {
    let issuer = child(assertion, "Issuer").map(text_of).unwrap_or_default();
    // Hay proveedores que firman con las mismas claves para todos sus clientes: el emisor los distingue.
    if !provider.issuer.is_empty() && issuer != provider.issuer {
        bail!(
            "Unknown SAML issuer. Expected: {} Received: {issuer}",
            provider.issuer
        );
    }

    let mut conditions = children(assertion, ASSERTION, "Conditions");
    let (Some(conditions), None) = (conditions.next(), conditions.next()) else {
        bail!("Unable to process multiple conditions in SAML assertion, or it has none");
    };
    check_window(conditions, now)?;
    let audiences: Vec<_> = children(conditions, ASSERTION, "AudienceRestriction").collect();
    ensure!(
        !audiences.is_empty(),
        "SAML assertion has no AudienceRestriction"
    );
    for restriction in audiences {
        let names: Vec<_> = children(restriction, ASSERTION, "Audience")
            .map(text_of)
            .collect();
        ensure!(
            names.iter().any(|name| name == provider.audience),
            "SAML assertion audience mismatch. Expected: {} Received: {}",
            provider.audience,
            names.join(", ")
        );
    }

    let subject = child(assertion, "Subject").context("The SAML assertion has no subject")?;
    let mut refused = None;
    let confirmed = children(subject, ASSERTION, "SubjectConfirmation")
        .filter(|c| c.attribute("Method") == Some(BEARER))
        .filter_map(|c| child(c, "SubjectConfirmationData"))
        .any(|data| {
            let recipient = data.attribute("Recipient");
            let check = check_window(data, now)
                .and_then(|()| recipient.map_or(Ok(()), |r| check_address(r, provider)));
            check.map_err(|error| refused = Some(error)).is_ok()
        });
    if !confirmed {
        return Err(refused.unwrap_or_else(|| {
            anyhow!(
                "No valid subject confirmation found among those available in the SAML assertion"
            )
        }));
    }

    let id = assertion.attribute("ID").unwrap_or_default();
    let (email, name) = person(assertion, subject, provider.email_attribute)?;
    Ok(Identity {
        email,
        name,
        assertion: format!("{issuer} {id}"),
    })
}

/// El correo y el nombre, de los atributos que usan los distintos proveedores.
fn person(assertion: Node, subject: Node, email_attribute: &str) -> Result<(String, String)> {
    let attributes: Vec<_> = children(assertion, ASSERTION, "AttributeStatement")
        .flat_map(|s| children(s, ASSERTION, "Attribute"))
        .collect();
    let name_id = child(subject, "NameID").map(text_of).unwrap_or_default();
    let find = |name: &str| -> Result<Option<String>> {
        if name == "nameID" && !name_id.is_empty() {
            return Ok(Some(name_id.clone()));
        }
        let Some(attribute) = attributes
            .iter()
            .find(|a| a.attribute("Name") == Some(name))
        else {
            return Ok(None);
        };
        let values: Vec<_> = children(*attribute, ASSERTION, "AttributeValue").collect();
        let text = match values[..] {
            [] => return Ok(None),
            [one] if !one.children().any(|n| n.is_element()) => text_of(one),
            // Elegir uno sería adivinar quién ingresa.
            _ => bail!("The SAML attribute '{name}' does not have a single text value"),
        };
        Ok(Some(text.trim().to_owned()).filter(|t| !t.is_empty()))
    };
    let first = |names: &[&str]| -> Result<Option<String>> {
        for name in names {
            if let Some(value) = find(name)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    };
    let email = first(&[
        email_attribute,
        "email",
        "mail",
        "urn:oid:0.9.2342.19200300.100.1.3",
        "nameID",
    ])?
    .map(|email| email.trim().to_owned())
    .filter(|email| !email.is_empty())
    .context("SAML assertion did not include an email.")?;
    let name = first(&["displayName", "cn"])?.unwrap_or_else(|| email.clone());
    Ok((email, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const CALLBACK: &str = "https://kravn.example/api/auth/sso/saml/callback";

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../tests/fixtures/saml.json")).unwrap()
    }

    /// Lo que acepta node-saml se acepta, con los mismos datos, salvo donde `stricter` dice por qué no. Lo
    /// que rechaza se rechaza siempre.
    #[test]
    fn the_same_responses_are_accepted_as_with_node_saml() {
        let vectors = vectors();
        let now = OffsetDateTime::parse(vectors["now"].as_str().unwrap(), &Rfc3339).unwrap();
        let certificates: Vec<_> = vectors["certs"].as_array().unwrap().iter().collect();
        let certificates: Vec<_> = certificates.iter().map(|c| c.as_str().unwrap()).collect();
        let certificates = certificates.join("\n");
        let cases = vectors["cases"].as_array().unwrap();
        assert!(cases.len() > 60);
        for case in cases {
            let name = &case["name"];
            let provider = Provider {
                audience: "kravn",
                issuer: case["idpIssuer"].as_str().unwrap_or_default(),
                certificates: case["cert"].as_str().unwrap_or(&certificates),
                callback_url: CALLBACK,
                email_attribute: case["emailAttribute"].as_str().unwrap_or("email"),
            };
            let got = read_response(case["response"].as_str().unwrap(), &provider, now);
            match (case.get("accepted"), case.get("stricter")) {
                (Some(expected), None) => {
                    let got = got.unwrap_or_else(|error| panic!("{name}: {error:#}"));
                    assert_eq!(got.email, expected["email"], "{name}");
                    assert_eq!(got.name, expected["name"], "{name}");
                }
                _ => assert!(got.is_err(), "{name}: se aceptó {got:?}"),
            }
        }
    }

    #[test]
    fn the_request_escapes_what_the_operator_wrote() {
        let provider = Provider {
            audience: "a<b>&\"c",
            issuer: "",
            certificates: "",
            callback_url: "https://k.example/?a=\"&b",
            email_attribute: "email",
        };
        let xml = request_xml("https://idp.example/?x=1&y=2", &provider, "_1", "2026");
        let doc = parse(&xml).unwrap();
        let root = doc.root_element();
        assert_eq!(
            root.attribute("Destination"),
            Some("https://idp.example/?x=1&y=2")
        );
        assert_eq!(
            root.attribute("AssertionConsumerServiceURL"),
            Some(provider.callback_url)
        );
        assert_eq!(text_of(child(root, "Issuer").unwrap()), provider.audience);

        let url =
            request_url("https://idp.example/?x=1&SAMLRequest=viejo", &provider, "r").unwrap();
        assert!(url.starts_with("https://idp.example/?x=1&SAMLRequest=") && !url.contains("viejo"));
        assert!(url.ends_with("&RelayState=r"));
        assert!(request_url("javascript:alert(1)", &provider, "").is_err());
    }
}
