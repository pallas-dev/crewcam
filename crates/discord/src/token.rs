//! Getting, renewing and keeping the access token.
//!
//! The app id is the user's own (see the crate docs), and there is no client
//! secret: PKCE proves that whoever redeems the code is who asked for it.

use base64::{Engine, prelude::BASE64_URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

/// The redirect registered for the user's app. Nothing ever opens it, but
/// Discord wants one.
pub const REDIRECT: &str = "http://localhost";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Token {
    /// The app it was issued to.
    pub client_id: String,
    pub access: String,
    pub refresh: String,
    /// Unix seconds.
    pub expires: u64,
}

/// Why no token was issued.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenError {
    /// Discord could not be reached, or is having trouble: try again later.
    Network(String),
    /// Discord said no (its `error` code): ask the user again.
    Rejected(String),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Token {
    /// Within a day of expiring (they last a week).
    pub fn is_old(&self) -> bool {
        self.expires < now() + 24 * 60 * 60
    }

    pub fn is_expired(&self) -> bool {
        self.expires <= now()
    }

    /// Reads the token kept for `client_id`.
    pub fn load(path: &Path, client_id: &str) -> Option<Self> {
        let data = unprotect(&std::fs::read(path).ok()?)?;
        let token: Self = serde_json::from_slice(&data).ok()?;
        (token.client_id == client_id).then_some(token)
    }

    /// Keeps it, readable only by this Windows account.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let data = serde_json::to_vec(self)?;
        let data = protect(&data).ok_or(std::io::ErrorKind::Other)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, data)?;
        std::fs::rename(tmp, path)
    }
}

/// A fresh PKCE pair: the verifier to redeem the code with, and the
/// challenge to ask for it with.
pub fn pkce() -> Option<(String, String)> {
    let mut random = [0u8; 32];
    unsafe { BCryptGenRandom(None, &mut random, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }
        .ok()
        .ok()?;
    let verifier = BASE64_URL_SAFE_NO_PAD.encode(random);
    let challenge = challenge(&verifier);
    Some((verifier, challenge))
}

fn challenge(verifier: &str) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// Trades the code Discord gave after the user approved for a token.
pub fn redeem(url: &str, client_id: &str, code: &str, verifier: &str) -> Result<Token, TokenError> {
    let form = [
        ("client_id", client_id),
        ("grant_type", "authorization_code"),
        ("code", code),
        ("code_verifier", verifier),
    ];
    // Codes from the local pipe are not tied to a redirect as far as the docs
    // say, yet for some apps Discord asks for the registered one.
    match request(url, client_id, &form) {
        Err(TokenError::Rejected(_)) => {
            let with = [&form[..], &[("redirect_uri", REDIRECT)]].concat();
            request(url, client_id, &with)
        }
        done => done,
    }
}

/// Whether the app may get tokens without a secret (「Public Client」). Asks
/// with a made-up code, which Discord turns down either way, but for another
/// reason; `true` when there is no telling.
pub fn is_public(url: &str, client_id: &str) -> bool {
    let form = [
        ("client_id", client_id),
        ("grant_type", "authorization_code"),
        ("code", "check"),
        (
            "code_verifier",
            "check-check-check-check-check-check-check-check",
        ),
    ];
    request(url, client_id, &form) != Err(TokenError::Rejected("invalid_client".into()))
}

/// A new token for an old one. Only works without a secret when the app is
/// set to 「Public Client」.
pub fn renew(url: &str, old: &Token) -> Result<Token, TokenError> {
    let form = [
        ("client_id", old.client_id.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", old.refresh.as_str()),
    ];
    request(url, &old.client_id, &form)
}

fn request(url: &str, client_id: &str, form: &[(&str, &str)]) -> Result<Token, TokenError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                // Windows' own certificates; the default ones miss some sites, Discord's too.
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let network = |e: ureq::Error| TokenError::Network(e.to_string());
    let mut answer = agent
        .post(url)
        .send_form(form.iter().copied())
        .map_err(network)?;
    let status = answer.status().as_u16();
    let body = answer.body_mut().read_to_string().map_err(network)?;
    read_answer(status, &body, client_id)
}

fn read_answer(status: u16, body: &str, client_id: &str) -> Result<Token, TokenError> {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let text = |key: &str| v[key].as_str().map(str::to_string);
    match status {
        200 => {
            let token = text("access_token").map(|access| Token {
                client_id: client_id.to_string(),
                access,
                refresh: text("refresh_token").unwrap_or_default(),
                expires: now() + v["expires_in"].as_u64().unwrap_or(0),
            });
            token.ok_or_else(|| TokenError::Network("알 수 없는 응답".into()))
        }
        400 | 401 => Err(TokenError::Rejected(
            text("error").unwrap_or_else(|| status.to_string()),
        )),
        _ => Err(TokenError::Network(format!("HTTP {status}"))),
    }
}

type Crypt = unsafe fn(&CRYPT_INTEGER_BLOB, &mut CRYPT_INTEGER_BLOB) -> windows::core::Result<()>;

fn crypt(data: &[u8], f: Crypt) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().ok()?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        f(&input, &mut out).ok()?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Some(bytes)
    }
}

/// Encrypted for this Windows account (DPAPI).
fn protect(data: &[u8]) -> Option<Vec<u8>> {
    crypt(data, |i, o| unsafe {
        CryptProtectData(
            i,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            o,
        )
    })
}

fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    crypt(data, |i, o| unsafe {
        CryptUnprotectData(i, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, o)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_matches_rfc_7636() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (a, b) = (pkce().unwrap(), pkce().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.0.len(), 43);
    }

    /// Needs the internet: `cargo test -p crewcam-discord -- --ignored`.
    #[test]
    #[ignore]
    fn reaches_the_real_discord() {
        let url = "https://discord.com/api/oauth2/token";
        let got = redeem(url, "100000000000000000", "made-up", &"a".repeat(43));
        assert!(matches!(got, Err(TokenError::Rejected(_))), "{got:?}");
    }

    #[test]
    fn answers() {
        let ok = r#"{"access_token":"a","refresh_token":"r","expires_in":604800}"#;
        let t = read_answer(200, ok, "7").unwrap();
        assert_eq!((t.access.as_str(), t.refresh.as_str()), ("a", "r"));
        assert!(!t.is_old() && !t.is_expired());
        assert_eq!(
            read_answer(400, r#"{"error":"invalid_grant"}"#, "7"),
            Err(TokenError::Rejected("invalid_grant".into()))
        );
        // Trouble on Discord's side must not throw the saved token away.
        for status in [200, 403, 429, 502] {
            let got = read_answer(status, "<html>", "7");
            assert!(matches!(got, Err(TokenError::Network(_))), "{status}");
        }
    }

    #[test]
    fn a_saved_token_is_encrypted_and_belongs_to_its_app() {
        let path = std::env::temp_dir().join(format!("crewcam-token-{}", std::process::id()));
        let token = Token {
            client_id: "7".into(),
            access: "very-secret".into(),
            refresh: "r".into(),
            expires: 1,
        };
        token.save(&path).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(11).any(|w| w == b"very-secret"));
        assert_eq!(Token::load(&path, "7"), Some(token));
        assert_eq!(Token::load(&path, "8"), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Token::load(&path, "7"), None);
    }
}
