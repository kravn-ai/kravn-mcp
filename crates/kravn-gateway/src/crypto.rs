//! Contraseñas, cifrado de credenciales e identificadores. Espejo de `crypto.ts`, con los mismos formatos:
//! lo que guardó el gateway TS se lee acá.

pub mod kms;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, Result};
use base64::engine::general_purpose::{GeneralPurpose, STANDARD, URL_SAFE_NO_PAD};
use base64::{alphabet, engine::GeneralPurposeConfig, Engine};
use sha2::{Digest, Sha256};
use std::sync::{Arc, LazyLock};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use unicode_normalization::UnicodeNormalization;

const HASH_LEN: usize = 64;

/// Base64 que acepta el relleno o su falta, como `Buffer.from` de Node.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent),
);

/// Los parámetros por defecto de `scryptSync` de Node: N=16384, r=8, p=1.
fn scrypt(password: &str, salt: &[u8], len: usize) -> Option<Vec<u8>> {
    let params = scrypt::Params::new(14, 8, 1, HASH_LEN).ok()?;
    let mut out = vec![0; len];
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut out).ok()?;
    Some(out)
}

fn hash_blocking(password: &str) -> String {
    let salt: [u8; 16] = rand::random();
    let hash = scrypt(password, &salt, HASH_LEN).expect("parámetros de scrypt válidos");
    format!("scrypt${}${}", STANDARD.encode(salt), STANDARD.encode(hash))
}

fn verify_blocking(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    let ["scrypt", salt, expected] = parts[..] else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (LENIENT.decode(salt), LENIENT.decode(expected)) else {
        return false;
    };
    scrypt(password, &salt, expected.len()).is_some_and(|got| got.ct_eq(&expected).into())
}

/// Un lugar para calcular una contraseña. Cada cálculo ocupa 16 MB y un núcleo, y se lo puede pedir
/// cualquiera sin tener cuenta: sin este tope, una ráfaga de ingresos agota la memoria. Los que no entran
/// esperan.
pub struct HashTurn(OwnedSemaphorePermit);

impl HashTurn {
    pub async fn wait() -> Self {
        static TURNS: LazyLock<Arc<Semaphore>> = LazyLock::new(|| {
            let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
            Arc::new(Semaphore::new(cores))
        });
        let turn = TURNS.clone().acquire_owned().await;
        Self(turn.expect("el semáforo no se cierra"))
    }

    /// Corre fuera de los hilos que atienden pedidos. El lugar se libera al terminar el cálculo, no antes,
    /// aunque ya nadie espere el resultado.
    async fn run<T: Send + 'static>(self, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
        let task = tokio::task::spawn_blocking(move || {
            let _turn = self.0;
            work()
        });
        Ok(task.await?)
    }
}

/// Formato: `scrypt$<sal>$<hash>`.
pub async fn hash_password(password: &str) -> Result<String> {
    let password = password.to_owned();
    let turn = HashTurn::wait().await;
    turn.run(move || hash_blocking(&password)).await
}

pub async fn verify_password(turn: HashTurn, password: &str, stored: &str) -> bool {
    let (password, stored) = (password.to_owned(), stored.to_owned());
    let matches = turn.run(move || verify_blocking(&password, &stored)).await;
    matches.unwrap_or(false)
}

/// Compara dos secretos sin que el tiempo delate en qué difieren.
pub fn same_secret(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

const PREFIX: &str = "enc:v1:";
/// Lo que se cifró con una clave de un KMS.
const PREFIX_KMS: &str = "enc:v2:";

/// Cifra las credenciales que se guardan, con AES-256-GCM. Si algo falla, falla: nunca guarda ni entrega
/// una credencial sin cifrar por error.
///
/// Formato: `enc:v1:` (o `enc:v2:`, con la clave de un KMS) y después, en base64url, nonce (12) + texto
/// cifrado + etiqueta (16).
#[derive(Clone)]
pub struct Encryptor {
    /// Clave derivada del secreto de arranque. Con un KMS queda solo para leer lo que ya estaba guardado.
    bootstrap: Aes256Gcm,
    kms: Option<Aes256Gcm>,
}

impl Encryptor {
    pub fn new(secret: &str) -> Self {
        let key = Sha256::digest(secret.as_bytes());
        Self {
            bootstrap: Aes256Gcm::new(&key),
            kms: None,
        }
    }

    /// Lo nuevo se cifra con esta clave. Lo viejo se pasa a ella cuando se vuelve a guardar.
    fn with_kms(self, key: &[u8; 32]) -> Self {
        Self {
            kms: Some(Aes256Gcm::new(key.into())),
            ..self
        }
    }

    pub fn is_encrypted(value: &str) -> bool {
        value.starts_with(PREFIX) || value.starts_with(PREFIX_KMS)
    }

    /// Vacío queda vacío. Un texto que ya parece cifrado no se acepta: es el secreto de otro, copiado, y al
    /// usarlo se lo descifraría para quien lo trajo.
    pub fn encrypt(&self, text: &str) -> Result<String> {
        if text.is_empty() {
            return Ok(String::new());
        }
        if Self::is_encrypted(text) {
            bail!("A credential cannot start with \"enc:v1:\" or \"enc:v2:\". Enter the original value.");
        }
        let (prefix, cipher) = match &self.kms {
            Some(kms) => (PREFIX_KMS, kms),
            None => (PREFIX, &self.bootstrap),
        };
        let nonce: [u8; 12] = rand::random();
        let sealed = cipher
            .encrypt(Nonce::from_slice(&nonce), text.as_bytes())
            .map_err(|_| anyhow!("encryption failed"))?;
        let blob = [nonce.as_slice(), &sealed].concat();
        Ok(format!("{prefix}{}", URL_SAFE_NO_PAD.encode(blob)))
    }

    /// Un texto sin prefijo se devuelve igual: es de antes de que hubiera cifrado.
    pub fn decrypt(&self, stored: &str) -> Result<String> {
        let (blob, cipher) = if let Some(blob) = stored.strip_prefix(PREFIX) {
            (blob, &self.bootstrap)
        } else if let Some(blob) = stored.strip_prefix(PREFIX_KMS) {
            let Some(kms) = &self.kms else {
                bail!("cannot decrypt: value uses an encryption key this process does not hold (KMS/key misconfigured?)");
            };
            (blob, kms)
        } else {
            return Ok(stored.to_owned());
        };
        let blob = URL_SAFE_NO_PAD.decode(blob)?;
        if blob.len() < 28 {
            bail!("cannot decrypt: the value is truncated");
        }
        let (nonce, sealed) = blob.split_at(12);
        let text = cipher
            .decrypt(Nonce::from_slice(nonce), sealed)
            .map_err(|_| anyhow!("cannot decrypt: wrong key or altered value"))?;
        Ok(String::from_utf8(text)?)
    }
}

/// Identificador de fila: un UUID sin guiones.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Identificador de un token.
pub fn new_jti() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>())
}

/// Solo letras sin acentos, números y guiones.
pub fn slug(input: &str) -> String {
    let mut out = String::new();
    let plain = input
        .to_lowercase()
        .nfkd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .collect::<String>();
    for c in plain.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

/// Lo mismo, corto y nunca vacío.
pub fn slugify(input: &str) -> String {
    let mut out = slug(input);
    out.truncate(60);
    if out.is_empty() {
        "item".into()
    } else {
        out
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Primeros dígitos del SHA-256, para derivar identificadores cortos y estables.
pub fn short_hash(input: &str, len: usize) -> String {
    let hex = hex(&Sha256::digest(input.as_bytes()));
    hex[..len.min(hex.len())].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "un-secreto-de-prueba-largo";

    #[tokio::test]
    async fn a_password_is_verified_and_never_repeats_its_hash() {
        let (a, b) = (
            hash_password("clave").await.unwrap(),
            hash_password("clave").await.unwrap(),
        );
        assert_ne!(a, b);
        assert!(verify_password(HashTurn::wait().await, "clave", &a).await);
        assert!(!verify_password(HashTurn::wait().await, "otra", &a).await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn only_a_few_passwords_are_computed_at_once() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static RUNNING: AtomicUsize = AtomicUsize::new(0);
        static PEAK: AtomicUsize = AtomicUsize::new(0);
        let work = || {
            PEAK.fetch_max(RUNNING.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(5));
            RUNNING.fetch_sub(1, SeqCst);
        };
        let tasks: Vec<_> = (0..100)
            .map(|_| tokio::spawn(async move { HashTurn::wait().await.run(work).await }))
            .collect();
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        let cores = std::thread::available_parallelism().unwrap().get();
        assert!(PEAK.load(SeqCst) <= cores);
    }

    #[test]
    fn it_reads_passwords_and_secrets_written_by_node() {
        // Generados con `crypto.ts` corriendo en Node.
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/crypto.json")).unwrap();
        let text = |key: &str| vectors[key].as_str().unwrap();
        assert!(verify_blocking(text("password"), text("passwordHash")));
        assert!(!verify_blocking("otra", text("passwordHash")));
        let encryptor = Encryptor::new(text("secret"));
        assert_eq!(encryptor.decrypt(text("encrypted")).unwrap(), text("plain"));
        // Con un KMS se lee lo nuevo y lo de antes.
        let key = STANDARD.decode(text("kmsKey")).unwrap().try_into();
        let with_kms = encryptor.with_kms(&key.unwrap());
        for sealed in ["encrypted", "encryptedWithKms"] {
            assert_eq!(with_kms.decrypt(text(sealed)).unwrap(), text("plain"));
        }
        for pair in vectors["slugs"].as_array().unwrap() {
            assert_eq!(slugify(pair[0].as_str().unwrap()), pair[1], "{pair}");
        }
        assert_eq!(short_hash(text("plain"), 12), text("shortHash"));
    }

    #[test]
    fn a_malformed_hash_never_matches() {
        for stored in [
            "",
            "scrypt$",
            "bcrypt$AAAA$AAAA",
            "scrypt$!!$AAAA",
            "scrypt$AAAA$",
        ] {
            assert!(!verify_blocking("", stored), "{stored}");
        }
    }

    #[test]
    fn encryption_is_reversible_and_does_not_repeat() {
        let e = Encryptor::new(SECRET);
        let (a, b) = (e.encrypt("tokén").unwrap(), e.encrypt("tokén").unwrap());
        assert_ne!(a, b);
        assert!(a.starts_with("enc:v1:") && !a.contains("tok"));
        assert_eq!(e.decrypt(&a).unwrap(), "tokén");
        assert!(e.encrypt(&a).is_err() && e.encrypt("enc:v2:x").is_err());
        assert_eq!(e.encrypt("").unwrap(), "");
        assert_eq!(e.decrypt("en claro").unwrap(), "en claro");
    }

    #[test]
    fn decrypting_fails_loudly_when_something_is_wrong() {
        let sealed = Encryptor::new(SECRET).encrypt("dato").unwrap();
        assert!(Encryptor::new("otro-secreto-distinto")
            .decrypt(&sealed)
            .is_err());
        let e = Encryptor::new(SECRET);
        let mut touched = sealed.clone().into_bytes();
        touched[10] = if touched[10] == b'A' { b'B' } else { b'A' };
        assert!(e.decrypt(std::str::from_utf8(&touched).unwrap()).is_err());
        assert!(e.decrypt("enc:v1:AAAA").is_err());
        assert!(e.decrypt("enc:v2:AAAA").is_err());
    }

    #[test]
    fn identifiers_have_the_expected_shape() {
        assert_eq!(new_id().len(), 32);
        assert!(!new_id().contains('-'));
        assert_eq!(new_jti().len(), 22);
        assert_ne!(new_jti(), new_jti());
    }

    #[test]
    fn secrets_of_different_length_do_not_match() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abcd"));
        assert!(!same_secret("", "a"));
    }
}
