//! El secreto que firma las sesiones y cifra las credenciales. Espejo de `config/secret.ts`.

use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use std::fs;
use std::io::Write;
use std::path::Path;

const MIN_LEN: usize = 16;

/// Usa `KRAVN_SECRET` si alcanza. Si no, el de `<dataDir>/secret.key`, que se crea la primera vez: así
/// Kravn arranca sin que nadie invente uno, y los reinicios conservan la clave.
pub fn resolve(raw: &str, data_dir: &Path) -> Result<String> {
    if raw.encode_utf16().count() >= MIN_LEN {
        return Ok(raw.to_owned());
    }
    let path = data_dir.join("secret.key");
    if let Ok(stored) = fs::read_to_string(&path) {
        let stored = stored.trim();
        if stored.len() >= MIN_LEN {
            return Ok(stored.to_owned());
        }
    }
    let secret = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 48]>());
    fs::create_dir_all(data_dir)
        .and_then(|()| write_private(&path, &secret))
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(secret)
}

/// Solo el dueño lo puede leer, desde que se crea.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_when_it_is_long_enough() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve("0123456789abcdef", dir.path()).unwrap(),
            "0123456789abcdef"
        );
        assert!(!dir.path().join("secret.key").exists());
    }

    #[test]
    fn it_is_generated_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("nueva");
        let first = resolve("corto", &data).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(resolve("", &data).unwrap(), first);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        resolve("", dir.path()).unwrap();
        let mode = fs::metadata(dir.path().join("secret.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_useless_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("secret.key"), "x\n").unwrap();
        assert_eq!(resolve("", dir.path()).unwrap().len(), 64);
    }
}
