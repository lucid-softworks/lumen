//! Big-endian integers at the shim boundary. Keep secret arithmetic in libcrypto.
use super::{check, Free, Library, Owned, Ptr, LIB};
use std::ffi::c_int;
use std::ptr::null_mut;

fn with_numbers<T>(f: impl FnOnce(&Library, Ptr) -> Result<T, String>) -> Result<T, String> {
    LIB.with(|lib| {
        let lib = lib.as_ref().ok_or("OpenSSL unavailable")?;
        // SAFETY: The scratch context is owned for the duration of f.
        unsafe {
            let new: unsafe extern "C" fn() -> Ptr = lib.function("BN_CTX_new")?;
            let free: Free = lib.function("BN_CTX_free")?;
            let ctx = Owned(new(), free);
            check(!ctx.0.is_null())?;
            f(lib, ctx.0)
        }
    })
}

fn number(lib: &Library, bytes: &[u8]) -> Result<Owned, String> {
    let len = c_int::try_from(bytes.len()).map_err(|_| "Integer too large")?;
    // SAFETY: BN_bin2bn copies len bytes into an independently owned BIGNUM.
    unsafe {
        let read: unsafe extern "C" fn(*const u8, c_int, Ptr) -> Ptr = lib.function("BN_bin2bn")?;
        let free: Free = lib.function("BN_clear_free")?;
        let n = Owned(read(bytes.as_ptr(), len, null_mut()), free);
        check(!n.0.is_null())?;
        Ok(n)
    }
}

fn bytes(lib: &Library, n: &Owned, len: usize) -> Result<Vec<u8>, String> {
    let size = c_int::try_from(len).map_err(|_| "Integer too large")?;
    let mut out = vec![0; len];
    // SAFETY: BN_bn2binpad writes at most size bytes.
    unsafe {
        let write: unsafe extern "C" fn(Ptr, *mut u8, c_int) -> c_int =
            lib.function("BN_bn2binpad")?;
        check(write(n.0, out.as_mut_ptr(), size) == size)?;
    }
    Ok(out)
}

pub fn dh_private(prime: &[u8]) -> Result<Vec<u8>, String> {
    with_numbers(|lib, _| {
        let range = number(lib, prime)?;
        let secret = number(lib, &[0])?;
        // SAFETY: Both numbers are live and distinct. Sample uniformly in [2, p-2].
        unsafe {
            type Word = unsafe extern "C" fn(Ptr, usize) -> c_int;
            let sub: Word = lib.function("BN_sub_word")?;
            let add: Word = lib.function("BN_add_word")?;
            let random: unsafe extern "C" fn(Ptr, Ptr) -> c_int =
                lib.function("BN_priv_rand_range")?;
            check(sub(range.0, 3) == 1 && random(secret.0, range.0) == 1 && add(secret.0, 2) == 1)?;
        }
        bytes(lib, &secret, prime.len())
    })
}

pub fn dh_power(prime: &[u8], base: &[u8], private: &[u8]) -> Result<Vec<u8>, String> {
    with_numbers(|lib, ctx| {
        let p = number(lib, prime)?;
        let g = number(lib, base)?;
        let x = number(lib, private)?;
        let out = number(lib, &[0])?;
        // SAFETY: All operands and scratch space remain live through the call.
        unsafe {
            let power: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr, Ptr, Ptr) -> c_int =
                lib.function("BN_mod_exp_mont_consttime")?;
            check(power(out.0, g.0, x.0, p.0, ctx, null_mut()) == 1)?;
        }
        bytes(lib, &out, prime.len())
    })
}

fn probable(lib: &Library, ctx: Ptr, n: &Owned, checks: i32) -> Result<bool, String> {
    // SAFETY: n and the scratch context are live. No progress callback.
    unsafe {
        // Only the older API accepts a requested round count. Builds without
        // deprecated symbols still provide the provider's default checks.
        type WithRounds = unsafe extern "C" fn(Ptr, c_int, Ptr, Ptr) -> c_int;
        let result = match (checks, lib.function::<WithRounds>("BN_is_prime_ex")) {
            (1.., Ok(test)) => test(n.0, checks, ctx, null_mut()),
            _ => {
                let test: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> c_int =
                    lib.function("BN_check_prime")?;
                test(n.0, ctx, null_mut())
            }
        };
        match result {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("Prime check failed".into()),
        }
    }
}

pub fn check_prime(candidate: &[u8], checks: i32) -> Result<bool, String> {
    with_numbers(|lib, ctx| probable(lib, ctx, &number(lib, candidate)?, checks))
}

pub fn generate_prime(
    bits: i32,
    safe: bool,
    progression: Option<(&[u8], &[u8], &[u8])>,
) -> Result<Vec<u8>, String> {
    check(bits >= 2 && (!safe || bits >= 3))?;
    with_numbers(|lib, ctx| {
        let result = number(lib, &[0])?;
        let len = (bits as usize).div_ceil(8);
        // SAFETY: All output numbers are independently allocated. The scratch
        // context and every operand outlive the libcrypto calls.
        unsafe {
            if let Some((first, step, count)) = progression {
                // OpenSSL's constrained generator can loop forever for impossible
                // congruences. Sample the specified interval with a finite budget.
                let start = number(lib, first)?;
                let stride = number(lib, step)?;
                let range = number(lib, count)?;
                let index = number(lib, &[0])?;
                let half = number(lib, &[0])?;
                let random: unsafe extern "C" fn(Ptr, Ptr) -> c_int =
                    lib.function("BN_priv_rand_range")?;
                let mul: unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> c_int =
                    lib.function("BN_mul")?;
                let add: unsafe extern "C" fn(Ptr, Ptr, Ptr) -> c_int = lib.function("BN_add")?;
                let shift: unsafe extern "C" fn(Ptr, Ptr) -> c_int = lib.function("BN_rshift1")?;
                for _ in 0..(bits as u64).pow(2).saturating_mul(16).max(256) {
                    check(
                        random(index.0, range.0) == 1
                            && mul(result.0, index.0, stride.0, ctx) == 1
                            && add(result.0, result.0, start.0) == 1,
                    )?;
                    if safe {
                        check(shift(half.0, result.0) == 1)?;
                        if !probable(lib, ctx, &half, 0)? {
                            continue;
                        }
                    }
                    if probable(lib, ctx, &result, 0)? {
                        return bytes(lib, &result, len);
                    }
                }
                return Err("No prime found for add/rem constraints".into());
            }
            let generate: unsafe extern "C" fn(Ptr, c_int, c_int, Ptr, Ptr, Ptr) -> c_int =
                lib.function("BN_generate_prime_ex")?;
            check(
                generate(
                    result.0,
                    bits,
                    safe.into(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                ) == 1,
            )?;
        }
        bytes(lib, &result, len)
    })
}
