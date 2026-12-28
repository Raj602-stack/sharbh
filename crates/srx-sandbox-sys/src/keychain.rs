//! Feature-gated OS keychain leaf wrapper for macOS (`Security.framework`) and Windows (`CredMan`).
//!
//! Only `srx-proxy` links this module via `srx-sandbox/proxy`. Callers pass validated
//! `keychain://<service>/<account>` identifiers and receive `Zeroizing<String>` secrets.

use thiserror::Error;
use zeroize::Zeroizing;

/// Maximum UTF-8 byte length permitted for a keychain `service` or `account` segment.
pub const MAX_KEYCHAIN_SEGMENT_BYTES: usize = 128;

/// Maximum UTF-8 byte length permitted for a stored keychain secret.
pub const MAX_KEYCHAIN_SECRET_BYTES: usize = 64 * 1024;

/// Errors returned by OS keychain operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KeychainError {
    #[error("invalid keychain identifier: {0}")]
    InvalidIdentifier(String),
    #[error("invalid keychain secret: {0}")]
    InvalidSecret(String),
    #[error("keychain item not found")]
    NotFound,
    #[error("keychain is locked or timed out: {0}")]
    LockedOrTimedOut(String),
    #[error("keychain OS error ({code}): {detail}")]
    OsError { code: i32, detail: String },
    #[error("OS keychain unsupported: {0}")]
    Unsupported(&'static str),
}

/// Validates a keychain `service` or `account` segment strictly against traversal and controls.
pub fn validate_keychain_segment(label: &'static str, value: &str) -> Result<(), KeychainError> {
    if value.is_empty() {
        return Err(KeychainError::InvalidIdentifier(format!(
            "{label} must not be empty"
        )));
    }
    if value.len() > MAX_KEYCHAIN_SEGMENT_BYTES {
        return Err(KeychainError::InvalidIdentifier(format!(
            "{label} exceeds {MAX_KEYCHAIN_SEGMENT_BYTES} bytes"
        )));
    }
    if value.contains("..") {
        return Err(KeychainError::InvalidIdentifier(format!(
            "{label} must not contain '..'"
        )));
    }
    if value.chars().any(crate::is_bidi_or_invisible) {
        return Err(KeychainError::InvalidIdentifier(format!(
            "{label} contains invisible or BiDi control characters"
        )));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(KeychainError::InvalidIdentifier(format!(
            "{label} must contain only ASCII [A-Za-z0-9._:-]"
        )));
    }
    Ok(())
}

fn validate_secret(secret: &str) -> Result<(), KeychainError> {
    if secret.is_empty() {
        return Err(KeychainError::InvalidSecret(
            "secret must not be empty".to_owned(),
        ));
    }
    if secret.len() > MAX_KEYCHAIN_SECRET_BYTES {
        return Err(KeychainError::InvalidSecret(format!(
            "secret exceeds {MAX_KEYCHAIN_SECRET_BYTES} bytes"
        )));
    }
    if secret.bytes().any(|b| b == 0) {
        return Err(KeychainError::InvalidSecret(
            "secret must not contain NUL bytes".to_owned(),
        ));
    }
    if secret.chars().any(crate::is_bidi_or_invisible) {
        return Err(KeychainError::InvalidSecret(
            "secret contains invisible or BiDi control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Maps a macOS `OSStatus` (`errSec*`) code into a typed [`KeychainError`].
#[cfg(any(target_os = "macos", test))]
pub(crate) fn map_macos_osstatus(status: i32) -> KeychainError {
    match status {
        -25300 => KeychainError::NotFound,
        -25293 => KeychainError::LockedOrTimedOut("errSecAuthFailed (-25293)".to_owned()),
        -128 => KeychainError::LockedOrTimedOut("errSecUserCanceled (-128)".to_owned()),
        -25308 => {
            KeychainError::LockedOrTimedOut("errSecInteractionNotAllowed (-25308)".to_owned())
        }
        code => KeychainError::OsError {
            code,
            detail: "macOS Security framework call failed".to_owned(),
        },
    }
}

/// Stores or replaces a generic password in the host OS keychain.
pub fn store_secret(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    validate_keychain_segment("service", service)?;
    validate_keychain_segment("account", account)?;
    validate_secret(secret)?;
    platform_store_secret(service, account, secret)
}

/// Reads a generic password from the host OS keychain into a [`Zeroizing`] buffer.
pub fn read_secret(service: &str, account: &str) -> Result<Zeroizing<String>, KeychainError> {
    validate_keychain_segment("service", service)?;
    validate_keychain_segment("account", account)?;
    platform_read_secret(service, account)
}

/// Deletes a generic password from the host OS keychain.
pub fn delete_secret(service: &str, account: &str) -> Result<(), KeychainError> {
    validate_keychain_segment("service", service)?;
    validate_keychain_segment("account", account)?;
    platform_delete_secret(service, account)
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos {
    use super::{KeychainError, map_macos_osstatus};
    use std::ffi::c_void;
    use std::ptr;
    use zeroize::Zeroizing;

    const ERR_SEC_SUCCESS: i32 = 0;
    const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        fn SecKeychainFindGenericPassword(
            keychain_or_array: *const c_void,
            service_name_len: u32,
            service_name: *const u8,
            account_name_len: u32,
            account_name: *const u8,
            password_len: *mut u32,
            password_data: *mut *mut c_void,
            item_ref: *mut *mut c_void,
        ) -> i32;

        fn SecKeychainAddGenericPassword(
            keychain: *const c_void,
            service_name_len: u32,
            service_name: *const u8,
            account_name_len: u32,
            account_name: *const u8,
            password_len: u32,
            password_data: *const c_void,
            item_ref: *mut *mut c_void,
        ) -> i32;

        fn SecKeychainItemModifyContent(
            item_ref: *mut c_void,
            attr_list: *const c_void,
            length: u32,
            data: *const c_void,
        ) -> i32;

        fn SecKeychainItemDelete(item_ref: *mut c_void) -> i32;

        fn SecKeychainItemFreeContent(attr_list: *mut c_void, data: *mut c_void) -> i32;
    }

    struct CfItemGuard(*mut c_void);

    impl Drop for CfItemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was retained by Security.framework (`Find`/`Add`) and is released once.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    struct PasswordDataGuard(*mut c_void);

    impl Drop for PasswordDataGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `SecKeychainFindGenericPassword`.
                unsafe {
                    let _ = SecKeychainItemFreeContent(ptr::null_mut(), self.0);
                }
            }
        }
    }

    pub(super) fn store(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
        let svc_len = u32::try_from(service.len())
            .map_err(|_| KeychainError::InvalidIdentifier("service too long".to_owned()))?;
        let acct_len = u32::try_from(account.len())
            .map_err(|_| KeychainError::InvalidIdentifier("account too long".to_owned()))?;
        let sec_len = u32::try_from(secret.len())
            .map_err(|_| KeychainError::InvalidSecret("secret too long".to_owned()))?;
        let mut item_ref: *mut c_void = ptr::null_mut();
        // SAFETY: All slices stay live for the duration of the synchronous FFI call and lengths match.
        let status = unsafe {
            SecKeychainAddGenericPassword(
                ptr::null(),
                svc_len,
                service.as_ptr(),
                acct_len,
                account.as_ptr(),
                sec_len,
                secret.as_ptr().cast::<c_void>(),
                &mut item_ref,
            )
        };
        let _guard = CfItemGuard(item_ref);
        if status == ERR_SEC_SUCCESS {
            return Ok(());
        }
        if status != ERR_SEC_DUPLICATE_ITEM {
            return Err(map_macos_osstatus(status));
        }

        let mut existing_ref: *mut c_void = ptr::null_mut();
        // SAFETY: Passing null for `password_len`/`password_data` requests only `item_ref`.
        let find_status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                svc_len,
                service.as_ptr(),
                acct_len,
                account.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut existing_ref,
            )
        };
        let _existing_guard = CfItemGuard(existing_ref);
        if find_status != ERR_SEC_SUCCESS {
            return Err(map_macos_osstatus(find_status));
        }
        // SAFETY: `existing_ref` is non-null after `ERR_SEC_SUCCESS`, and `secret` stays live.
        let mod_status = unsafe {
            SecKeychainItemModifyContent(
                existing_ref,
                ptr::null(),
                sec_len,
                secret.as_ptr().cast::<c_void>(),
            )
        };
        if mod_status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(map_macos_osstatus(mod_status))
        }
    }

    pub(super) fn read(service: &str, account: &str) -> Result<Zeroizing<String>, KeychainError> {
        let svc_len = u32::try_from(service.len())
            .map_err(|_| KeychainError::InvalidIdentifier("service too long".to_owned()))?;
        let acct_len = u32::try_from(account.len())
            .map_err(|_| KeychainError::InvalidIdentifier("account too long".to_owned()))?;
        let mut pw_len: u32 = 0;
        let mut pw_data: *mut c_void = ptr::null_mut();
        // SAFETY: Passing null for `item_ref` retrieves only password bytes freed by `PasswordDataGuard`.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                svc_len,
                service.as_ptr(),
                acct_len,
                account.as_ptr(),
                &mut pw_len,
                &mut pw_data,
                ptr::null_mut(),
            )
        };
        let _pw_guard = PasswordDataGuard(pw_data);
        if status != ERR_SEC_SUCCESS {
            return Err(map_macos_osstatus(status));
        }
        if pw_data.is_null() {
            return Err(KeychainError::OsError {
                code: -1,
                detail: "macOS keychain returned null password buffer".to_owned(),
            });
        }
        let len = usize::try_from(pw_len).map_err(|_| KeychainError::OsError {
            code: -1,
            detail: "macOS keychain returned invalid password length".to_owned(),
        })?;
        if len > super::MAX_KEYCHAIN_SECRET_BYTES {
            return Err(KeychainError::InvalidSecret(format!(
                "stored secret exceeds {} bytes",
                super::MAX_KEYCHAIN_SECRET_BYTES
            )));
        }
        // SAFETY: `pw_data` points to `len` readable bytes allocated by Security.framework until drop.
        let slice = unsafe { std::slice::from_raw_parts(pw_data.cast::<u8>(), len) };
        let copied = Zeroizing::new(slice.to_vec());
        String::from_utf8(copied.to_vec())
            .map(Zeroizing::new)
            .map_err(|_| {
                KeychainError::InvalidSecret("stored secret is not valid UTF-8".to_owned())
            })
    }

    pub(super) fn delete(service: &str, account: &str) -> Result<(), KeychainError> {
        let svc_len = u32::try_from(service.len())
            .map_err(|_| KeychainError::InvalidIdentifier("service too long".to_owned()))?;
        let acct_len = u32::try_from(account.len())
            .map_err(|_| KeychainError::InvalidIdentifier("account too long".to_owned()))?;
        let mut item_ref: *mut c_void = ptr::null_mut();
        // SAFETY: Retrieving only `item_ref` for deletion and releasing via `CfItemGuard`.
        let status = unsafe {
            SecKeychainFindGenericPassword(
                ptr::null(),
                svc_len,
                service.as_ptr(),
                acct_len,
                account.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut item_ref,
            )
        };
        let _guard = CfItemGuard(item_ref);
        if status != ERR_SEC_SUCCESS {
            return Err(map_macos_osstatus(status));
        }
        // SAFETY: `item_ref` is valid after `ERR_SEC_SUCCESS`.
        let del_status = unsafe { SecKeychainItemDelete(item_ref) };
        if del_status == ERR_SEC_SUCCESS {
            Ok(())
        } else {
            Err(map_macos_osstatus(del_status))
        }
    }
}

#[cfg(target_os = "macos")]
fn platform_store_secret(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    macos::store(service, account, secret)
}

#[cfg(target_os = "macos")]
fn platform_read_secret(service: &str, account: &str) -> Result<Zeroizing<String>, KeychainError> {
    macos::read(service, account)
}

#[cfg(target_os = "macos")]
fn platform_delete_secret(service: &str, account: &str) -> Result<(), KeychainError> {
    macos::delete(service, account)
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows {
    use super::KeychainError;
    use std::ptr;
    use windows_sys::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };
    use zeroize::Zeroizing;

    fn target_utf16(service: &str, account: &str) -> Vec<u16> {
        format!("sharbh:{service}/{account}")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn store(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
        let mut target = target_utf16(service, account);
        let mut blob = Zeroizing::new(secret.as_bytes().to_vec());
        let blob_len = u32::try_from(blob.len())
            .map_err(|_| KeychainError::InvalidSecret("secret too long".to_owned()))?;
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            Comment: ptr::null_mut(),
            LastWritten: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob_len,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: ptr::null_mut(),
            TargetAlias: ptr::null_mut(),
            UserName: ptr::null_mut(),
        };
        // SAFETY: `target` and `blob` remain pinned in memory for the synchronous `CredWriteW` call.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(KeychainError::OsError {
                code: -1,
                detail: "CredWriteW failed".to_owned(),
            })
        }
    }

    pub(super) fn read(service: &str, account: &str) -> Result<Zeroizing<String>, KeychainError> {
        let target = target_utf16(service, account);
        let mut cred_ptr: *mut CREDENTIALW = ptr::null_mut();
        // SAFETY: `target` is NUL-terminated UTF-16 and `cred_ptr` receives a CredFree-managed struct.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok == 0 {
            return Err(KeychainError::NotFound);
        }
        struct CredGuard(*mut CREDENTIALW);
        impl Drop for CredGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` was allocated by `CredReadW`.
                    unsafe { CredFree(self.0.cast()) };
                }
            }
        }
        let _guard = CredGuard(cred_ptr);
        // SAFETY: `cred_ptr` is non-null after `CredReadW` returns nonzero.
        let cred = unsafe { &*cred_ptr };
        if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
            return Err(KeychainError::NotFound);
        }
        let len = cred.CredentialBlobSize as usize;
        if len > super::MAX_KEYCHAIN_SECRET_BYTES {
            return Err(KeychainError::InvalidSecret(format!(
                "stored secret exceeds {} bytes",
                super::MAX_KEYCHAIN_SECRET_BYTES
            )));
        }
        // SAFETY: `CredentialBlob` holds `len` readable bytes valid until `CredGuard` drops.
        let raw = unsafe { std::slice::from_raw_parts(cred.CredentialBlob, len) };
        let copied = Zeroizing::new(raw.to_vec());
        String::from_utf8(copied.to_vec())
            .map(Zeroizing::new)
            .map_err(|_| {
                KeychainError::InvalidSecret("stored secret is not valid UTF-8".to_owned())
            })
    }

    pub(super) fn delete(service: &str, account: &str) -> Result<(), KeychainError> {
        let target = target_utf16(service, account);
        // SAFETY: `target` is NUL-terminated UTF-16.
        let ok = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(KeychainError::NotFound)
        }
    }
}

#[cfg(target_os = "windows")]
fn platform_store_secret(service: &str, account: &str, secret: &str) -> Result<(), KeychainError> {
    windows::store(service, account, secret)
}

#[cfg(target_os = "windows")]
fn platform_read_secret(service: &str, account: &str) -> Result<Zeroizing<String>, KeychainError> {
    windows::read(service, account)
}

#[cfg(target_os = "windows")]
fn platform_delete_secret(service: &str, account: &str) -> Result<(), KeychainError> {
    windows::delete(service, account)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_store_secret(
    _service: &str,
    _account: &str,
    _secret: &str,
) -> Result<(), KeychainError> {
    Err(KeychainError::Unsupported(
        "OS keychain backend not available on this target",
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_read_secret(
    _service: &str,
    _account: &str,
) -> Result<Zeroizing<String>, KeychainError> {
    Err(KeychainError::Unsupported(
        "OS keychain backend not available on this target",
    ))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_delete_secret(_service: &str, _account: &str) -> Result<(), KeychainError> {
    Err(KeychainError::Unsupported(
        "OS keychain backend not available on this target",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_keychain_segments_strictly() {
        assert!(validate_keychain_segment("service", "sharbh.anthropic").is_ok());
        assert!(validate_keychain_segment("account", "work-profile_1:main").is_ok());
        assert!(validate_keychain_segment("service", "").is_err());
        assert!(validate_keychain_segment("service", "a/b").is_err());
        assert!(validate_keychain_segment("service", "a..b").is_err());
        assert!(validate_keychain_segment("service", "a\0b").is_err());
        assert!(validate_keychain_segment("service", "bad\u{202E}id").is_err());
        let too_long = "s".repeat(MAX_KEYCHAIN_SEGMENT_BYTES + 1);
        assert!(validate_keychain_segment("service", &too_long).is_err());
    }

    #[test]
    fn store_secret_rejects_invalid_secrets_before_os_call() {
        assert!(matches!(
            store_secret("sharbh.anthropic", "default", ""),
            Err(KeychainError::InvalidSecret(_))
        ));
        assert!(matches!(
            store_secret("sharbh.anthropic", "default", "sk-\0bad"),
            Err(KeychainError::InvalidSecret(_))
        ));
        assert!(matches!(
            store_secret("sharbh.anthropic", "default", "sk-\u{200B}bad"),
            Err(KeychainError::InvalidSecret(_))
        ));
        let oversize = "a".repeat(MAX_KEYCHAIN_SECRET_BYTES + 1);
        assert!(matches!(
            store_secret("sharbh.anthropic", "default", &oversize),
            Err(KeychainError::InvalidSecret(_))
        ));
    }

    #[test]
    fn maps_macos_osstatus_codes_to_typed_errors() {
        assert_eq!(map_macos_osstatus(-25300), KeychainError::NotFound);
        assert!(matches!(
            map_macos_osstatus(-25293),
            KeychainError::LockedOrTimedOut(_)
        ));
        assert!(matches!(
            map_macos_osstatus(-128),
            KeychainError::LockedOrTimedOut(_)
        ));
        assert!(matches!(
            map_macos_osstatus(-25308),
            KeychainError::LockedOrTimedOut(_)
        ));
        assert!(matches!(
            map_macos_osstatus(-50),
            KeychainError::OsError { code: -50, .. }
        ));
    }
}
