use super::*;
use crate::config::Hidden;
use crate::db::testing::stores;
use crate::settings::Settings;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Json, Router};
use std::sync::{Arc, Mutex};

const SECRET: &str = "un-secreto-de-prueba-largo";

/// Un Vault y un Azure de mentira. "Envuelven" dando vuelta el texto.
#[derive(Default)]
struct Fake {
    /// Dirección, credencial y cuerpo de cada pedido.
    calls: Vec<(String, String, String)>,
    /// Contesta esto en vez de lo que corresponde.
    broken: Option<(u16, String)>,
}

type Shared = Arc<Mutex<Fake>>;

fn turned(text: &Value) -> String {
    text.as_str().unwrap().chars().rev().collect()
}

async fn answer(
    State(fake): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
    body: String,
) -> Response {
    let credential = ["x-vault-token", "authorization"].iter();
    let credential = credential.filter_map(|name| headers.get(*name)).next();
    let credential = credential.map_or("", |v| v.to_str().unwrap()).to_owned();
    let path = uri.to_string();
    let mut fake = fake.lock().unwrap();
    fake.calls.push((path.clone(), credential, body.clone()));
    if let Some((status, text)) = &fake.broken {
        if *status == 302 {
            return Redirect::temporary(text).into_response();
        }
        return (StatusCode::from_u16(*status).unwrap(), text.clone()).into_response();
    }
    if path.ends_with("/oauth2/v2.0/token") {
        return Json(json!({ "access_token": "token-de-entra", "expires_in": 3600 }))
            .into_response();
    }
    let body: Value = serde_json::from_str(&body).unwrap();
    Json(match path.split('/').next_back().unwrap() {
        _ if path.contains("/encrypt/") => {
            json!({ "data": { "ciphertext": format!("vault:v1:{}", turned(&body["plaintext"])) } })
        }
        _ if path.contains("/decrypt/") => {
            let wrapped = body["ciphertext"].as_str().unwrap();
            let wrapped = wrapped.strip_prefix("vault:v1:").unwrap();
            json!({ "data": { "plaintext": turned(&wrapped.into()) } })
        }
        _ => json!({ "kid": "k", "value": turned(&body["value"]) }),
    })
    .into_response()
}

async fn fake() -> (String, Shared) {
    let shared = Shared::default();
    let routes = Router::new().fallback(answer).with_state(shared.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async { axum::serve(listener, routes).await });
    (base, shared)
}

fn vault(addr: &str) -> Kms {
    Kms::Vault(Vault {
        addr: addr.into(),
        token: Hidden("hvs.prueba".into()),
        key: "clave kravn".into(),
        namespace: Some("equipo".into()),
    })
}

fn azure(vault_url: &str) -> Kms {
    Kms::Azure(Azure {
        vault_url: vault_url.into(),
        key: "kek/v1".into(),
        tenant_id: "inquilino".into(),
        client_id: "app".into(),
        client_secret: Hidden("s3creto&".into()),
    })
}

/// Con la red interna prohibida: el KMS tiene que andar igual.
async fn outbound(db: &Store) -> Outbound {
    let settings = Settings::load(db.clone()).await.unwrap();
    let closed = json!({ "security": { "ssrfAllowPrivateNetworks": false } });
    settings.update(&closed).await.unwrap().unwrap();
    Outbound::new(Arc::new(settings))
}

async fn boot(kms: &Kms, db: &Store, entra: &str) -> Result<Encryptor> {
    let outbound = &outbound(db).await;
    let provider = Provider {
        kms,
        outbound,
        entra,
    };
    let key = provider.data_key(db).await?;
    Ok(Encryptor::new(SECRET).with_kms(&key))
}

#[tokio::test]
async fn the_key_is_created_once_and_only_its_wrapped_form_is_stored() {
    for db in stores().await {
        for id in ["vault", "azure"] {
            db.run("DELETE FROM app_keyring", params![]).await.unwrap();
            let (base, calls) = fake().await;
            let kms = if id == "vault" {
                vault(&base)
            } else {
                azure(&base)
            };
            let old = Encryptor::new(SECRET).encrypt("de antes").unwrap();
            let first = boot(&kms, &db, &base).await.unwrap();
            let sealed = first.encrypt("credencial").unwrap();
            assert!(sealed.starts_with("enc:v2:"), "{sealed}");
            assert_eq!(first.decrypt(&old).unwrap(), "de antes");

            // Otro arranque, u otra réplica, llega a la misma clave.
            let second = boot(&kms, &db, &base).await.unwrap();
            assert_eq!(second.decrypt(&sealed).unwrap(), "credencial");
            // Sin el KMS no se entrega el texto cifrado como si fuera la credencial.
            assert!(Encryptor::new(SECRET).decrypt(&sealed).is_err());

            let row = db.get("SELECT * FROM app_keyring", params![]).await;
            let row = row.unwrap().unwrap();
            assert_eq!(row.text("id").unwrap(), "default");
            assert_eq!(row.text("provider").unwrap(), id);
            let sent = calls.lock().unwrap();
            let wrapping = sent
                .calls
                .iter()
                .find(|c| c.0.contains("crypt/") || c.0.contains("/wrapkey"));
            let body: Value = serde_json::from_str(&wrapping.unwrap().2).unwrap();
            let clear = body["plaintext"]
                .as_str()
                .or(body["value"].as_str())
                .unwrap();
            assert!(!row.text("wrapped_dek").unwrap().contains(clear));
        }
    }
}

#[tokio::test]
async fn each_provider_is_asked_in_its_own_way() {
    let db = stores().await.remove(0);
    let (base, shared) = fake().await;
    boot(&vault(&base), &db, &base).await.unwrap();
    let calls = std::mem::take(&mut shared.lock().unwrap().calls);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "/v1/transit/encrypt/clave%20kravn");
    assert_eq!(calls[0].1, "hvs.prueba");

    db.run("DELETE FROM app_keyring", params![]).await.unwrap();
    boot(&azure(&base), &db, &base).await.unwrap();
    let calls = std::mem::take(&mut shared.lock().unwrap().calls);
    assert_eq!(calls[0].0, "/inquilino/oauth2/v2.0/token");
    assert_eq!(
        calls[0].2,
        "client_id=app&client_secret=s3creto%26&scope=https%3A%2F%2Fvault.azure.net%2F.default&grant_type=client_credentials"
    );
    assert_eq!(calls[1].0, "/keys/kek/v1/wrapkey?api-version=7.4");
    assert_eq!(calls[1].1, "Bearer token-de-entra");
    let body: Value = serde_json::from_str(&calls[1].2).unwrap();
    assert_eq!(body["alg"], "RSA-OAEP-256");
}

#[tokio::test]
async fn any_failure_stops_the_boot() {
    let db = stores().await.remove(0);
    let (base, shared) = fake().await;
    let kms = vault(&base);
    let answers = [
        (403, r#"{"errors":["permission denied"]}"#.to_owned()),
        (200, "no es json".into()),
        (200, "{}".into()),
        (200, "x".repeat(MAX_RESPONSE + 1)),
        (302, format!("{base}/otro")),
    ];
    for broken in answers {
        shared.lock().unwrap().broken = Some(broken.clone());
        let error = boot(&kms, &db, &base).await.err().unwrap();
        let error = format!("{error:#}");
        assert!(!error.contains("hvs.prueba"), "{error}");
        assert!(
            error.to_lowercase().contains("vault") || error.contains("KMS"),
            "{error}"
        );
    }
    // Un primer arranque fallido no deja nada guardado.
    let row = db.get("SELECT * FROM app_keyring", params![]).await;
    assert!(row.unwrap().is_none());

    shared.lock().unwrap().broken = None;
    boot(&kms, &db, &base).await.unwrap();
    let short = json!({ "data": { "plaintext": STANDARD.encode([1; 16]) } });
    shared.lock().unwrap().broken = Some((200, short.to_string()));
    let error = boot(&kms, &db, &base).await.err().unwrap().to_string();
    assert_eq!(error, "vault: unwrapped DEK is not 32 bytes (got 16)");

    let gone = vault("http://127.0.0.1:1");
    let error = boot(&gone, &db, &base).await.err().unwrap().to_string();
    assert!(
        error.starts_with("KMS request to 127.0.0.1 failed"),
        "{error}"
    );
}

#[tokio::test]
async fn another_provider_cannot_take_over_the_keyring() {
    let db = stores().await.remove(0);
    let (base, _) = fake().await;
    boot(&vault(&base), &db, &base).await.unwrap();
    let error = boot(&azure(&base), &db, &base).await.err().unwrap();
    assert!(error.to_string().contains("requires a re-key migration"));
}

#[tokio::test]
async fn two_replicas_starting_at_once_agree_on_the_key() {
    for db in stores().await {
        let (base, _) = fake().await;
        let kms = vault(&base);
        let (a, b) = tokio::join!(boot(&kms, &db, &base), boot(&kms, &db, &base));
        let sealed = a.unwrap().encrypt("credencial").unwrap();
        assert_eq!(b.unwrap().decrypt(&sealed).unwrap(), "credencial");
    }
}
