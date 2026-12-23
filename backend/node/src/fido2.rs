//! Doc 4 direct `libfido2` CTAP2 discoverable (resident) `hmac-secret` integration.
//!
//! Uses discoverable credentials (`fido_cred_set_rk(FIDO_OPT_TRUE)`) with a random 32-byte
//! `user_id` per enrollment (F2: never overwrites an existing resident credential!), a
//! deterministic `(network_id, member_id)` salt, and mandatory CTAP 2.1 UV + PIN
//! (`FIDO_OPT_TRUE`, F4). Refuses when >1 security key is connected (F5: never sprays a PIN
//! across unrelated keys) and returns ALL `0..fido_assert_count` assertions so the caller matches
//! against pinned roster entries (F3).

use lalia_proto::dm::HmacSecretOutput;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("wrong FIDO2 PIN")]
    WrongPin,
    #[error("FIDO2 PIN is blocked")]
    PinBlocked,
    #[error("FIDO2 PIN auth temporarily blocked (re-plug security key)")]
    PinAuthBlocked,
    #[error("FIDO2 PIN is not set on this security key")]
    PinNotSet,
    #[error("FIDO2 PIN is required")]
    PinRequired,
    #[error("no matching Lalia credential on this security key")]
    NoCredentials,
    #[error("FIDO2 touch cancelled")]
    Cancelled,
    #[error("FIDO2 touch timed out")]
    TimedOut,
    #[error("FIDO2 credential already exists")]
    CredentialExcluded,
    #[error("no FIDO2 security key detected")]
    NoKey,
    #[error("connect only one security key")]
    MultipleKeys,
    #[error("invalid FIDO2 input")]
    InvalidInput,
    #[error("libfido2: {0} failed")]
    Allocation(&'static str),
    #[error("libfido2: {operation} failed (rc=0x{code:x})")]
    Library { operation: &'static str, code: i32 },
    #[error("libfido2: missing credential id")]
    MissingCredentialId,
    #[error("libfido2: missing 32-byte hmac-secret output")]
    MissingOutput,
    #[error("credential created for user {}, but assertion failed: {reason}", hex::encode(.user))]
    Created {
        user: [u8; 32],
        reason: Box<ProviderError>,
    },
}

type Result<T> = std::result::Result<T, ProviderError>;

pub trait Fido2Provider: Send + Sync {
    /// Enroll a discoverable (resident) CTAP2 credential with `hmac-secret` + mandatory UV/PIN
    /// using a fresh random 32-byte `user_id` and return one initial `HmacSecretOutput` in RAM.
    fn enroll_resident_hmac_secret(
        &self,
        rp_id: &str,
        user_id: &[u8; 32],
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<HmacSecretOutput>;

    /// Assert discoverable CTAP2 credentials for `(rp_id, salt)` with mandatory UV/PIN (no allow
    /// list!) and return EVERY 32-byte `hmac-secret` assertion (`0..fido_assert_count`) in RAM.
    fn assert_resident_hmac_secrets(
        &self,
        rp_id: &str,
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<Vec<HmacSecretOutput>>;
}

/// Direct `libfido2` C FFI provider (CTAP2 USB/HID security keys; `libfido2 >= 1.10`).
#[cfg(feature = "libfido2")]
pub struct LibFido2Provider;

#[cfg(feature = "libfido2")]
mod sys {
    use super::ProviderError;
    use std::ffi::{c_char, c_int, c_uchar, c_void};

    pub const FIDO_OK: c_int = 0;
    pub const COSE_ES256: c_int = -7;
    pub const FIDO_EXT_HMAC_SECRET: c_int = 0x01;
    pub const FIDO_OPT_TRUE: c_int = 2; // from fido/types.h: OMIT=0, FALSE=1, TRUE=2

    // CTAP2 error codes from fido/err.h (F5)
    pub const FIDO_ERR_CREDENTIAL_EXCLUDED: c_int = 0x19;
    pub const FIDO_ERR_KEEPALIVE_CANCEL: c_int = 0x2d;
    pub const FIDO_ERR_NO_CREDENTIALS: c_int = 0x2e;
    pub const FIDO_ERR_USER_ACTION_TIMEOUT: c_int = 0x2f;
    pub const FIDO_ERR_PIN_INVALID: c_int = 0x31;
    pub const FIDO_ERR_PIN_BLOCKED: c_int = 0x32;
    pub const FIDO_ERR_PIN_AUTH_BLOCKED: c_int = 0x34;
    pub const FIDO_ERR_PIN_NOT_SET: c_int = 0x35;
    pub const FIDO_ERR_PIN_REQUIRED: c_int = 0x36;
    pub const FIDO_ERR_ACTION_TIMEOUT: c_int = 0x3a;

    #[repr(C)]
    pub struct fido_dev_t(c_void);
    #[repr(C)]
    pub struct fido_dev_info_t(c_void);
    #[repr(C)]
    pub struct fido_cred_t(c_void);
    #[repr(C)]
    pub struct fido_assert_t(c_void);

    #[link(name = "fido2")]
    unsafe extern "C" {
        pub fn fido_init(flags: c_int);
        pub fn fido_dev_info_new(n: usize) -> *mut fido_dev_info_t;
        pub fn fido_dev_info_free(devlist: *mut *mut fido_dev_info_t, n: usize);
        pub fn fido_dev_info_manifest(
            devlist: *mut fido_dev_info_t,
            ilen: usize,
            olen: *mut usize,
        ) -> c_int;
        pub fn fido_dev_info_ptr(
            devlist: *const fido_dev_info_t,
            i: usize,
        ) -> *const fido_dev_info_t;
        pub fn fido_dev_info_path(di: *const fido_dev_info_t) -> *const c_char;
        pub fn fido_dev_new() -> *mut fido_dev_t;
        pub fn fido_dev_free(dev: *mut *mut fido_dev_t);
        pub fn fido_dev_open(dev: *mut fido_dev_t, path: *const c_char) -> c_int;
        pub fn fido_dev_close(dev: *mut fido_dev_t) -> c_int;

        pub fn fido_cred_new() -> *mut fido_cred_t;
        pub fn fido_cred_free(cred: *mut *mut fido_cred_t);
        pub fn fido_cred_set_type(cred: *mut fido_cred_t, cose_alg: c_int) -> c_int;
        pub fn fido_cred_set_rk(cred: *mut fido_cred_t, opt: c_int) -> c_int;
        pub fn fido_cred_set_uv(cred: *mut fido_cred_t, opt: c_int) -> c_int;
        pub fn fido_cred_set_clientdata_hash(
            cred: *mut fido_cred_t,
            ptr: *const c_uchar,
            len: usize,
        ) -> c_int;
        pub fn fido_cred_set_rp(
            cred: *mut fido_cred_t,
            id: *const c_char,
            name: *const c_char,
        ) -> c_int;
        pub fn fido_cred_set_user(
            cred: *mut fido_cred_t,
            user_id: *const c_uchar,
            user_id_len: usize,
            name: *const c_char,
            display_name: *const c_char,
            icon: *const c_char,
        ) -> c_int;
        pub fn fido_cred_set_extensions(cred: *mut fido_cred_t, flags: c_int) -> c_int;
        pub fn fido_dev_make_cred(
            dev: *mut fido_dev_t,
            cred: *mut fido_cred_t,
            pin: *const c_char,
        ) -> c_int;
        pub fn fido_cred_id_ptr(cred: *const fido_cred_t) -> *const c_uchar;
        pub fn fido_cred_id_len(cred: *const fido_cred_t) -> usize;

        pub fn fido_assert_new() -> *mut fido_assert_t;
        pub fn fido_assert_free(assert: *mut *mut fido_assert_t);
        pub fn fido_assert_allow_cred(
            assert: *mut fido_assert_t,
            ptr: *const c_uchar,
            len: usize,
        ) -> c_int;
        pub fn fido_assert_set_clientdata_hash(
            assert: *mut fido_assert_t,
            ptr: *const c_uchar,
            len: usize,
        ) -> c_int;
        pub fn fido_assert_set_rp(assert: *mut fido_assert_t, id: *const c_char) -> c_int;
        pub fn fido_assert_set_uv(assert: *mut fido_assert_t, opt: c_int) -> c_int;
        pub fn fido_assert_set_extensions(assert: *mut fido_assert_t, flags: c_int) -> c_int;
        pub fn fido_assert_set_hmac_salt(
            assert: *mut fido_assert_t,
            ptr: *const c_uchar,
            len: usize,
        ) -> c_int;
        pub fn fido_dev_get_assert(
            dev: *mut fido_dev_t,
            assert: *mut fido_assert_t,
            pin: *const c_char,
        ) -> c_int;
        pub fn fido_assert_count(assert: *const fido_assert_t) -> usize;
        pub fn fido_assert_hmac_secret_ptr(
            assert: *const fido_assert_t,
            idx: usize,
        ) -> *const c_uchar;
        pub fn fido_assert_hmac_secret_len(assert: *const fido_assert_t, idx: usize) -> usize;
    }

    pub fn error(operation: &'static str, code: c_int) -> ProviderError {
        match code {
            FIDO_ERR_PIN_INVALID => ProviderError::WrongPin,
            FIDO_ERR_PIN_BLOCKED => ProviderError::PinBlocked,
            FIDO_ERR_PIN_AUTH_BLOCKED => ProviderError::PinAuthBlocked,
            FIDO_ERR_PIN_NOT_SET => ProviderError::PinNotSet,
            FIDO_ERR_PIN_REQUIRED => ProviderError::PinRequired,
            FIDO_ERR_NO_CREDENTIALS => ProviderError::NoCredentials,
            FIDO_ERR_KEEPALIVE_CANCEL => ProviderError::Cancelled,
            FIDO_ERR_USER_ACTION_TIMEOUT | FIDO_ERR_ACTION_TIMEOUT => ProviderError::TimedOut,
            FIDO_ERR_CREDENTIAL_EXCLUDED => ProviderError::CredentialExcluded,
            _ => ProviderError::Library { operation, code },
        }
    }
}

#[cfg(feature = "libfido2")]
static FIDO_INIT: std::sync::Once = std::sync::Once::new();

#[cfg(feature = "libfido2")]
impl LibFido2Provider {
    /// Enumerate connected FIDO2 authenticators and require EXACTLY ONE (F5: never spray a PIN
    /// across multiple connected keys!).
    fn single_device_path() -> Result<std::ffi::CString> {
        use std::ffi::{CStr, CString};
        FIDO_INIT.call_once(|| unsafe {
            sys::fido_init(0);
        });
        unsafe {
            let max_devs = 16usize;
            let list = sys::fido_dev_info_new(max_devs);
            if list.is_null() {
                return Err(ProviderError::Allocation("fido_dev_info_new"));
            }
            let mut found = 0usize;
            let rc = sys::fido_dev_info_manifest(list, max_devs, &mut found);
            let mut paths = Vec::new();
            if rc == sys::FIDO_OK {
                for i in 0..found {
                    let info = sys::fido_dev_info_ptr(list, i);
                    let raw = sys::fido_dev_info_path(info);
                    if !raw.is_null() {
                        paths.push(CString::from(CStr::from_ptr(raw)));
                    }
                }
            }
            let mut lp = list;
            sys::fido_dev_info_free(&mut lp, max_devs);
            if rc != sys::FIDO_OK {
                return Err(sys::error("fido_dev_info_manifest", rc));
            }
            match paths.len() {
                0 => Err(ProviderError::NoKey),
                1 => Ok(paths.pop().unwrap()),
                _ => Err(ProviderError::MultipleKeys),
            }
        }
    }

    fn assert_on_path(
        path: &std::ffi::CStr,
        rp_c: &std::ffi::CStr,
        salt: &[u8; 32],
        pin_c: &std::ffi::CStr,
        allow_cred_id: Option<&[u8]>,
    ) -> Result<Vec<HmacSecretOutput>> {
        let cdh = blake3::derive_key("lalia/fido2-assert-cdh/v1", salt);
        unsafe {
            let mut dev = sys::fido_dev_new();
            if dev.is_null() {
                return Err(ProviderError::Allocation("fido_dev_new"));
            }
            let open_rc = sys::fido_dev_open(dev, path.as_ptr());
            if open_rc != sys::FIDO_OK {
                sys::fido_dev_free(&mut dev);
                return Err(sys::error("fido_dev_open", open_rc));
            }
            let mut assert = sys::fido_assert_new();
            if assert.is_null() {
                sys::fido_dev_close(dev);
                sys::fido_dev_free(&mut dev);
                return Err(ProviderError::Allocation("fido_assert_new"));
            }
            let mut rc = sys::fido_assert_set_clientdata_hash(assert, cdh.as_ptr(), cdh.len());
            if rc == sys::FIDO_OK {
                rc = sys::fido_assert_set_rp(assert, rp_c.as_ptr());
            }
            if rc == sys::FIDO_OK
                && let Some(cid) = allow_cred_id
            {
                rc = sys::fido_assert_allow_cred(assert, cid.as_ptr(), cid.len());
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_assert_set_uv(assert, sys::FIDO_OPT_TRUE);
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_assert_set_extensions(assert, sys::FIDO_EXT_HMAC_SECRET);
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_assert_set_hmac_salt(assert, salt.as_ptr(), salt.len());
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_dev_get_assert(dev, assert, pin_c.as_ptr());
            }
            let res = if rc == sys::FIDO_OK {
                let count = sys::fido_assert_count(assert);
                let mut outs = Vec::with_capacity(count);
                for idx in 0..count {
                    let ptr = sys::fido_assert_hmac_secret_ptr(assert, idx);
                    let len = sys::fido_assert_hmac_secret_len(assert, idx);
                    if !ptr.is_null() && len >= 32 {
                        let mut secret = zeroize::Zeroizing::new([0u8; 32]);
                        secret.copy_from_slice(std::slice::from_raw_parts(ptr, 32));
                        outs.push(HmacSecretOutput::from_zeroizing(secret));
                    }
                }
                if outs.is_empty() {
                    Err(ProviderError::MissingOutput)
                } else {
                    Ok(outs)
                }
            } else {
                Err(sys::error("get_assert", rc))
            };
            sys::fido_assert_free(&mut assert);
            sys::fido_dev_close(dev);
            sys::fido_dev_free(&mut dev);
            res
        }
    }
}

#[cfg(feature = "libfido2")]
impl Fido2Provider for LibFido2Provider {
    fn enroll_resident_hmac_secret(
        &self,
        rp_id: &str,
        user_id: &[u8; 32],
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<HmacSecretOutput> {
        use std::ffi::CString;

        if pin.is_empty() {
            return Err(ProviderError::PinRequired);
        }
        let rp_c = CString::new(rp_id).map_err(|_| ProviderError::InvalidInput)?;
        let user_c = c"lalia-member";
        let pin_c = CString::new(pin).map_err(|_| ProviderError::InvalidInput)?;
        let cdh = blake3::derive_key("lalia/fido2-enroll-cdh/v1", salt);
        let path = Self::single_device_path()?;

        let make_rc = unsafe {
            let mut dev = sys::fido_dev_new();
            if dev.is_null() {
                return Err(ProviderError::Allocation("fido_dev_new"));
            }
            let open_rc = sys::fido_dev_open(dev, path.as_ptr());
            if open_rc != sys::FIDO_OK {
                sys::fido_dev_free(&mut dev);
                return Err(sys::error("fido_dev_open", open_rc));
            }
            let mut cred = sys::fido_cred_new();
            if cred.is_null() {
                sys::fido_dev_close(dev);
                sys::fido_dev_free(&mut dev);
                return Err(ProviderError::Allocation("fido_cred_new"));
            }
            let mut rc = sys::fido_cred_set_type(cred, sys::COSE_ES256);
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_rk(cred, sys::FIDO_OPT_TRUE);
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_uv(cred, sys::FIDO_OPT_TRUE);
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_clientdata_hash(cred, cdh.as_ptr(), cdh.len());
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_rp(cred, rp_c.as_ptr(), rp_c.as_ptr());
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_user(
                    cred,
                    user_id.as_ptr(),
                    user_id.len(),
                    user_c.as_ptr(),
                    user_c.as_ptr(),
                    std::ptr::null(),
                );
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_cred_set_extensions(cred, sys::FIDO_EXT_HMAC_SECRET);
            }
            if rc == sys::FIDO_OK {
                rc = sys::fido_dev_make_cred(dev, cred, pin_c.as_ptr());
            }
            let cred_id = if rc == sys::FIDO_OK {
                let ptr = sys::fido_cred_id_ptr(cred);
                let len = sys::fido_cred_id_len(cred);
                (!ptr.is_null() && len > 0).then(|| std::slice::from_raw_parts(ptr, len).to_vec())
            } else {
                None
            };
            sys::fido_cred_free(&mut cred);
            sys::fido_dev_close(dev);
            sys::fido_dev_free(&mut dev);
            (rc, cred_id)
        };
        let (make_rc, cred_id) = make_rc;
        if make_rc != sys::FIDO_OK {
            return Err(sys::error("make_cred", make_rc));
        }
        // A resident credential now exists. Never fall back to an unfiltered
        // assertion if the authenticator did not return its id.
        cred_id
            .as_deref()
            .ok_or(ProviderError::MissingCredentialId)
            .and_then(|id| Self::assert_on_path(&path, &rp_c, salt, &pin_c, Some(id)))
            .and_then(|outputs| {
                outputs
                    .into_iter()
                    .next()
                    .ok_or(ProviderError::MissingOutput)
            })
            .map_err(|reason| ProviderError::Created {
                user: *user_id,
                reason: Box::new(reason),
            })
    }

    fn assert_resident_hmac_secrets(
        &self,
        rp_id: &str,
        salt: &[u8; 32],
        pin: &str,
    ) -> Result<Vec<HmacSecretOutput>> {
        use std::ffi::CString;

        if pin.is_empty() {
            return Err(ProviderError::PinRequired);
        }
        let rp_c = CString::new(rp_id).map_err(|_| ProviderError::InvalidInput)?;
        let pin_c = CString::new(pin).map_err(|_| ProviderError::InvalidInput)?;
        let path = Self::single_device_path()?;
        Self::assert_on_path(&path, &rp_c, salt, &pin_c, None)
    }
}
