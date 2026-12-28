//! Proxy-side broker secret reference parser and resolver (`FF-012`).
//!
//! Keeps all credential values strictly inside the host broker boundary; only opaque
//! references (`aws://`, `op://`, `keychain://`) cross into configs or child planners.

use crate::SandboxError;
pub use srx_policy::{BrokerSecretRef, MAX_BROKER_REF_BYTES};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

/// Maximum byte length allowed for one resolved broker secret value.
pub const MAX_BROKER_SECRET_BYTES: usize = 64 * 1024;

/// Returns `true` for ASCII C0/DEL, C1 controls, BiDi override/isolate markers, and zero-width chars.
#[allow(dead_code)]
pub(crate) use srx_proto::is_invisible_or_control as is_bidi_or_invisible_control;

/// Parses and validates an opaque `aws://`, `op://`, or `keychain://` credential reference.
///
/// Delegates to [`srx_policy::parse_broker_secret_ref`] so `srx-bots` and `srx-sandbox` share
/// one canonical parser without adding an `srx-bots -> srx-sandbox` dependency edge.
pub fn parse_broker_secret_ref(raw: &str) -> Result<BrokerSecretRef, SandboxError> {
    srx_policy::parse_broker_secret_ref(raw).map_err(|e| SandboxError::PolicyDenied(e.to_string()))
}

/// Resolves validated [`BrokerSecretRef`] values strictly inside the host broker process.
pub trait BrokerSecretResolver: Send + Sync {
    fn resolve(&self, reference: &BrokerSecretRef) -> Result<String, SandboxError>;
}

/// In-memory [`BrokerSecretResolver`] for tests and explicit broker fixture injection.
#[derive(Default)]
pub struct InMemoryBrokerResolver {
    secrets: BTreeMap<String, Zeroizing<String>>,
}

impl InMemoryBrokerResolver {
    /// Creates an empty broker secret map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a secret under a validated opaque reference without echoing the value in errors.
    pub fn insert(&mut self, raw_ref: &str, value: impl Into<String>) -> Result<(), SandboxError> {
        let parsed = parse_broker_secret_ref(raw_ref)?;
        let secret = Zeroizing::new(value.into());
        if secret.is_empty() || secret.len() > MAX_BROKER_SECRET_BYTES || secret.contains('\0') {
            return Err(SandboxError::PolicyDenied(
                "broker secret value must be non-empty, NUL-free, and within size limits"
                    .to_owned(),
            ));
        }
        self.secrets.insert(parsed.redacted_label(), secret);
        Ok(())
    }
}

impl BrokerSecretResolver for InMemoryBrokerResolver {
    fn resolve(&self, reference: &BrokerSecretRef) -> Result<String, SandboxError> {
        let label = reference.redacted_label();
        self.secrets
            .get(&label)
            .map(|v| v.as_str().to_owned())
            .ok_or_else(|| {
                SandboxError::PolicyDenied(format!("broker reference not found: {label}"))
            })
    }
}

/// Callback used by [`KeychainBrokerResolver`] to load `(service, account)` secrets.
#[cfg(feature = "proxy")]
pub type KeychainLoaderFn = dyn Fn(&str, &str) -> Result<Zeroizing<String>, String> + Send + Sync;

/// Default timeout (`5 s`) enforced around OS keychain lookups.
#[cfg(feature = "proxy")]
pub const KEYCHAIN_LOOKUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Caching OS keychain [`BrokerSecretResolver`] owned strictly by `srx-proxy`.
///
/// Guards an in-process `std::sync::RwLock<BTreeMap<String, Zeroizing<String>>>` cache
/// that is never held across `.await`. Cache misses run inside `spawn_blocking`.
#[cfg(feature = "proxy")]
pub struct KeychainBrokerResolver {
    cache: std::sync::RwLock<BTreeMap<String, Zeroizing<String>>>,
    loader: std::sync::Arc<KeychainLoaderFn>,
}

#[cfg(feature = "proxy")]
impl Default for KeychainBrokerResolver {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "proxy")]
impl KeychainBrokerResolver {
    /// Creates a resolver backed by `srx_sandbox_sys::keychain::read_secret`.
    pub fn new() -> Self {
        Self::with_loader(std::sync::Arc::new(|service, account| {
            srx_sandbox_sys::keychain::read_secret(service, account).map_err(|e| e.to_string())
        }))
    }

    /// Creates a resolver backed by a custom loader (used by deterministic unit tests).
    pub fn with_loader(loader: std::sync::Arc<KeychainLoaderFn>) -> Self {
        Self {
            cache: std::sync::RwLock::new(BTreeMap::new()),
            loader,
        }
    }

    /// Clears all cached secrets (for example after a `0x0094` reload hint).
    pub fn invalidate_all(&self) {
        if let Ok(mut guard) = self.cache.write() {
            guard.clear();
        }
    }

    /// Evicts one validated reference from the in-process cache.
    pub fn invalidate(&self, raw_ref: &str) {
        if let Ok(parsed) = parse_broker_secret_ref(raw_ref)
            && let Ok(mut guard) = self.cache.write()
        {
            guard.remove(&parsed.redacted_label());
        }
    }

    fn parse_keychain_pair(reference: &BrokerSecretRef) -> Result<(String, String), SandboxError> {
        let label = reference.redacted_label();
        let Some(rest) = label.strip_prefix("keychain://") else {
            return Err(SandboxError::PolicyDenied(format!(
                "unsupported broker scheme for OS keychain resolver: {label}"
            )));
        };
        let Some((service, account)) = rest.split_once('/') else {
            return Err(SandboxError::PolicyDenied(format!(
                "invalid keychain reference (expected keychain://<service>/<account>): {label}"
            )));
        };
        if service.is_empty() || account.is_empty() || account.contains('/') {
            return Err(SandboxError::PolicyDenied(format!(
                "invalid keychain reference segments: {label}"
            )));
        }
        Ok((service.to_owned(), account.to_owned()))
    }

    fn read_cached(&self, label: &str) -> Option<Zeroizing<String>> {
        self.cache.read().ok().and_then(|guard| {
            guard
                .get(label)
                .map(|v| Zeroizing::new(v.as_str().to_owned()))
        })
    }

    fn store_cached(&self, label: String, secret: &Zeroizing<String>) {
        if let Ok(mut guard) = self.cache.write() {
            guard.insert(label, Zeroizing::new(secret.as_str().to_owned()));
        }
    }

    /// Resolves `reference` asynchronously with a bounded `spawn_blocking` lookup timeout.
    pub async fn resolve_with_timeout(
        &self,
        reference: &BrokerSecretRef,
        timeout: std::time::Duration,
    ) -> Result<Zeroizing<String>, SandboxError> {
        let label = reference.redacted_label();
        if let Some(hit) = self.read_cached(&label) {
            return Ok(hit);
        }
        let (service, account) = Self::parse_keychain_pair(reference)?;
        let loader = std::sync::Arc::clone(&self.loader);
        let join = tokio::time::timeout(
            timeout,
            tokio::task::spawn_blocking(move || loader(&service, &account)),
        )
        .await
        .map_err(|_| SandboxError::PolicyDenied("keychain locked or timed out".to_owned()))?
        .map_err(|_| SandboxError::PolicyDenied("keychain lookup task failed".to_owned()))?;
        let secret = join
            .map_err(|_| SandboxError::PolicyDenied(format!("keychain lookup failed: {label}")))?;
        if secret.is_empty() || secret.len() > MAX_BROKER_SECRET_BYTES || secret.contains('\0') {
            return Err(SandboxError::PolicyDenied(
                "keychain secret value is empty, NUL-bearing, or oversized".to_owned(),
            ));
        }
        self.store_cached(label, &secret);
        Ok(secret)
    }
}

#[cfg(feature = "proxy")]
impl BrokerSecretResolver for KeychainBrokerResolver {
    fn resolve(&self, reference: &BrokerSecretRef) -> Result<String, SandboxError> {
        let label = reference.redacted_label();
        if let Some(hit) = self.read_cached(&label) {
            return Ok(hit.as_str().to_owned());
        }
        let (service, account) = Self::parse_keychain_pair(reference)?;
        let secret = (self.loader)(&service, &account)
            .map_err(|_| SandboxError::PolicyDenied(format!("keychain lookup failed: {label}")))?;
        if secret.is_empty() || secret.len() > MAX_BROKER_SECRET_BYTES || secret.contains('\0') {
            return Err(SandboxError::PolicyDenied(
                "keychain secret value is empty, NUL-bearing, or oversized".to_owned(),
            ));
        }
        self.store_cached(label, &secret);
        Ok(secret.as_str().to_owned())
    }
}

#[cfg(all(test, feature = "proxy"))]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn keychain_resolver_caches_and_invalidates() -> Result<(), Box<dyn std::error::Error>> {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let resolver = KeychainBrokerResolver::with_loader(Arc::new(move |svc, acct| {
            let n = calls_ref.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(Zeroizing::new(format!("{svc}:{acct}:v{n}")))
        }));
        let parsed = parse_broker_secret_ref("keychain://sharbh.anthropic/default")?;
        assert_eq!(resolver.resolve(&parsed)?, "sharbh.anthropic:default:v1");
        assert_eq!(resolver.resolve(&parsed)?, "sharbh.anthropic:default:v1");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        resolver.invalidate("keychain://sharbh.anthropic/default");
        assert_eq!(resolver.resolve(&parsed)?, "sharbh.anthropic:default:v2");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        resolver.invalidate_all();
        assert_eq!(resolver.resolve(&parsed)?, "sharbh.anthropic:default:v3");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        Ok(())
    }

    #[test]
    fn keychain_resolver_times_out_when_locked() -> Result<(), Box<dyn std::error::Error>> {
        let resolver = KeychainBrokerResolver::with_loader(Arc::new(|_svc, _acct| {
            std::thread::sleep(Duration::from_millis(200));
            Ok(Zeroizing::new("late".to_owned()))
        }));
        let parsed = parse_broker_secret_ref("keychain://sharbh.anthropic/locked")?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()?;
        let res = rt.block_on(resolver.resolve_with_timeout(&parsed, Duration::from_millis(30)));
        assert!(matches!(
            res,
            Err(SandboxError::PolicyDenied(msg)) if msg.contains("keychain locked or timed out")
        ));
        Ok(())
    }
}
