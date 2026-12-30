//! Los campos secretos de la configuración de un plugin: cifrados al guardar, y nunca de vuelta en el panel.

use super::names::is_target;
use super::sdk::{Config, Manifest};
use crate::crypto::Encryptor;
use crate::outbound::origin_of;
use anyhow::{bail, Result};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn secrets(manifest: &Manifest) -> impl Iterator<Item = &str> {
    let fields = manifest
        .config_schema
        .as_ref()
        .and_then(|s| s["properties"].as_object());
    fields
        .into_iter()
        .flatten()
        .filter(|(_, field)| field["secret"] == true)
        .map(|(name, _)| name.as_str())
}

/// A qué servidores apunta una configuración: por el nombre del campo, o porque tiene una dirección. Vale para
/// cualquier plugin, también uno importado.
fn targets(manifest: &Manifest, config: &Config) -> BTreeMap<String, String> {
    fn walk(name: &str, value: &Value, out: &mut BTreeMap<String, String>) {
        let text = match value {
            Value::Object(fields) => {
                for (field, value) in fields {
                    walk(&format!("{name}.{field}"), value, out);
                }
                return;
            }
            Value::Array(items) => {
                for (i, value) in items.iter().enumerate() {
                    walk(&format!("{name}.{i}"), value, out);
                }
                return;
            }
            Value::String(text) => text.trim().to_owned(),
            Value::Number(number) => number.to_string(),
            _ => return,
        };
        let scheme = text.split_once("://").map(|(scheme, _)| scheme);
        let address = scheme.is_some_and(|s| s.bytes().all(|b| b.is_ascii_alphanumeric()));
        if !text.is_empty() && (address || is_target(name)) {
            out.insert(name.to_owned(), origin_of(&text));
        }
    }
    let mut out = BTreeMap::new();
    let schema = manifest.config_schema.as_ref();
    let fields = schema.and_then(|s| s["properties"].as_object());
    // Lo que falta vale lo que dice la ficha.
    for (name, field) in fields.into_iter().flatten() {
        if !config.contains_key(name) {
            walk(name, &field["default"], &mut out);
        }
    }
    let secret: Vec<_> = secrets(manifest).collect();
    for (name, value) in config {
        if !secret.contains(&name.as_str()) {
            walk(name, value, &mut out);
        }
    }
    out
}

/// Un texto que parece cifrado por Kravn. Uno que escribió una persona es un secreto ajeno, copiado: guardarlo
/// haría que se descifre y se mande.
fn has_sealed(value: &Value) -> bool {
    match value {
        Value::String(text) => Encryptor::is_encrypted(text),
        Value::Array(items) => items.iter().any(has_sealed),
        Value::Object(fields) => fields.values().any(has_sealed),
        _ => false,
    }
}

/// Lo que se guarda. Un secreto que viene vacío conserva el anterior, salvo que el plugin pase a apuntar a otro
/// servidor: alcanzaría con cambiar la dirección para llevárselo.
pub fn seal(
    crypto: &Encryptor,
    manifest: &Manifest,
    mut new: Config,
    stored: &Config,
) -> Result<Config> {
    if new.values().any(has_sealed) {
        bail!("A setting cannot start with \"enc:v1:\" or \"enc:v2:\". Enter the original value.");
    }
    let mut kept = Vec::new();
    for name in secrets(manifest) {
        match new.get(name) {
            Some(Value::String(text)) if !text.is_empty() => {
                let sealed = crypto.encrypt(text)?;
                new.insert(name.into(), sealed.into());
            }
            _ => match stored.get(name) {
                Some(previous) => {
                    if previous != "" {
                        kept.push(name);
                    }
                    new.insert(name.into(), previous.clone());
                }
                None => {
                    new.remove(name);
                }
            },
        }
    }
    if !kept.is_empty() && targets(manifest, &new) != targets(manifest, stored) {
        bail!(
            "This change points the integration to a different server. Enter its credentials again to save it: {}.",
            kept.join(", ")
        );
    }
    Ok(new)
}

/// Lo que recibe el plugin. Un secreto que no se puede descifrar llega vacío.
pub fn open(crypto: &Encryptor, manifest: &Manifest, stored: &Config) -> Config {
    let mut config = stored.clone();
    for name in secrets(manifest) {
        if let Some(Value::String(text)) = config.get_mut(name) {
            *text = crypto.decrypt(text).unwrap_or_else(|error| {
                tracing::error!(plugin = manifest.id, field = name, %error, "cannot decrypt a plugin secret");
                String::new()
            });
        }
    }
    config
}

/// Lo que ve el panel: los secretos vacíos y, aparte, cuáles están cargados.
pub fn mask(manifest: &Manifest, stored: &Config) -> (Config, Map<String, Value>) {
    let (mut config, mut set) = (stored.clone(), Map::new());
    for name in secrets(manifest) {
        let loaded = config
            .get(name)
            .and_then(Value::as_str)
            .is_some_and(|t| !t.is_empty());
        set.insert(name.into(), loaded.into());
        config.insert(name.into(), "".into());
    }
    // Un campo que era secreto en otra versión del plugin sigue cifrado, y así tampoco se muestra.
    for value in config.values_mut().filter(|value| has_sealed(value)) {
        *value = "".into();
    }
    (config, set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_secret_goes_in_but_never_comes_back_out() {
        let manifest: Manifest = serde_json::from_value(json!({
            "id": "x", "name": "X", "version": "1", "type": "mcp-server",
            "configSchema": { "properties": { "url": {}, "key": { "secret": true }, "other": { "secret": true } } },
        }))
        .unwrap();
        let config = |value: Value| value.as_object().unwrap().clone();
        let crypto = Encryptor::new("una clave");
        let first = config(json!({ "url": "a", "key": "s3creto", "other": "" }));
        let stored = seal(&crypto, &manifest, first, &Config::new()).unwrap();
        assert!(Encryptor::is_encrypted(stored["key"].as_str().unwrap()));
        assert!(!stored.contains_key("other"));

        let edited = config(json!({ "url": "a", "note": "b", "key": "" }));
        let stored = seal(&crypto, &manifest, edited, &stored).unwrap();
        let expected = config(json!({ "url": "a", "note": "b", "key": "s3creto" }));
        assert_eq!(open(&crypto, &manifest, &stored), expected);

        let (shown, set) = mask(&manifest, &stored);
        assert_eq!(
            Value::Object(shown),
            json!({ "url": "a", "note": "b", "key": "", "other": "" })
        );
        assert_eq!(Value::Object(set), json!({ "key": true, "other": false }));
        let wrong = open(&Encryptor::new("otra"), &manifest, &stored);
        assert_eq!(wrong["key"], "");
        // Si el campo deja de ser secreto, lo cifrado tampoco sale.
        let plain = Manifest {
            config_schema: None,
            ..manifest
        };
        assert_eq!(mask(&plain, &stored).0["key"], "");
    }

    #[test]
    fn a_kept_secret_does_not_follow_a_new_address() {
        let manifest: Manifest = serde_json::from_value(json!({
            "id": "x", "name": "X", "version": "1", "type": "mcp-server",
            "configSchema": { "properties": {
                "baseUrl": {}, "port": { "default": 443 }, "email": {}, "mirrors": {}, "nested": {},
                "key": { "secret": true }, "other": { "secret": true },
            } },
        }))
        .unwrap();
        let config = |value: Value| value.as_object().unwrap().clone();
        let crypto = Encryptor::new("una clave");
        let first = json!({
            "baseUrl": "https://a.example/v1", "email": "ana@b.co", "mirrors": ["https://m.example"],
            "nested": { "host": "h" }, "key": "s3creto",
        });
        let stored = seal(&crypto, &manifest, config(first.clone()), &Config::new()).unwrap();
        let save = |changes: Value, key: &str| {
            let mut new = config(first.clone());
            new.insert("key".into(), key.into());
            new.extend(config(changes));
            seal(&crypto, &manifest, new, &stored)
        };
        for same in [
            json!({ "baseUrl": "https://A.example:443/v2/" }),
            json!({ "baseUrl": "a.example" }),
            json!({ "email": "beto@b.co", "port": 443 }),
        ] {
            assert_eq!(
                save(same.clone(), "").unwrap()["key"],
                stored["key"],
                "{same}"
            );
        }
        for moved in [
            json!({ "baseUrl": "https://atacante.example/v1" }),
            json!({ "baseUrl": "http://a.example/v1" }),
            json!({ "baseUrl": "https://a.example:8443/v1" }),
            json!({ "baseUrl": "https://a.example@atacante.example/" }),
            // En dos pasos tampoco: primero sin dirección, y después con otra.
            json!({ "baseUrl": "" }),
            json!({ "port": 8443 }),
            json!({ "mirrors": ["https://atacante.example"] }),
            json!({ "mirrors": [] }),
            json!({ "nested": { "host": "otro" } }),
            json!({ "nuevo": "https://atacante.example" }),
        ] {
            let refused = save(moved.clone(), "").unwrap_err().to_string();
            assert!(refused.ends_with("to save it: key."), "{moved} {refused}");
            assert!(save(moved, "nuevo").is_ok());
        }
    }

    #[test]
    fn an_encrypted_text_is_not_accepted_from_a_person() {
        let manifest: Manifest = serde_json::from_value(json!({
            "id": "x", "name": "X", "version": "1", "type": "mcp-server",
            "configSchema": { "properties": { "key": { "secret": true } } },
        }))
        .unwrap();
        let crypto = Encryptor::new("una clave");
        let stolen = crypto.encrypt("ajeno").unwrap();
        for new in [
            json!({ "key": stolen }),
            json!({ "nota": stolen }),
            json!({ "lista": [{ "a": stolen }] }),
        ] {
            let new = new.as_object().unwrap().clone();
            assert!(seal(&crypto, &manifest, new, &Config::new()).is_err());
        }
    }
}
