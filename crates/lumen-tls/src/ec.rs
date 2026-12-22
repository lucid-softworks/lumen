//! EC key generation through the optional OpenSSL 3 provider.
use super::{crypto_candidates, Library};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};

type Ptr = *mut c_void;

/// Return a SEC1 private key including the named curve and public point.
pub fn generate_secp256k1() -> Result<Vec<u8>, String> {
    let lib = Library::open_candidates(crypto_candidates())?;
    // SAFETY: The symbols use OpenSSL's C ABI. The EC variant takes one
    // additional string (group name). Keep lib alive until the key is freed.
    unsafe {
        let generate: unsafe extern "C" fn(Ptr, *const c_char, *const c_char, ...) -> Ptr =
            lib.function("EVP_PKEY_Q_keygen")?;
        let encode: unsafe extern "C" fn(Ptr, *mut *mut u8) -> c_int =
            lib.function("i2d_PrivateKey")?;
        let free: unsafe extern "C" fn(Ptr) = lib.function("EVP_PKEY_free")?;
        let key = generate(null_mut(), null(), c"EC".as_ptr(), c"secp256k1".as_ptr());
        if key.is_null() {
            return Err("secp256k1 unavailable in OpenSSL".into());
        }
        // i2d measures the immutable key when given a null output argument.
        let size = encode(key, null_mut());
        let mut der = vec![0; size.max(0) as usize];
        let success = size > 0 && encode(key, &mut der.as_mut_ptr()) == size;
        free(key);
        if !success {
            return Err("Failed to encode secp256k1 key".into());
        }
        Ok(der)
    }
}
