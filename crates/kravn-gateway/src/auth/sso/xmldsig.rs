//! Firmas XML, lo justo para SAML: RSA, una sola referencia, y al elemento que contiene la firma.
//!
//! Un documento firmado se puede reacomodar para que la firma siga valiendo y se lea otra cosa. Por eso
//! `verified` no contesta sí o no: devuelve el texto exacto que cubrió la firma, y quien llama lee solo eso.

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use roxmltree::{Document, Node, NodeId, ParsingOptions};
use rsa::pkcs1v15::{Signature, VerifyingKey};
use rsa::sha2::{Digest, Sha256, Sha512};
use rsa::signature::Verifier;
use rsa::traits::PublicKeyParts;
use rsa::PublicKey;
use sha1::Sha1;
use std::collections::{BTreeMap, BTreeSet};
use subtle::ConstantTimeEq;
use x509_cert::der::{referenced::OwnedToRef, Decode};
use x509_cert::Certificate;

const DSIG: &str = "http://www.w3.org/2000/09/xmldsig#";
const ENVELOPED: &str = "http://www.w3.org/2000/09/xmldsig#enveloped-signature";
const C14N: &str = "http://www.w3.org/TR/2001/REC-xml-c14n-20010315";
const EXCLUSIVE_C14N: &str = "http://www.w3.org/2001/10/xml-exc-c14n#";

/// Topes de lo que manda alguien sin identificar. Cada elemento que declara un espacio de nombres copia los
/// que hereda: sin límite, un documento chico agota la memoria.
const MAX_NODES: u32 = 100_000;
/// El analizador compara cada atributo con los demás de su elemento. Se cuentan los `=`, que son más.
const MAX_ATTRIBUTES: usize = 20_000;
const MAX_NAMESPACES: usize = 4_000;
const MAX_DEPTH: usize = 100;
const MAX_IN_SCOPE: usize = 64;
/// Una firma de SAML no pasa de unos quince elementos.
const MAX_SIGNED_INFO: usize = 200;

/// Sin DTD, que permite entidades, ni instrucciones de proceso, que SAML no usa.
pub fn parse(text: &str) -> Result<Document<'_>> {
    let declared = text.matches("xmlns").count();
    ensure!(
        declared <= MAX_NAMESPACES && text.matches('=').count() <= MAX_ATTRIBUTES,
        "The XML document is too complex"
    );
    let options = ParsingOptions {
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let doc = Document::parse_with_options(text, options)
        .map_err(|error| anyhow!("Not a valid XML document: {error}"))?;
    ensure!(
        !doc.descendants().any(|n| n.is_pi()),
        "Processing instructions are not allowed"
    );
    // La forma canónica recorre los que hereda cada elemento, y se calcula antes de saber quién firmó.
    ensure!(
        !doc.descendants()
            .any(|n| n.namespaces().len() > MAX_IN_SCOPE),
        "The XML document is too complex"
    );
    Ok(doc)
}

pub fn children<'a, 'i: 'a>(
    node: Node<'a, 'i>,
    namespace: &'a str,
    name: &'a str,
) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(move |n| n.has_tag_name((namespace, name)))
}

/// Exactamente uno: de dos con el mismo nombre no se puede saber cuál lee el otro lado.
fn only<'a, 'i>(node: Node<'a, 'i>, name: &'a str) -> Result<Node<'a, 'i>> {
    let mut found = children(node, DSIG, name);
    match (found.next(), found.next()) {
        (Some(node), None) => Ok(node),
        _ => bail!("Invalid signature: expected exactly one {name}"),
    }
}

/// Todo el texto directo. Un comentario en el medio lo parte en dos nodos: leer solo el primero convertiría
/// `ana@b.co<!---->.otro.com` en `ana@b.co`.
pub fn text_of(node: Node) -> String {
    node.children()
        .filter(|n| n.is_text())
        .filter_map(|n| n.text())
        .collect()
}

fn algorithm<'a>(node: Node<'a, '_>) -> &'a str {
    node.attribute("Algorithm").unwrap_or_default()
}

fn decode(text: &str) -> Result<Vec<u8>> {
    let text: String = text.split_ascii_whitespace().collect();
    STANDARD
        .decode(text)
        .context("Invalid signature: bad base64")
}

pub fn is_signed(element: Node) -> bool {
    children(element, DSIG, "Signature").next().is_some()
}

/// Las claves de los certificados del proveedor, uno por línea en base64. Suele publicar varios, para poder
/// cambiar de clave sin cortar el servicio. Los que no sirven se saltean. La fecha del certificado no se
/// mira: vale el que cargó el operador, y muchos proveedores firman con uno vencido.
pub fn keys(certificates: &str) -> Vec<PublicKey> {
    let key = |line: &str| -> Option<PublicKey> {
        let certificate = Certificate::from_der(&decode(line).ok()?).ok()?;
        let info = certificate.tbs_certificate().subject_public_key_info();
        let key = PublicKey::try_from(info.owned_to_ref()).ok()?;
        (key.n().bit_width() >= 2048).then_some(key)
    };
    certificates.lines().filter_map(key).collect()
}

/// Comprueba la firma de `element` con alguna de las claves, y devuelve el texto que cubrió, sin la firma.
pub fn verified(element: Node, keys: &[PublicKey]) -> Result<String> {
    let signature = only(element, "Signature")?;
    let info = only(signature, "SignedInfo")?;
    // Esta parte se procesa antes de saber quién la firmó.
    ensure!(
        info.descendants().count() <= MAX_SIGNED_INFO,
        "Invalid signature: SignedInfo is too large"
    );
    let method = Inclusive::from(only(info, "CanonicalizationMethod")?)?;
    let signed = canonical(info, None, &method)?;
    let value = decode(&text_of(only(signature, "SignatureValue")?))?;
    let value = Signature::try_from(value.as_slice()).context("Invalid signature")?;
    let kind = algorithm(only(info, "SignatureMethod")?);
    let mut valid = false;
    for key in keys {
        valid |= signed_by(key, kind, signed.as_bytes(), &value)?;
    }
    ensure!(valid, "Invalid signature");

    let reference = only(info, "Reference")?;
    let id = element.attribute("ID").unwrap_or_default();
    let uri = reference.attribute("URI").unwrap_or_default();
    ensure!(
        !id.is_empty() && uri.strip_prefix('#') == Some(id),
        "Invalid signature: it does not refer to the element that contains it"
    );
    let same_id = |n: &Node| {
        ["ID", "Id", "id"]
            .iter()
            .any(|a| n.attribute(*a) == Some(id))
    };
    ensure!(
        element.document().descendants().filter(same_id).count() == 1,
        "Invalid signature: ID cannot refer to more than one element"
    );

    let transforms = only(reference, "Transforms")?;
    let transforms: Vec<_> = transforms.children().filter(Node::is_element).collect();
    let method = match transforms[..] {
        [first] if algorithm(first) == ENVELOPED => Inclusive::All,
        [first, second] if algorithm(first) == ENVELOPED => Inclusive::from(second)?,
        _ => bail!("Invalid signature: unsupported transforms"),
    };
    let content = canonical(element, Some(signature.id()), &method)?;
    let digest = match algorithm(only(reference, "DigestMethod")?) {
        "http://www.w3.org/2000/09/xmldsig#sha1" => Sha1::digest(&content).to_vec(),
        "http://www.w3.org/2001/04/xmlenc#sha256" => Sha256::digest(&content).to_vec(),
        "http://www.w3.org/2001/04/xmlenc#sha512" => Sha512::digest(&content).to_vec(),
        other => bail!("hash algorithm '{other}' is not supported"),
    };
    let expected = decode(&text_of(only(reference, "DigestValue")?))?;
    ensure!(bool::from(digest.ct_eq(&expected)), "Invalid signature");
    Ok(content)
}

/// Solo RSA: una firma con clave compartida (HMAC) usaría como secreto el certificado, que es público.
/// SHA-1 se acepta porque todavía hay proveedores que firman así.
fn signed_by(key: &PublicKey, kind: &str, text: &[u8], value: &Signature) -> Result<bool> {
    let key = key.clone();
    Ok(match kind {
        "http://www.w3.org/2001/04/xmldsig-more#rsa-sha256" => {
            VerifyingKey::<Sha256>::new(key).verify(text, value)
        }
        "http://www.w3.org/2001/04/xmldsig-more#rsa-sha512" => {
            VerifyingKey::<Sha512>::new(key).verify(text, value)
        }
        "http://www.w3.org/2000/09/xmldsig#rsa-sha1" => {
            VerifyingKey::<Sha1>::new(key).verify(text, value)
        }
        other => bail!("signature algorithm '{other}' is not supported"),
    }
    .is_ok())
}

/// Qué espacios de nombres se escriben aunque el elemento no los use. Es lo único que distingue a las dos
/// formas canónicas que se aceptan. El prefijo vacío es el espacio por defecto.
enum Inclusive {
    /// Canonical XML 1.0.
    All,
    /// Exclusive XML Canonicalization 1.0, con su `PrefixList`.
    Only(Vec<String>),
}

impl Inclusive {
    fn from(method: Node) -> Result<Self> {
        match algorithm(method) {
            C14N => Ok(Self::All),
            EXCLUSIVE_C14N => {
                let lists = children(method, EXCLUSIVE_C14N, "InclusiveNamespaces");
                let lists = lists.filter_map(|n| n.attribute("PrefixList"));
                let prefixes = lists.flat_map(str::split_whitespace);
                let prefixes = prefixes.map(|p| if p == "#default" { "" } else { p });
                Ok(Self::Only(prefixes.map(str::to_owned).collect()))
            }
            other => bail!("canonicalization algorithm '{other}' is not supported"),
        }
    }

    fn contains(&self, prefix: &str) -> bool {
        match self {
            Self::All => true,
            Self::Only(list) => list.iter().any(|p| p == prefix),
        }
    }
}

/// La forma canónica de un elemento, sin comentarios. Los atributos `xml:` de afuera del elemento, que la
/// forma inclusiva hereda, no se agregan: con ellos la firma no coincide y se rechaza.
fn canonical(node: Node, skip: Option<NodeId>, inclusive: &Inclusive) -> Result<String> {
    let mut out = String::new();
    write_element(node, skip, inclusive, &BTreeMap::new(), 0, &mut out)?;
    Ok(out)
}

fn prefix_of(qname: &str) -> &str {
    qname.split_once(':').map_or("", |(prefix, _)| prefix)
}

/// `declared` es lo que ya escribieron los elementos de afuera.
fn write_element<'a>(
    node: Node<'a, '_>,
    skip: Option<NodeId>,
    inclusive: &Inclusive,
    declared: &BTreeMap<&'a str, &'a str>,
    depth: usize,
    out: &mut String,
) -> Result<()> {
    ensure!(depth < MAX_DEPTH, "The XML document is too complex");
    // El árbol no guarda los prefijos, y la forma canónica los conserva: se leen del original.
    let source: &'a str = node.document().input_text();
    let tag = source[node.range()].trim_start_matches('<');
    let end = tag.find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>');
    let tag = &tag[..end.context("malformed element")?];

    let mut attributes: Vec<_> = node
        .attributes()
        .map(|a| {
            let qname = &source[a.range_qname()];
            let order = (a.namespace().unwrap_or_default(), a.name());
            (order, qname, a.value())
        })
        .collect();
    attributes.sort_unstable();

    let mut wanted = BTreeSet::from([prefix_of(tag)]);
    let used = attributes.iter().map(|(_, qname, _)| prefix_of(qname));
    wanted.extend(used.filter(|p| !p.is_empty()));
    let in_scope = node.namespaces().map(|n| n.name().unwrap_or_default());
    wanted.extend(in_scope.filter(|p| inclusive.contains(p)));
    wanted.remove("xml");

    out.push('<');
    out.push_str(tag);
    let mut declared = declared.clone();
    for prefix in wanted {
        let name = Some(prefix).filter(|p| !p.is_empty());
        let uri = node.lookup_namespace_uri(name).unwrap_or_default();
        if declared.get(prefix).copied().unwrap_or_default() == uri {
            continue;
        }
        declared.insert(prefix, uri);
        out.push_str(" xmlns");
        if !prefix.is_empty() {
            out.push(':');
            out.push_str(prefix);
        }
        write_value(uri, out);
    }
    for (_, qname, value) in attributes {
        out.push(' ');
        out.push_str(qname);
        write_value(value, out);
    }
    out.push('>');
    for child in node.children().filter(|n| Some(n.id()) != skip) {
        if child.is_element() {
            write_element(child, skip, inclusive, &declared, depth + 1, out)?;
        } else if child.is_text() {
            for c in child.text().unwrap_or_default().chars() {
                match c {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '\r' => out.push_str("&#xD;"),
                    c => out.push(c),
                }
            }
        }
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
    Ok(())
}

/// El valor de un atributo, con el `=` y las comillas.
pub fn write_value(value: &str, out: &mut String) {
    out.push_str("=\"");
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_canonical_form_matches_libxml2() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/fixtures/saml.json")).unwrap();
        for case in vectors["canonical"].as_array().unwrap() {
            let doc = parse(case["xml"].as_str().unwrap()).unwrap();
            let form = |inclusive| canonical(doc.root_element(), None, &inclusive).unwrap();
            assert_eq!(form(Inclusive::Only(vec![])), case["exclusive"], "{case}");
            assert_eq!(form(Inclusive::All), case["inclusive"], "{case}");
        }
    }

    #[test]
    fn a_hostile_document_is_refused_without_burning_the_server() {
        let namespaces =
            |n: usize| -> String { (0..n).map(|i| format!(" xmlns:p{i}=\"urn:{i}\"")).collect() };
        for (what, xml) in [
            (
                "entidades",
                "<!DOCTYPE a [<!ENTITY b 'x'>]><a>&b;</a>".into(),
            ),
            ("DTD", "<!DOCTYPE a><a/>".into()),
            ("instrucciones", "<a><?php x?></a>".into()),
            (
                "espacios",
                format!("<a{}/>", namespaces(MAX_NAMESPACES + 1)),
            ),
            (
                "heredados",
                format!("<a{}><b/></a>", namespaces(MAX_IN_SCOPE + 1)),
            ),
            (
                "atributos",
                format!(
                    "<a{}/>",
                    (0..=MAX_ATTRIBUTES)
                        .map(|i| format!(" a{i}=''"))
                        .collect::<String>()
                ),
            ),
            (
                "elementos",
                format!("<a>{}</a>", "<b/>".repeat(MAX_NODES as usize)),
            ),
        ] {
            assert!(parse(&xml).is_err(), "{what}");
        }

        // La profundidad se corta al escribir la forma canónica, que es la que usa la pila.
        let deep = format!("{}{}", "<a>".repeat(20_000), "</a>".repeat(20_000));
        if let Ok(doc) = parse(&deep) {
            assert!(canonical(doc.root_element(), None, &Inclusive::All).is_err());
        }
    }

    #[test]
    fn a_huge_signed_info_is_not_processed() {
        let info = "<b/>".repeat(MAX_SIGNED_INFO + 1);
        let xml = format!(
            r#"<a ID="x"><Signature xmlns="{DSIG}"><SignedInfo>{info}</SignedInfo></Signature></a>"#
        );
        let doc = parse(&xml).unwrap();
        let error = verified(doc.root_element(), &[]).unwrap_err().to_string();
        assert!(error.contains("too large"), "{error}");
    }
}
