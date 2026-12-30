//! Los campos secretos de la configuración de un plugin: cifrados al guardar, y nunca de vuelta en el panel.

use super::sdk::{Config, Manifest};
use crate::crypto::Encryptor;
use anyhow::Result;
use serde_json::{Map, Value};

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

/// Lo que se guarda. Un secreto que viene vacío conserva el anterior.
pub fn seal(
    crypto: &Encryptor,
    manifest: &Manifest,
    mut new: Config,
    stored: &Config,
) -> Result<Config> {
    for name in secrets(manifest) {
        match new.get(name) {
            Some(Value::String(text)) if !text.is_empty() => {
                let sealed = crypto.encrypt(text)?;
                new.insert(name.into(), sealed.into());
            }
            _ => match stored.get(name) {
                Some(previous) => {
                    new.insert(name.into(), previous.clone());
                }
                None => {
                    new.remove(name);
                }
            },
        }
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

        let edited = config(json!({ "url": "b", "key": "" }));
        let stored = seal(&crypto, &manifest, edited, &stored).unwrap();
        let expected = config(json!({ "url": "b", "key": "s3creto" }));
        assert_eq!(open(&crypto, &manifest, &stored), expected);

        let (shown, set) = mask(&manifest, &stored);
        assert_eq!(
            Value::Object(shown),
            json!({ "url": "b", "key": "", "other": "" })
        );
        assert_eq!(Value::Object(set), json!({ "key": true, "other": false }));
        let wrong = open(&Encryptor::new("otra"), &manifest, &stored);
        assert_eq!(wrong["key"], "");
    }
}
