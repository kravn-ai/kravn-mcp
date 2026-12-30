//! Lo que dice el nombre de un campo sobre lo que lleva: una credencial, o a dónde va el pedido.

use super::native_hooks::secrets::KNOWN;

/// Las palabras de un nombre, en minúscula: `apiKey`, `API_KEY` y `api-key` son `api` y `key`.
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut out = vec![String::new()];
    for (i, c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| chars[i]);
        let after_lower = before.is_some_and(|b| b.is_lowercase() || b.is_ascii_digit());
        // En `APIKey`, la `K` ya es de la palabra que sigue.
        let last_of_many = before.is_some_and(char::is_uppercase)
            && chars.get(i + 1).is_some_and(|next| next.is_lowercase());
        if !c.is_alphanumeric() || c.is_uppercase() && (after_lower || last_of_many) {
            out.push(String::new());
        }
        if c.is_alphanumeric() {
            let word = out.last_mut().expect("siempre hay una");
            word.extend(c.to_lowercase());
        }
    }
    out.retain(|word| !word.is_empty());
    out
}

/// Alcanza con que una palabra termine así: `clientsecret`, `accesstokens`.
const SECRET_ENDINGS: [&str; 13] = [
    "secret",
    "secrets",
    "token",
    "tokens",
    "password",
    "passwords",
    "passwd",
    "passphrase",
    "credential",
    "credentials",
    "apikey",
    "accesskey",
    "privatekey",
];
const SECRET_WORDS: [&str; 10] = [
    "pass",
    "pwd",
    "passcode",
    "auth",
    "authorization",
    "authentication",
    "cookie",
    "bearer",
    "jwt",
    "otp",
];
/// Una clave sola puede ser la de una incidencia o la de un diccionario. Con una de estas adelante, no.
const KEY_OF: [&str; 16] = [
    "access",
    "account",
    "api",
    "auth",
    "client",
    "deploy",
    "encryption",
    "license",
    "master",
    "private",
    "secret",
    "service",
    "shared",
    "signing",
    "ssh",
    "storage",
];

/// `apiKey` y `Authorization` llevan una credencial. `author` y `issueKey`, no.
pub fn is_secret(name: &str) -> bool {
    let words = words(name);
    let known = |word: &String| {
        SECRET_WORDS.contains(&word.as_str()) || SECRET_ENDINGS.iter().any(|e| word.ends_with(e))
    };
    let key = |pair: &[String]| {
        KEY_OF.contains(&pair[0].as_str()) && matches!(pair[1].as_str(), "key" | "keys")
    };
    words.iter().any(known) || words.windows(2).any(key)
}

/// Si un encabezado, una variable de entorno o un dato de un pedido parece una credencial, por su nombre o por lo que
/// dice. Es para lo que se muestra o se anota: ahí tapar de más no molesta.
pub fn holds_secret(name: &str, text: &str) -> bool {
    let sign_in = ["bearer ", "basic "].iter().any(|kind| {
        let start = text.trim_start().get(..kind.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(kind))
    });
    // La contraseña de una dirección de base de datos.
    let in_address = text
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .is_some_and(|host| host.contains('@'));
    !text.is_empty()
        && (name.to_lowercase().contains("key")
            || is_secret(name)
            || sign_in
            || in_address
            || KNOWN.iter().any(|known| known.is_match(text)))
}

/// `baseUrl`, `host` y `apiServer` dicen a qué servidor va el pedido.
pub fn is_target(name: &str) -> bool {
    const ENDINGS: [&str; 7] = [
        "url", "urls", "uri", "host", "hostname", "domain", "endpoint",
    ];
    const WORDS: [&str; 10] = [
        "address", "base", "gateway", "hosts", "instance", "origin", "port", "proxy", "server",
        "site",
    ];
    words(name).iter().any(|word| {
        WORDS.contains(&word.as_str()) || ENDINGS.iter().any(|ending| word.ends_with(ending))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_tells_a_credential_from_something_else() {
        for name in [
            "password",
            "dbPassword",
            "SMTP_PASS",
            "apiKey",
            "API_KEY",
            "APIKey",
            "x-api-key",
            "apikey",
            "clientSecret",
            "client_secrets",
            "accessToken",
            "Authorization",
            "proxy-authorization",
            "auth",
            "credentials",
            "privateKey",
            "secretKey",
            "Set-Cookie",
            "sshKey",
            "ACCESS_KEY_ID",
        ] {
            assert!(is_secret(name), "{name}");
        }
        for name in [
            "author",
            "authors",
            "coauthor",
            "authority",
            "key",
            "issueKey",
            "project_key",
            "keyword",
            "monkey",
            "compass",
            "bypass",
            "secretary",
            "",
            "título",
        ] {
            assert!(!is_secret(name), "{name}");
        }
    }

    #[test]
    fn a_name_tells_where_a_request_goes() {
        for name in [
            "url",
            "baseUrl",
            "baseURL",
            "serverUrl",
            "apiServer",
            "host",
            "db_host",
            "port",
            "endpoint",
            "subdomain",
            "webhookUrl",
            "site",
        ] {
            assert!(is_target(name), "{name}");
        }
        for name in [
            "email",
            "database",
            "db",
            "report",
            "support",
            "tenantId",
            "billingExportTable",
            "caCert",
            "namespace",
            "mode",
        ] {
            assert!(!is_target(name), "{name}");
        }
    }
}
