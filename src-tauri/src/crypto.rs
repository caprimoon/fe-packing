use crate::error::{AppError, AppResult};
use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use sha2::Sha256;

const DPAPI_PREFIX: &str = "dpapi:v1:";
const PASS_PREFIX_V1: &str = "enc:v1:";
const PASS_PREFIX_V2: &str = "enc:v2:";
const PBKDF2_ITERS_V1: u32 = 120_000;
const PBKDF2_ITERS_V2: u32 = 10_000;

#[cfg(windows)]
pub fn protect_local(plaintext: &str) -> AppResult<String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if plaintext.is_empty() {
        return Ok(String::new());
    }

    let bytes = plaintext.as_bytes();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(AppError::Crypto("Windows DPAPI CryptProtectData 失败".into()));
    }

    let protected = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        vec
    };

    Ok(format!("{}{}", DPAPI_PREFIX, B64.encode(protected)))
}

#[cfg(windows)]
pub fn unprotect_local(encoded: &str) -> AppResult<String> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    if encoded.is_empty() {
        return Ok(String::new());
    }

    let payload = encoded
        .strip_prefix(DPAPI_PREFIX)
        .ok_or_else(|| AppError::Crypto("无法识别的本地凭据格式".into()))?;
    let raw = B64
        .decode(payload)
        .map_err(|e| AppError::Crypto(format!("凭据 Base64 解码失败: {e}")))?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: raw.len() as u32,
        pbData: raw.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null_mut(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(AppError::Crypto("Windows DPAPI CryptUnprotectData 失败".into()));
    }

    let plain_bytes = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        vec
    };

    String::from_utf8(plain_bytes)
        .map_err(|e| AppError::Crypto(format!("解密后的凭据非有效 UTF-8: {e}")))
}

#[cfg(not(windows))]
pub fn protect_local(plaintext: &str) -> AppResult<String> {
    if plaintext.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("{}{}", DPAPI_PREFIX, B64.encode(plaintext.as_bytes())))
}

#[cfg(not(windows))]
pub fn unprotect_local(encoded: &str) -> AppResult<String> {
    if encoded.is_empty() {
        return Ok(String::new());
    }
    let payload = encoded
        .strip_prefix(DPAPI_PREFIX)
        .ok_or_else(|| AppError::Crypto("Invalid credential format".into()))?;
    let raw = B64
        .decode(payload)
        .map_err(|e| AppError::Crypto(e.to_string()))?;
    String::from_utf8(raw).map_err(|e| AppError::Crypto(e.to_string()))
}

pub fn encrypt_with_passphrase(plaintext: &str, passphrase: &str) -> AppResult<String> {
    if passphrase.trim().is_empty() {
        return Err(AppError::Validation("导出加密口令不能为空".into()));
    }
    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, PBKDF2_ITERS_V2, &mut key);

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| AppError::Crypto(format!("初始化 AES-GCM 失败: {e}")))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(nonce, plaintext.as_bytes())
        .map_err(|e| AppError::Crypto(format!("口令加密失败: {e}")))?;

    Ok(format!(
        "{}{}:{}:{}:{}",
        PASS_PREFIX_V2,
        PBKDF2_ITERS_V2,
        B64.encode(salt),
        B64.encode(nonce_bytes),
        B64.encode(ciphertext)
    ))
}

pub fn decrypt_with_passphrase(encoded: &str, passphrase: &str) -> AppResult<String> {
    if passphrase.trim().is_empty() {
        return Err(AppError::Validation("导入该加密配置需要输入解密口令".into()));
    }
    let (iters, salt_b64, nonce_b64, ct_b64) = if let Some(rest) = encoded.strip_prefix(PASS_PREFIX_V2) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 4 {
            return Err(AppError::Crypto("加密凭据结构损坏".into()));
        }
        let iters = parts[0]
            .parse::<u32>()
            .map_err(|_| AppError::Crypto("加密迭代次数无效".into()))?;
        (iters.clamp(1_000, 500_000), parts[1], parts[2], parts[3])
    } else if let Some(rest) = encoded.strip_prefix(PASS_PREFIX_V1) {
        let parts: Vec<&str> = rest.split(':').collect();
        if parts.len() != 3 {
            return Err(AppError::Crypto("加密凭据结构损坏".into()));
        }
        (PBKDF2_ITERS_V1, parts[0], parts[1], parts[2])
    } else {
        return Err(AppError::Crypto("加密凭据前缀不匹配".into()));
    };

    let salt = B64
        .decode(salt_b64)
        .map_err(|e| AppError::Crypto(format!("salt 解码失败: {e}")))?;
    let nonce_bytes = B64
        .decode(nonce_b64)
        .map_err(|e| AppError::Crypto(format!("nonce 解码失败: {e}")))?;
    let ciphertext = B64
        .decode(ct_b64)
        .map_err(|e| AppError::Crypto(format!("密文解码失败: {e}")))?;

    if nonce_bytes.len() != 12 {
        return Err(AppError::Crypto("nonce 长度无效".into()));
    }

    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, iters, &mut key);

    let cipher = Aes256Gcm::new_from_slice(&key)
        .map_err(|e| AppError::Crypto(format!("初始化 AES-GCM 失败: {e}")))?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let plaintext = cipher
        .decrypt(nonce, ciphertext.as_ref())
        .map_err(|_| AppError::Crypto("口令错误或密文已被篡改".into()))?;

    String::from_utf8(plaintext)
        .map_err(|e| AppError::Crypto(format!("解密文本非有效 UTF-8: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_roundtrip() {
        let secret = "P@ssw0rd!_207_中文测试";
        let enc = protect_local(secret).expect("protect");
        assert!(enc.starts_with(DPAPI_PREFIX));
        assert!(!enc.contains(secret));
        let dec = unprotect_local(&enc).expect("unprotect");
        assert_eq!(dec, secret);
    }

    #[test]
    fn passphrase_roundtrip_and_wrong_passphrase() {
        let secret = "super-secret-ssh-pass";
        let enc = encrypt_with_passphrase(secret, "my-key-123").expect("encrypt");
        assert!(enc.starts_with(PASS_PREFIX_V2));
        let dec = decrypt_with_passphrase(&enc, "my-key-123").expect("decrypt");
        assert_eq!(dec, secret);
        assert!(decrypt_with_passphrase(&enc, "wrong-key").is_err());
    }
}
