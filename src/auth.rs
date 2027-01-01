//! Security primitives: credential encryption, local password, sessions, CSRF and OAuth PKCE.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, anyhow, bail};
use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, Params, PasswordHasher, PasswordVerifier};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

pub const SESSION_COOKIE_SECURE: &str = "__Host-pr_horizon_session";
pub const SESSION_COOKIE_LOOPBACK: &str = "pr_horizon_session";
pub const CSRF_HEADER_NAME: &str = "x-csrf-token";
pub const SESSION_TTL_SECS: i64 = 7 * 24 * 60 * 60;

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const SALT_LEN: usize = 16;
const MIN_PASSWORD_LEN: usize = 8;
const MAX_PASSWORD_LEN: usize = 1024;
const VERIFY_PERMITS: usize = 4;
/// Consecutive failure at which the login cooldown starts.
const THROTTLE_THRESHOLD: u32 = 5;
const MAX_COOLDOWN_SECS: i64 = 30;
/// Quiet time after the last failure that clears the failure count.
const THROTTLE_IDLE_RESET_SECS: i64 = 900;

const ARGON2_VERSION: u32 = 19;
const MIN_M_COST_KIB: u32 = 19_456;
const MAX_M_COST_KIB: u32 = 262_144;
const MAX_T_COST: u32 = 10;
const MAX_P_COST: u32 = 4;
const MIN_HASH_LEN: usize = 32;

/// Plaintext GitHub tokens. Wiped on drop.
#[derive(Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct StoredCredentials {
    pub access_token: String,
    pub refresh_token: Option<String>,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("access_token", &"[REDACTED]")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct EncryptedBlob {
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

/// 256-bit key supplied from outside `SQLite`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct MasterKey([u8; KEY_LEN]);

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey([REDACTED])")
    }
}

fn credential_aad(account_id: &str, auth_mode: &str) -> String {
    format!("pr-horizon:v1:{account_id}:{auth_mode}")
}

fn decode_key_material(raw: &str) -> Result<Zeroizing<Vec<u8>>> {
    if raw.len() == KEY_LEN * 2 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = Zeroizing::new(Vec::with_capacity(KEY_LEN));
        for pair in raw.as_bytes().as_chunks::<2>().0 {
            let text = std::str::from_utf8(pair).context("invalid master key encoding")?;
            out.push(u8::from_str_radix(text, 16).context("invalid master key encoding")?);
        }
        return Ok(out);
    }
    [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD]
        .into_iter()
        .find_map(|engine| engine.decode(raw).ok())
        .map(Zeroizing::new)
        .ok_or_else(|| anyhow!("invalid master key encoding"))
}

impl MasterKey {
    /// Parses a hex or base64 key. Fails closed on any other length and on an all-zero key.
    pub fn parse(raw: &str) -> Result<Self> {
        let bytes = decode_key_material(raw.trim())?;
        let key = Self(
            <[u8; KEY_LEN]>::try_from(bytes.as_slice())
                .map_err(|_| anyhow!("master key must decode to exactly 32 bytes"))?,
        );
        if key.0.iter().all(|&b| b == 0) {
            bail!("master key is too weak");
        }
        Ok(key)
    }

    pub fn generate_base64() -> Result<String> {
        let mut buf = Zeroizing::new([0_u8; KEY_LEN]);
        getrandom::fill(&mut buf[..]).map_err(|_| anyhow!("system RNG unavailable"))?;
        Ok(STANDARD.encode(&buf[..]))
    }

    fn cipher(&self) -> Result<ChaCha20Poly1305> {
        ChaCha20Poly1305::new_from_slice(&self.0).map_err(|_| anyhow!("invalid cipher key"))
    }

    pub fn encrypt_credentials(
        &self,
        account_id: &str,
        auth_mode: &str,
        creds: &StoredCredentials,
    ) -> Result<EncryptedBlob> {
        // Preallocate so that growth does not leave token copies behind.
        let capacity = 128
            + 6 * (creds.access_token.len() + creds.refresh_token.as_ref().map_or(0, String::len));
        let mut plaintext = Zeroizing::new(Vec::with_capacity(capacity));
        serde_json::to_writer(&mut *plaintext, creds).context("cannot serialize credentials")?;

        self.seal_payload(account_id, auth_mode, &plaintext)
    }

    pub(crate) fn seal_payload(
        &self,
        account_id: &str,
        auth_mode: &str,
        plaintext: &[u8],
    ) -> Result<EncryptedBlob> {
        let mut nonce = [0_u8; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| anyhow!("system RNG unavailable"))?;
        let aad = credential_aad(account_id, auth_mode);
        let ciphertext = self
            .cipher()?
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| anyhow!("credential encryption failed"))?;
        Ok(EncryptedBlob {
            nonce_b64: STANDARD.encode(nonce),
            ciphertext_b64: STANDARD.encode(ciphertext),
        })
    }

    pub fn decrypt_credentials(
        &self,
        account_id: &str,
        auth_mode: &str,
        blob: &EncryptedBlob,
    ) -> Result<StoredCredentials> {
        let plaintext = self.open_payload(account_id, auth_mode, blob)?;
        // A serde error could quote plaintext.
        serde_json::from_slice(&plaintext).map_err(|_| anyhow!("invalid credential payload"))
    }

    pub(crate) fn open_payload(
        &self,
        account_id: &str,
        auth_mode: &str,
        blob: &EncryptedBlob,
    ) -> Result<Zeroizing<Vec<u8>>> {
        let nonce: [u8; NONCE_LEN] = STANDARD
            .decode(&blob.nonce_b64)
            .context("invalid credential nonce")?
            .try_into()
            .map_err(|_| anyhow!("invalid credential nonce length"))?;
        let ciphertext = STANDARD
            .decode(&blob.ciphertext_b64)
            .context("invalid credential ciphertext")?;
        let aad = credential_aad(account_id, auth_mode);
        let plaintext = Zeroizing::new(
            self.cipher()?
                .decrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: ciphertext.as_slice(),
                        aad: aad.as_bytes(),
                    },
                )
                .map_err(|_| anyhow!("credential decryption failed"))?,
        );
        Ok(plaintext)
    }
}

/// Global brute-force brake: consecutive failures lead to an exponential cooldown.
#[derive(Default)]
struct LoginThrottle {
    failures: u32,
    cooldown_until: Option<DateTime<Utc>>,
    last_failure: Option<DateTime<Utc>>,
}

impl LoginThrottle {
    fn idle(&self, now: DateTime<Utc>) -> bool {
        self.last_failure
            .is_some_and(|prev| now - prev >= TimeDelta::seconds(THROTTLE_IDLE_RESET_SECS))
    }

    fn cooling_down(&self, now: DateTime<Utc>) -> bool {
        !self.idle(now) && self.cooldown_until.is_some_and(|until| now < until)
    }

    fn record(&mut self, success: bool, now: DateTime<Utc>) {
        if success {
            *self = Self::default();
            return;
        }
        if self.idle(now) {
            self.failures = 0;
            self.cooldown_until = None;
        }
        self.last_failure = Some(now);
        self.failures = self.failures.saturating_add(1);
        if self.failures >= THROTTLE_THRESHOLD {
            // 2^5 already exceeds the cap, so the shift stays small.
            let exponent = (self.failures - THROTTLE_THRESHOLD).min(5);
            let secs = (1_i64 << exponent).min(MAX_COOLDOWN_SECS);
            self.cooldown_until = Some(now + TimeDelta::seconds(secs));
        }
    }
}

/// Verifies the local UI password with bounded concurrency and failure backoff.
#[derive(Clone)]
pub struct LocalPasswordVerifier {
    phc_hash: Arc<String>,
    auth_generation: Arc<str>,
    permits: Arc<Semaphore>,
    throttle: Arc<Mutex<LoginThrottle>>,
}

impl fmt::Debug for LocalPasswordVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LocalPasswordVerifier([REDACTED])")
    }
}

/// Rejects hashes that are too weak, or expensive enough to exhaust the host.
fn check_argon2id_bounds(parsed: &PasswordHash) -> Result<()> {
    if parsed.algorithm.as_str() != "argon2id" {
        bail!("password hash must use argon2id");
    }
    if parsed.version.is_some_and(|v| v != ARGON2_VERSION) {
        bail!("password hash must use argon2 version 19");
    }
    let (Some(salt), Some(hash)) = (parsed.salt.as_ref(), parsed.hash.as_ref()) else {
        bail!("password hash is incomplete");
    };
    let salt: &[u8] = salt.as_ref();
    if salt.len() < SALT_LEN || hash.as_bytes().len() < MIN_HASH_LEN {
        bail!("password hash salt or output is too short");
    }
    let params =
        Params::try_from(parsed).map_err(|_| anyhow!("invalid password hash parameters"))?;
    if !(MIN_M_COST_KIB..=MAX_M_COST_KIB).contains(&params.m_cost())
        || !(1..=MAX_T_COST).contains(&params.t_cost())
        || !(1..=MAX_P_COST).contains(&params.p_cost())
    {
        bail!("password hash parameters are out of bounds");
    }
    Ok(())
}

impl LocalPasswordVerifier {
    pub fn parse(phc_hash: &str) -> Result<Self> {
        let trimmed = phc_hash.trim();
        let parsed =
            PasswordHash::new(trimmed).map_err(|_| anyhow!("invalid password hash format"))?;
        check_argon2id_bounds(&parsed)?;
        Ok(Self {
            phc_hash: Arc::new(trimmed.to_owned()),
            auth_generation: Arc::from(sha256_b64url(trimmed.as_bytes())),
            permits: Arc::new(Semaphore::new(VERIFY_PERMITS)),
            throttle: Arc::new(Mutex::new(LoginThrottle::default())),
        })
    }

    /// Changes whenever the configured password hash changes.
    #[must_use]
    pub fn auth_generation(&self) -> &str {
        &self.auth_generation
    }

    /// A verification slot, unless in cooldown or saturated.
    fn try_acquire(&self, now: DateTime<Utc>) -> Option<OwnedSemaphorePermit> {
        let cooling_down = self
            .throttle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cooling_down(now);
        if cooling_down {
            return None;
        }
        Arc::clone(&self.permits).try_acquire_owned().ok()
    }

    /// `Ok(None)` means the verifier is cooling down or busy; the caller should answer 429.
    pub async fn verify(&self, password: &str) -> Result<Option<bool>> {
        if password.is_empty() || password.len() > MAX_PASSWORD_LEN {
            return Ok(Some(false));
        }
        let Some(permit) = self.try_acquire(Utc::now()) else {
            return Ok(None);
        };
        let password = Zeroizing::new(password.to_owned());
        let phc_hash = Arc::clone(&self.phc_hash);
        let throttle = Arc::clone(&self.throttle);
        tokio::task::spawn_blocking(move || {
            // Held by the blocking task so a cancelled request cannot free the slot early.
            let _permit = permit;
            let matched = PasswordHash::new(&phc_hash).is_ok_and(|hash| {
                Argon2::default()
                    .verify_password(password.as_bytes(), &hash)
                    .is_ok()
            });
            // Recorded here so that dropping the request cannot skip the count.
            throttle
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record(matched, Utc::now());
            matched
        })
        .await
        .map(Some)
        .context("password verification task failed")
    }
}

pub fn hash_password_argon2id(password: &str) -> Result<String> {
    if !(MIN_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&password.len()) {
        bail!("password must be between 8 and 1024 bytes");
    }
    let mut salt = [0_u8; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|_| anyhow!("system RNG unavailable"))?;
    let hash: PasswordHash = Argon2::default()
        .hash_password_with_salt(password.as_bytes(), &salt)
        .map_err(|_| anyhow!("password hashing failed"))?;
    Ok(hash.to_string())
}

#[must_use]
pub fn cookie_name(secure: bool) -> &'static str {
    if secure {
        SESSION_COOKIE_SECURE
    } else {
        SESSION_COOKIE_LOOPBACK
    }
}

#[must_use]
pub fn sha256_b64url(input: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(input))
}

pub fn mint_token() -> Result<Zeroizing<String>> {
    let mut buf = Zeroizing::new([0_u8; 32]);
    getrandom::fill(&mut buf[..]).map_err(|_| anyhow!("system RNG unavailable"))?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(&buf[..])))
}

#[must_use]
pub fn verify_hash_ct(expected_hash: &str, candidate_token: &str) -> bool {
    let candidate = sha256_b64url(candidate_token.as_bytes());
    bool::from(expected_hash.as_bytes().ct_eq(candidate.as_bytes()))
}

#[must_use]
pub fn build_session_cookie(token: &str, secure: bool, max_age_secs: i64) -> String {
    let name = cookie_name(secure);
    let suffix = if secure { "; Secure" } else { "" };
    format!("{name}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age_secs}{suffix}")
}

#[must_use]
pub fn build_clear_session_cookie(secure: bool) -> String {
    build_session_cookie("", secure, 0)
}

#[must_use]
pub fn extract_session_cookie(cookie_header: Option<&str>, secure: bool) -> Option<String> {
    let wanted = cookie_name(secure);
    cookie_header?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find(|(name, value)| *name == wanted && !value.is_empty())
        .map(|(_, value)| value.to_owned())
}

/// Like [`extract_session_cookie`], but fails when the session cookie appears more than once.
#[allow(clippy::result_unit_err)]
pub fn extract_session_cookie_strict(
    cookie_header: Option<&str>,
    secure: bool,
) -> Result<Option<String>, ()> {
    let Some(header) = cookie_header else {
        return Ok(None);
    };
    let wanted = cookie_name(secure);
    let mut matches = header
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .filter(|(name, _)| *name == wanted)
        .map(|(_, value)| value);
    let first = matches.next();
    if matches.next().is_some() {
        return Err(());
    }
    Ok(first.filter(|value| !value.is_empty()).map(str::to_owned))
}

struct PkceEntry {
    verifier: Zeroizing<String>,
    expires_at: DateTime<Utc>,
    session_id: Option<String>,
    generation: i64,
}

pub struct PkceStart {
    pub state: String,
    pub code_challenge: String,
}

impl fmt::Debug for PkceStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceStart")
            .field("state", &"[REDACTED]")
            .field("code_challenge", &"[REDACTED]")
            .finish()
    }
}

/// Short-lived, single-use, bounded store of pending OAuth flows.
#[derive(Clone, Default)]
pub struct OAuthPkceStore {
    entries: Arc<Mutex<HashMap<String, PkceEntry>>>,
}

impl fmt::Debug for OAuthPkceStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OAuthPkceStore([REDACTED])")
    }
}

impl OAuthPkceStore {
    pub const MAX_ENTRIES: usize = 32;
    pub const TTL_SECS: i64 = 600;

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a flow bound to the initiating session and connection generation.
    pub fn start(
        &self,
        session_id: Option<&str>,
        generation: i64,
        now: DateTime<Utc>,
    ) -> Result<PkceStart> {
        let state = mint_token()?;
        let verifier = mint_token()?;
        let code_challenge = sha256_b64url(verifier.as_bytes());

        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|_, entry| entry.expires_at > now);
        if entries.len() >= Self::MAX_ENTRIES {
            bail!("too many pending authorization flows");
        }
        entries.insert(
            sha256_b64url(state.as_bytes()),
            PkceEntry {
                verifier,
                expires_at: now + TimeDelta::seconds(Self::TTL_SECS),
                session_id: session_id.map(str::to_owned),
                generation,
            },
        );
        Ok(PkceStart {
            state: state.as_str().to_owned(),
            code_challenge,
        })
    }

    fn take(&self, state: &str, now: DateTime<Utc>) -> Option<PkceEntry> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.retain(|_, entry| entry.expires_at > now);
        entries.remove(&sha256_b64url(state.as_bytes()))
    }

    /// Single use: the flow is removed even when the session or generation does not match.
    #[must_use]
    pub fn consume(
        &self,
        state: &str,
        session_id: Option<&str>,
        expected_generation: i64,
        now: DateTime<Utc>,
    ) -> Option<Zeroizing<String>> {
        let entry = self.take(state, now)?;
        let bound =
            entry.session_id.as_deref() == session_id && entry.generation == expected_generation;
        bound.then_some(entry.verifier)
    }

    /// Drops a pending flow regardless of generation. True if it belonged to this session.
    #[must_use]
    pub fn consume_any(&self, state: &str, session_id: Option<&str>, now: DateTime<Utc>) -> bool {
        self.take(state, now)
            .is_some_and(|entry| entry.session_id.as_deref() == session_id)
    }

    pub fn invalidate_session(&self, session_id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|_, entry| entry.session_id.as_deref() != Some(session_id));
    }

    pub fn invalidate_all(&self) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> MasterKey {
        MasterKey::parse(&STANDARD.encode([byte; 32])).unwrap()
    }

    /// Random per call, so no credential literal appears in the source.
    fn test_secret() -> String {
        mint_token().unwrap().as_str().to_owned()
    }

    fn creds() -> StoredCredentials {
        StoredCredentials {
            access_token: test_secret(),
            refresh_token: Some(test_secret()),
        }
    }

    #[test]
    fn master_key_parsing() {
        assert!(MasterKey::parse(&"ab".repeat(32)).is_ok());
        assert!(MasterKey::parse(&format!("  {}\n", STANDARD.encode([7_u8; 32]))).is_ok());
        assert!(MasterKey::parse(&URL_SAFE_NO_PAD.encode([251_u8; 32])).is_ok());
        assert!(MasterKey::parse(&MasterKey::generate_base64().unwrap()).is_ok());
        assert!(MasterKey::parse(&STANDARD.encode([7_u8; 31])).is_err());
        assert!(MasterKey::parse(&STANDARD.encode([7_u8; 33])).is_err());
        assert!(MasterKey::parse(&"00".repeat(32)).is_err());
        assert!(MasterKey::parse("").is_err());
    }

    #[test]
    fn credentials_round_trip_and_binding() {
        let original = creds();
        let blob = key(1).encrypt_credentials("acc", "pat", &original).unwrap();
        let back = key(1).decrypt_credentials("acc", "pat", &blob).unwrap();
        assert_eq!(back.access_token, original.access_token);
        assert_eq!(back.refresh_token, original.refresh_token);
        assert!(key(2).decrypt_credentials("acc", "pat", &blob).is_err());
        assert!(key(1).decrypt_credentials("other", "pat", &blob).is_err());
        assert!(
            key(1)
                .decrypt_credentials("acc", "github_app", &blob)
                .is_err()
        );
    }

    #[tokio::test]
    async fn password_hash_and_verify() {
        let password = test_secret();
        let hash = hash_password_argon2id(&password).unwrap();
        let verifier = LocalPasswordVerifier::parse(&hash).unwrap();
        assert_eq!(verifier.verify(&password).await.unwrap(), Some(true));
        assert_eq!(verifier.verify(&test_secret()).await.unwrap(), Some(false));
        let empty = String::new();
        assert_eq!(verifier.verify(&empty).await.unwrap(), Some(false));
        let too_long: String = std::iter::repeat_n('a', 1025).collect();
        assert_eq!(verifier.verify(&too_long).await.unwrap(), Some(false));
        assert_eq!(verifier.auth_generation(), sha256_b64url(hash.as_bytes()));
        assert!(LocalPasswordVerifier::parse("not-a-hash").is_err());
        assert!(LocalPasswordVerifier::parse(&hash.replace("argon2id", "argon2i")).is_err());
        assert!(hash_password_argon2id(&password[..MIN_PASSWORD_LEN - 1]).is_err());
    }

    #[tokio::test]
    async fn saturated_verifier_rejects_immediately() {
        let password = test_secret();
        let hash = hash_password_argon2id(&password).unwrap();
        let verifier = LocalPasswordVerifier::parse(&hash).unwrap();
        let held = Arc::clone(&verifier.permits)
            .try_acquire_many_owned(u32::try_from(VERIFY_PERMITS).unwrap())
            .unwrap();
        assert_eq!(verifier.verify(&password).await.unwrap(), None);
        drop(held);
        assert_eq!(verifier.verify(&password).await.unwrap(), Some(true));
    }

    #[test]
    fn login_throttle_backs_off_and_resets() {
        let now = Utc::now();
        let mut throttle = LoginThrottle::default();
        for _ in 1..THROTTLE_THRESHOLD {
            throttle.record(false, now);
            assert!(!throttle.cooling_down(now));
        }
        for secs in [1, 2, 4, 8, 16, 30, 30] {
            throttle.record(false, now);
            let end = now + TimeDelta::seconds(secs);
            assert!(throttle.cooling_down(end - TimeDelta::milliseconds(1)));
            assert!(!throttle.cooling_down(end));
        }
        throttle.record(true, now);
        assert!(!throttle.cooling_down(now));
        assert_eq!(throttle.failures, 0);
    }

    #[test]
    fn login_throttle_decays_after_idle() {
        let now = Utc::now();
        let mut throttle = LoginThrottle::default();
        for _ in 0..THROTTLE_THRESHOLD {
            throttle.record(false, now);
        }
        assert!(throttle.cooling_down(now));
        let later = now + TimeDelta::seconds(THROTTLE_IDLE_RESET_SECS);
        assert!(!throttle.cooling_down(later));
        throttle.record(false, later);
        assert_eq!(throttle.failures, 1);
        assert!(!throttle.cooling_down(later));
    }

    #[test]
    fn password_hash_bounds() {
        let hash = hash_password_argon2id(&test_secret()).unwrap();
        for (from, to) in [
            ("v=19", "v=16"),
            ("m=19456", "m=19455"),
            ("m=19456", "m=262145"),
            ("t=2", "t=11"),
            ("p=1", "p=5"),
        ] {
            let altered = hash.replace(from, to);
            assert!(LocalPasswordVerifier::parse(&altered).is_err(), "{to}");
        }
        let parts: Vec<&str> = hash.split('$').collect();
        let mut short_salt = parts.clone();
        short_salt[4] = "c29tZXNhbHQ";
        assert!(LocalPasswordVerifier::parse(&short_salt.join("$")).is_err());
        let mut short_hash = parts;
        short_hash[5] = "AAAAAAAAAAAAAAAAAAAAAA";
        assert!(LocalPasswordVerifier::parse(&short_hash.join("$")).is_err());
    }

    #[test]
    fn cookies() {
        let cookie = build_session_cookie("tok", true, 60);
        assert!(cookie.starts_with("__Host-pr_horizon_session=tok;"));
        assert!(cookie.contains("HttpOnly") && cookie.ends_with("; Secure"));
        assert!(!build_session_cookie("tok", false, 60).contains("Secure"));
        assert!(build_clear_session_cookie(false).contains("Max-Age=0"));
        let header = "a=1; xpr_horizon_session=bad; pr_horizon_session=good";
        assert_eq!(
            extract_session_cookie(Some(header), false).as_deref(),
            Some("good")
        );
        assert_eq!(extract_session_cookie(Some(header), true), None);
        assert_eq!(extract_session_cookie(None, false), None);
        assert_eq!(
            extract_session_cookie_strict(Some(header), false),
            Ok(Some("good".to_owned()))
        );
        assert_eq!(extract_session_cookie_strict(None, false), Ok(None));
        let duplicate = "pr_horizon_session=a; pr_horizon_session=b";
        assert_eq!(
            extract_session_cookie_strict(Some(duplicate), false),
            Err(())
        );
    }

    #[test]
    fn csrf_check() {
        let token = mint_token().unwrap();
        let hash = sha256_b64url(token.as_bytes());
        assert!(verify_hash_ct(&hash, &token));
        assert!(!verify_hash_ct(&hash, "other"));
        assert!(!verify_hash_ct("", &token));
    }

    #[test]
    fn pkce_single_use_expiry_and_capacity() {
        let store = OAuthPkceStore::new();
        let now = Utc::now();
        let flow = store.start(Some("s1"), 1, now).unwrap();
        let verifier = store.consume(&flow.state, Some("s1"), 1, now).unwrap();
        assert_eq!(sha256_b64url(verifier.as_bytes()), flow.code_challenge);
        assert!(store.consume(&flow.state, Some("s1"), 1, now).is_none());

        let later = now + TimeDelta::seconds(OAuthPkceStore::TTL_SECS);
        let expired = store.start(None, 0, now).unwrap();
        assert!(store.consume(&expired.state, None, 0, later).is_none());

        for _ in 0..OAuthPkceStore::MAX_ENTRIES {
            store.start(None, 0, now).unwrap();
        }
        assert!(store.start(None, 0, now).is_err());
        assert!(store.start(None, 0, later).is_ok());
    }

    #[test]
    fn pkce_binding_and_invalidation() {
        let store = OAuthPkceStore::new();
        let now = Utc::now();

        let flow = store.start(Some("s1"), 1, now).unwrap();
        assert!(store.consume(&flow.state, Some("s2"), 1, now).is_none());
        assert!(store.consume(&flow.state, Some("s1"), 1, now).is_none());

        let flow = store.start(Some("s1"), 1, now).unwrap();
        assert!(store.consume(&flow.state, Some("s1"), 2, now).is_none());
        assert!(store.consume(&flow.state, Some("s1"), 1, now).is_none());

        let denied = store.start(Some("s1"), 1, now).unwrap();
        assert!(store.consume_any(&denied.state, Some("s1"), now));
        assert!(!store.consume_any(&denied.state, Some("s1"), now));

        let first = store.start(Some("s1"), 1, now).unwrap();
        let second = store.start(Some("s2"), 1, now).unwrap();
        store.invalidate_session("s1");
        assert!(store.consume(&first.state, Some("s1"), 1, now).is_none());
        assert!(store.consume(&second.state, Some("s2"), 1, now).is_some());

        let flow = store.start(Some("s1"), 1, now).unwrap();
        store.invalidate_all();
        assert!(store.consume(&flow.state, Some("s1"), 1, now).is_none());
    }

    #[test]
    fn debug_is_redacted() {
        let secrets = creds();
        let debug = format!("{secrets:?}");
        assert!(!debug.contains(&secrets.access_token));
        assert!(!debug.contains(secrets.refresh_token.as_deref().unwrap()));
        assert_eq!(format!("{:?}", key(9)), "MasterKey([REDACTED])");
        let flow = OAuthPkceStore::new().start(None, 0, Utc::now()).unwrap();
        assert!(!format!("{flow:?}").contains(&flow.state));
    }
}
