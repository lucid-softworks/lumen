//! Optional OpenSSL 3 authenticated ciphers for node:crypto.
use super::{crypto_candidates, Library};
use std::ffi::{c_char, c_int, c_void};
use std::ptr::{null, null_mut};

type Ptr = *mut c_void;
type Free = unsafe extern "C" fn(Ptr);
struct Owned(Ptr, Free);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { (self.1)(self.0) }
    }
}

#[derive(Clone, Copy)]
pub enum Mode {
    Ccm,
    Ocb,
    ChaCha20Poly1305,
}

impl Mode {
    fn fetch(self, lib: &Library) -> Result<Owned, String> {
        let name = match self {
            Self::Ccm => c"AES-128-CCM",
            Self::ChaCha20Poly1305 => c"CHACHA20-POLY1305",
            Self::Ocb => c"AES-256-OCB",
        };
        unsafe {
            let fetch: unsafe extern "C" fn(Ptr, *const c_char, *const c_char) -> Ptr =
                lib.function("EVP_CIPHER_fetch")?;
            let free: Free = lib.function("EVP_CIPHER_free")?;
            let cipher = fetch(null_mut(), name.as_ptr(), null());
            if cipher.is_null() {
                return Err("Cipher unavailable in OpenSSL".into());
            }
            Ok(Owned(cipher, free))
        }
    }

    pub fn available(self) -> bool {
        let Ok(lib) = Library::open_candidates(crypto_candidates()) else {
            return false;
        };
        self.fetch(&lib).is_ok()
    }

    /// Encryption returns ciphertext followed by the tag. Decryption never
    /// releases unauthenticated output, including when CCM fails at Update.
    pub fn process(
        self,
        key: &[u8],
        iv: &[u8],
        aad: &[u8],
        data: &[u8],
        tag_len: usize,
        tag: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let ccm = matches!(self, Self::Ccm);
        let chacha = matches!(self, Self::ChaCha20Poly1305);
        let valid = if chacha {
            key.len() == 32 && iv.len() == 12 && tag_len == 16
        } else if ccm {
            key.len() == 16
                && (7..=13).contains(&iv.len())
                && (4..=16).contains(&tag_len)
                && tag_len.is_multiple_of(2)
        } else {
            key.len() == 32 && (1..=15).contains(&iv.len()) && (1..=16).contains(&tag_len)
        };
        if !valid
            || tag.is_some_and(|t| t.len() != tag_len)
            || data.len() > c_int::MAX as usize - 32
            || aad.len() > c_int::MAX as usize
        {
            return Err("Invalid authenticated cipher parameters".into());
        }
        let lib = Library::open_candidates(crypto_candidates())?;
        let cipher = self.fetch(&lib)?;
        let mut output = vec![0; data.len() + 32];
        let enc = c_int::from(tag.is_none());
        let mut mac = [0u8; 16];
        if let Some(t) = tag {
            mac[..tag_len].copy_from_slice(t);
        }
        const SET_IVLEN: c_int = 0x9;
        const GET_TAG: c_int = 0x10;
        const SET_TAG: c_int = 0x11;
        fn check(result: c_int) -> Result<(), String> {
            if result == 1 {
                Ok(())
            } else {
                Err("Unsupported state or unable to authenticate data".into())
            }
        }
        // SAFETY: EVP function signatures match OpenSSL 3. The library outlives
        // both handles. Sizes above match the selected cipher, and output has
        // space for the input plus two AES blocks for Update and Final.
        unsafe {
            let new: unsafe extern "C" fn() -> Ptr = lib.function("EVP_CIPHER_CTX_new")?;
            let free: Free = lib.function("EVP_CIPHER_CTX_free")?;
            let init: unsafe extern "C" fn(Ptr, Ptr, Ptr, *const u8, *const u8, c_int) -> c_int =
                lib.function("EVP_CipherInit_ex")?;
            let ctrl: unsafe extern "C" fn(Ptr, c_int, c_int, Ptr) -> c_int =
                lib.function("EVP_CIPHER_CTX_ctrl")?;
            let update: unsafe extern "C" fn(Ptr, *mut u8, *mut c_int, *const u8, c_int) -> c_int =
                lib.function("EVP_CipherUpdate")?;
            let finish: unsafe extern "C" fn(Ptr, *mut u8, *mut c_int) -> c_int =
                lib.function("EVP_CipherFinal_ex")?;
            let ctx = Owned(new(), free);
            if ctx.0.is_null() {
                return Err("Cannot create cipher context".into());
            }
            check(init(ctx.0, cipher.0, null_mut(), null(), null(), enc))?;
            check(ctrl(ctx.0, SET_IVLEN, iv.len() as c_int, null_mut()))?;
            let len = tag_len as c_int;
            let tag_ptr = mac.as_mut_ptr().cast();
            if !chacha {
                check(ctrl(
                    ctx.0,
                    SET_TAG,
                    len,
                    if ccm && enc == 0 { tag_ptr } else { null_mut() },
                ))?;
            }
            check(init(
                ctx.0,
                null_mut(),
                null_mut(),
                key.as_ptr(),
                iv.as_ptr(),
                enc,
            ))?;
            let mut n = 0;
            if ccm {
                check(update(
                    ctx.0,
                    null_mut(),
                    &mut n,
                    null(),
                    data.len() as c_int,
                ))?;
            }
            if !aad.is_empty() {
                check(update(
                    ctx.0,
                    null_mut(),
                    &mut n,
                    aad.as_ptr(),
                    aad.len() as c_int,
                ))?;
            }
            check(update(
                ctx.0,
                output.as_mut_ptr(),
                &mut n,
                data.as_ptr(),
                data.len() as c_int,
            ))?;
            if !ccm && enc == 0 {
                check(ctrl(ctx.0, SET_TAG, len, tag_ptr))?;
            }
            let mut last = 0;
            check(finish(ctx.0, output[n as usize..].as_mut_ptr(), &mut last))?;
            output.truncate((n + last) as usize);
            if enc == 1 {
                check(ctrl(ctx.0, GET_TAG, len, tag_ptr))?;
                output.extend_from_slice(&mac[..tag_len]);
            }
        }
        Ok(output)
    }
}
