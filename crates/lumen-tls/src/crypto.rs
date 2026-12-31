//! Optional system libcrypto operations. Keep the library loaded for the
//! lifetime of each thread, including while any EVP objects are being freed.
use super::{crypto_candidates, Library};
use std::ffi::{c_char, c_int, c_long, c_void};
use std::ptr::{null, null_mut};

thread_local! {
    static LIB:Option<Library>=Library::open_candidates(crypto_candidates()).ok();
}

pub fn equal(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    LIB.with(|lib| {
        type Compare = unsafe extern "C" fn(*const c_void, *const c_void, usize) -> c_int;
        // SAFETY: Both slices are readable for the entire common length.
        if let Some(compare) = lib
            .as_ref()
            .and_then(|lib| unsafe { lib.function::<Compare>("CRYPTO_memcmp").ok() })
        {
            return unsafe { compare(a.as_ptr().cast(), b.as_ptr().cast(), a.len()) == 0 };
        }
        // Without OpenSSL, consume every byte and prevent the optimizer
        // from replacing the reduction with an early-exit comparison.
        let mut diff = 0;
        for (&x, &y) in a.iter().zip(b) {
            diff |= std::hint::black_box(x ^ y);
        }
        diff == 0
    })
}

type Ptr = *mut c_void;
type Free = unsafe extern "C" fn(Ptr);
struct Owned(Ptr, Free);
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: Only constructed with a matching destructor inside LIB.with.
        unsafe { (self.1)(self.0) }
    }
}

fn check(ok: bool) -> Result<(), String> {
    if ok {
        Ok(())
    } else {
        Err("OpenSSL key operation failed".into())
    }
}

fn decode(lib: &Library, der: &[u8], private: bool) -> Result<Owned, String> {
    let len = c_long::try_from(der.len()).map_err(|_| "Key too large")?;
    let mut p = der.as_ptr();
    // SAFETY: d2i reads at most len bytes and advances a local cursor.
    unsafe {
        let decode: unsafe extern "C" fn(*mut Ptr, *mut *const u8, c_long) -> Ptr =
            lib.function(if private {
                "d2i_AutoPrivateKey"
            } else {
                "d2i_PUBKEY"
            })?;
        let free: Free = lib.function("EVP_PKEY_free")?;
        let key = Owned(decode(null_mut(), &mut p, len), free);
        check(!key.0.is_null() && p == der.as_ptr().add(der.len()))?;
        Ok(key)
    }
}

fn encode(lib: &Library, key: &Owned, private: bool) -> Result<Vec<u8>, String> {
    // SAFETY: Measure and serialize the same immutable key, with a local
    // cursor so i2d never changes the allocation pointer owned by Vec.
    unsafe {
        let encode: unsafe extern "C" fn(Ptr, *mut *mut u8) -> c_int =
            lib.function(if private {
                "i2d_PrivateKey"
            } else {
                "i2d_PUBKEY"
            })?;
        let len = encode(key.0, null_mut());
        check(len > 0)?;
        let mut der = vec![0; len as usize];
        check(encode(key.0, &mut der.as_mut_ptr()) == len)?;
        Ok(der)
    }
}

/// Absence selects the portable implementation. Once a provider accepts
/// the operation, its errors are final, including invalid peer keys.
pub fn available() -> bool {
    LIB.with(|lib| {
        lib.as_ref().is_some_and(|lib| unsafe {
            lib.function::<*const c_void>("EVP_PKEY_Q_keygen").is_ok()
        })
    })
}

pub fn rsa_key(bits: usize) -> Result<Vec<u8>, String> {
    check((512..=8192).contains(&bits))?;
    LIB.with(|lib| {
        let lib = lib.as_ref().ok_or("OpenSSL unavailable")?;
        // SAFETY: The RSA variant takes one size_t argument.
        unsafe {
            let generate: unsafe extern "C" fn(Ptr, *const c_char, *const c_char, ...) -> Ptr =
                lib.function("EVP_PKEY_Q_keygen")?;
            let free: Free = lib.function("EVP_PKEY_free")?;
            let key = Owned(generate(null_mut(), null(), c"RSA".as_ptr(), bits), free);
            check(!key.0.is_null())?;
            encode(lib, &key, true)
        }
    })
}

pub enum Operation<'a> {
    PublicKey,
    Derive(&'a [u8]),
    Sign(&'a [u8]),
    Verify(&'a [u8], &'a [u8]),
    RsaPublic(&'a [u8]),
    RsaPrivate(&'a [u8]),
}

pub fn asymmetric(der: &[u8], op: Operation<'_>) -> Result<Vec<u8>, String> {
    use Operation::*;
    LIB.with(|lib| {
        let lib = lib.as_ref().ok_or("OpenSSL unavailable")?;
        let key = decode(lib, der, !matches!(op, Verify(..) | RsaPublic(_)))?;
        if matches!(op, PublicKey) {
            return encode(lib, &key, false);
        }
        // SAFETY: The context borrows a live EVP_PKEY. Each output operation
        // first queries the required buffer size, then writes to that slice.
        unsafe {
            let new: unsafe extern "C" fn(Ptr, Ptr) -> Ptr = lib.function("EVP_PKEY_CTX_new")?;
            let free: Free = lib.function("EVP_PKEY_CTX_free")?;
            let ctx = Owned(new(key.0, null_mut()), free);
            let p = ctx.0;
            check(!p.is_null())?;
            let init: unsafe extern "C" fn(Ptr) -> c_int = lib.function(match op {
                Derive(_) => "EVP_PKEY_derive_init",
                Sign(_) => "EVP_PKEY_sign_init",
                Verify(..) => "EVP_PKEY_verify_init",
                RsaPublic(_) => "EVP_PKEY_encrypt_init",
                RsaPrivate(_) => "EVP_PKEY_decrypt_init",
                PublicKey => unreachable!(),
            })?;
            check(init(p) > 0)?;
            match op {
                PublicKey => unreachable!(),
                Derive(peer) => {
                    let peer = decode(lib, peer, false)?;
                    let set: unsafe extern "C" fn(Ptr, Ptr) -> c_int =
                        lib.function("EVP_PKEY_derive_set_peer")?;
                    let derive: unsafe extern "C" fn(Ptr, *mut u8, *mut usize) -> c_int =
                        lib.function("EVP_PKEY_derive")?;
                    check(set(p, peer.0) > 0)?;
                    sized_output(|out, len| derive(p, out, len))
                }
                Verify(hash, sig) => {
                    let verify: unsafe extern "C" fn(
                        Ptr,
                        *const u8,
                        usize,
                        *const u8,
                        usize,
                    ) -> c_int = lib.function("EVP_PKEY_verify")?;
                    Ok(vec![u8::from(
                        verify(p, sig.as_ptr(), sig.len(), hash.as_ptr(), hash.len()) == 1,
                    )])
                }
                Sign(data) | RsaPublic(data) | RsaPrivate(data) => {
                    let name = if matches!(op, Sign(_)) {
                        "EVP_PKEY_sign"
                    } else {
                        // The Node shim has already applied the requested padding.
                        let padding: unsafe extern "C" fn(Ptr, c_int) -> c_int =
                            lib.function("EVP_PKEY_CTX_set_rsa_padding")?;
                        const RSA_NO_PADDING: c_int = 3;
                        check(padding(p, RSA_NO_PADDING) > 0)?;
                        if matches!(op, RsaPublic(_)) {
                            "EVP_PKEY_encrypt"
                        } else {
                            "EVP_PKEY_decrypt"
                        }
                    };
                    let transform: unsafe extern "C" fn(
                        Ptr,
                        *mut u8,
                        *mut usize,
                        *const u8,
                        usize,
                    ) -> c_int = lib.function(name)?;
                    sized_output(|out, len| transform(p, out, len, data.as_ptr(), data.len()))
                }
            }
        }
    })
}

fn sized_output(call: impl Fn(*mut u8, &mut usize) -> c_int) -> Result<Vec<u8>, String> {
    let mut len = 0;
    check(call(null_mut(), &mut len) > 0)?;
    let mut out = vec![0; len];
    check(call(out.as_mut_ptr(), &mut len) > 0 && len <= out.len())?;
    out.truncate(len);
    Ok(out)
}
