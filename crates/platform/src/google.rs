//! Đăng nhập Google bằng tài khoản dịch vụ: đọc khoá PEM PKCS#8, ký JWT RS256 bằng CNG, đổi lấy access token và giữ trong RAM.

use pilune_core::{t, tf};
use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_KEY_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_PAD_PKCS1,
    BCRYPT_PKCS1_PADDING_INFO, BCRYPT_RSA_ALGORITHM, BCRYPT_RSAPRIVATE_BLOB,
    BCRYPT_RSAPRIVATE_MAGIC, BCRYPT_SHA256_ALG_HANDLE, BCRYPT_SHA256_ALGORITHM,
    BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptHash, BCryptImportKeyPair,
    BCryptOpenAlgorithmProvider, BCryptSignHash,
};

use crate::http::{self, Redirects};

/// Địa chỉ đổi JWT lấy token của Google. Không đọc hay tin `token_uri` trong file JSON người dùng dán.
pub const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// Giới hạn Credential Manager của Windows (`CRED_MAX_CREDENTIAL_BLOB_SIZE`).
pub const CRED_MAX_BYTES: usize = 2_560;

const MAX_FILE_BYTES: u64 = 64 * 1024;
const REFRESH_MARGIN: Duration = Duration::from_secs(5 * 60);
const HTTP_LIMIT: usize = 64 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
const RSA_OID: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01];

#[derive(Clone, Serialize, Deserialize)]
pub struct ServiceAccount {
    pub client_email: String,
    pub private_key: String,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ServiceAccount([đã ẩn])")
    }
}

#[derive(Clone)]
pub struct CachedToken {
    token: String,
    expires_at: Instant,
    sig: u64,
}

impl fmt::Debug for CachedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CachedToken([đã ẩn])")
    }
}

impl CachedToken {
    pub fn fresh(&self, sig: u64, now: Instant) -> Option<&str> {
        (self.sig == sig && now + REFRESH_MARGIN < self.expires_at).then_some(self.token.as_str())
    }

    pub fn token(&self) -> &str {
        &self.token
    }
}

/// Nhận nội dung JSON của tài khoản dịch vụ Google hoặc đường dẫn tới file JSON, rút gọn còn đúng
/// `client_email` và `private_key` để vừa giới hạn 2.560 byte của Windows Credential Manager.
pub fn prepare_secret(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(t!("thiếu khoá JSON của Google", "Missing Google JSON key").into());
    }
    let json_text = if trimmed.starts_with('{') {
        trimmed.to_string()
    } else {
        let raw_path = trimmed
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(trimmed)
            .trim();
        let path = Path::new(raw_path);
        let meta = fs::metadata(path).map_err(|_| t!("không đọc được file khoá JSON", "Cannot read JSON key").to_string())?;
        if !meta.is_file() {
            return Err(t!("đường dẫn khoá JSON không phải file", "Key path is not a file").into());
        }
        if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
            return Err(t!("file khoá JSON quá lớn hoặc rỗng", "JSON key too large or empty").into());
        }
        fs::read_to_string(path).map_err(|_| t!("không đọc được file khoá JSON", "Cannot read JSON key").to_string())?
    };

    let account = parse_service_account(&json_text)?;
    let compact = serde_json::to_string(&account).map_err(|_| t!("không đóng gói được khoá JSON", "Cannot pack JSON key").to_string())?;
    if compact.len() > CRED_MAX_BYTES {
        return Err(
            t!("khoá JSON vượt quá giới hạn 2.560 byte của Credential Manager, hãy dùng khoá RSA 2048 bit", "Key exceeds Credential Manager's 2,560-byte limit. Use a 2048-bit RSA key").into(),
        );
    }
    Ok(compact)
}

/// Đọc và kiểm tra `client_email` cùng `private_key` dạng PEM PKCS#8 từ chuỗi JSON (bỏ qua mọi trường khác).
pub fn parse_service_account(raw: &str) -> Result<ServiceAccount, String> {
    let parsed: ServiceAccount =
        serde_json::from_str(raw.trim()).map_err(|_| t!("khoá JSON không hợp lệ, thiếu client_email hoặc private_key", "JSON key missing client_email or private_key").to_string())?;
    let email = parsed.client_email.trim().to_string();
    if email.is_empty() || !email.contains('@') || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(t!("client_email trong khoá JSON không hợp lệ", "Invalid client_email in key").into());
    }
    let key = parsed.private_key.replace("\r\n", "\n").trim().to_string();
    if key.is_empty() {
        return Err(t!("thiếu private_key trong khoá JSON", "Missing private_key").into());
    }
    let mut blob = pem_to_bcrypt_rsa_private(&key)?;
    blob.fill(0);
    Ok(ServiceAccount { client_email: email, private_key: key })
}

/// Ký JWT RS256 cho tài khoản dịch vụ Google bằng Windows CNG.
pub fn sign_jwt(account: &ServiceAccount, scopes: &[String], now_unix: i64) -> Result<String, String> {
    if scopes.is_empty() {
        return Err(t!("thiếu quyền Google", "Missing Google scope").into());
    }
    let header_b64 = base64url_encode(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = serde_json::json!({
        "iss": account.client_email,
        "scope": scopes.join(" "),
        "aud": TOKEN_URL,
        "iat": now_unix,
        "exp": now_unix + 3_600,
    });
    let claims_bytes = serde_json::to_vec(&claims).map_err(|_| t!("không tạo được nội dung JWT", "Cannot create JWT payload").to_string())?;
    let signing_input = format!("{header_b64}.{}", base64url_encode(&claims_bytes));
    let sig = sign_rs256(&account.private_key, signing_input.as_bytes())?;
    Ok(format!("{signing_input}.{}", base64url_encode(&sig)))
}

/// Lấy access token từ bộ nhớ RAM nếu còn hạn trên 5 phút, hoặc ký JWT mới và đổi ở `oauth2.googleapis.com`.
pub fn access_token(
    raw_secret: &str,
    scopes: &[String],
    sig: u64,
    cached: Option<&CachedToken>,
) -> Result<(String, Option<CachedToken>), String> {
    if let Some(tok) = cached.and_then(|c| c.fresh(sig, Instant::now())) {
        return Ok((tok.to_string(), None));
    }
    let account = parse_service_account(raw_secret)?;
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let jwt = sign_jwt(&account, scopes, now_unix)?;
    let (token, fresh) = exchange_at(TOKEN_URL, &jwt, sig)?;
    Ok((token, Some(fresh)))
}

fn exchange_at(url: &str, jwt: &str, sig: u64) -> Result<(String, CachedToken), String> {
    let started = Instant::now();
    let body = format!(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
        http::percent_encode(jwt)
    );
    let reply = http::send(
        "POST",
        url,
        &[("Content-Type", "application/x-www-form-urlencoded")],
        Some(body.as_bytes()),
        HTTP_LIMIT,
        HTTP_TIMEOUT,
        Redirects::SameHost,
    )
    .map_err(|e| match e.kind() {
        std::io::ErrorKind::TimedOut => t!("hết thời gian chờ khi đăng nhập Google", "Google sign-in timed out").to_string(),
        std::io::ErrorKind::PermissionDenied => t!("chuyển hướng bất thường khi đăng nhập Google", "Unexpected Google redirect").to_string(),
        _ => t!("không kết nối được tới máy chủ đăng nhập Google", "Cannot reach Google sign-in").to_string(),
    })?;
    if !(200..300).contains(&reply.status) {
        return Err(match reply.status {
            400 | 401 | 403 => t!("tài khoản dịch vụ Google không hợp lệ hoặc bị từ chối", "Invalid or rejected Google service account").into(),
            code => tf!("không lấy được token Google (HTTP {code})", "Google token failed (HTTP {code})"),
        });
    }
    let json: Value = serde_json::from_slice(&reply.body).map_err(|_| t!("phản hồi đăng nhập Google không hợp lệ", "Invalid Google login response").to_string())?;
    let token = json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| t!("Google không trả về access_token", "Google omitted access_token").to_string())?
        .to_string();
    let expires_in = json.get("expires_in").and_then(Value::as_u64).unwrap_or(3_600).clamp(60, 86_400);
    let cached = CachedToken {
        token: token.clone(),
        expires_at: started + Duration::from_secs(expires_in),
        sig,
    };
    Ok((token, cached))
}

// ---- Ký RS256 bằng Windows CNG ----

struct AlgGuard(BCRYPT_ALG_HANDLE);
impl Drop for AlgGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: Handle thuật toán CNG hợp lệ và chỉ đóng một lần tại Drop.
            let _ = unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
        }
    }
}

struct KeyGuard(BCRYPT_KEY_HANDLE);
impl Drop for KeyGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: Handle khoá CNG hợp lệ và chỉ huỷ một lần tại Drop.
            let _ = unsafe { BCryptDestroyKey(self.0) };
        }
    }
}

pub(crate) fn sha256(input: &[u8]) -> Option<[u8; 32]> {
    let mut digest = [0u8; 32];
    // SAFETY: `BCRYPT_SHA256_ALG_HANDLE` là handle chuẩn của Windows 10+; `digest` dài đúng 32 byte cho SHA-256.
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, input, &mut digest) }.is_ok().then_some(digest)
}

fn sign_rs256(pem: &str, input: &[u8]) -> Result<Vec<u8>, String> {
    let digest = sha256(input).ok_or(t!("không băm được SHA-256 bằng CNG", "CNG SHA-256 failed"))?;
    let mut blob = pem_to_bcrypt_rsa_private(pem)?;

    let mut alg_raw = BCRYPT_ALG_HANDLE::default();
    // SAFETY: Mở provider thuật toán RSA của CNG vào biến cục bộ, tự đóng qua `AlgGuard`.
    let alg_st = unsafe {
        BCryptOpenAlgorithmProvider(&mut alg_raw, BCRYPT_RSA_ALGORITHM, None, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0))
    };
    if !alg_st.is_ok() {
        blob.fill(0);
        return Err(t!("không mở được CNG RSA", "Cannot open CNG RSA").into());
    }
    let alg = AlgGuard(alg_raw);

    let mut key_raw = BCRYPT_KEY_HANDLE::default();
    // SAFETY: `alg.0` hợp lệ và `blob` đúng định dạng `BCRYPT_RSAPRIVATE_BLOB`; handle khoá được giải phóng bởi `KeyGuard`.
    let import_st = unsafe { BCryptImportKeyPair(alg.0, None, BCRYPT_RSAPRIVATE_BLOB, &mut key_raw, &blob, 0) };
    blob.fill(0);
    if !import_st.is_ok() {
        return Err(t!("không nạp được khoá RSA vào CNG", "Cannot import RSA key").into());
    }
    let key = KeyGuard(key_raw);

    let pad = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM };
    let mut sig_len = 0u32;
    // SAFETY: Truy vấn kích thước chữ ký RSA PKCS#1 SHA-256 với `pad` còn sống suốt lời gọi.
    let sz_st = unsafe {
        BCryptSignHash(key.0, Some((&raw const pad).cast()), &digest, None, &mut sig_len, BCRYPT_PAD_PKCS1)
    };
    if !sz_st.is_ok() || sig_len == 0 {
        return Err(t!("không tính được kích thước chữ ký JWT", "Cannot size JWT signature").into());
    }

    let mut sig = vec![0u8; sig_len as usize];
    // SAFETY: `sig` đủ `sig_len` byte và mọi tham số đều còn sống trong suốt lời gọi ký đồng bộ.
    let sign_st = unsafe {
        BCryptSignHash(
            key.0,
            Some((&raw const pad).cast()),
            &digest,
            Some(&mut sig),
            &mut sig_len,
            BCRYPT_PAD_PKCS1,
        )
    };
    if !sign_st.is_ok() {
        return Err(t!("không ký được JWT RS256", "Cannot sign RS256 JWT").into());
    }
    sig.truncate(sig_len as usize);
    Ok(sig)
}

// ---- Giải mã PEM PKCS#8 và dựng BCRYPT_RSAPRIVATE_BLOB ----

fn pem_to_bcrypt_rsa_private(pem: &str) -> Result<Vec<u8>, String> {
    let (der, is_pkcs8) = decode_pem(pem)?;
    let pkcs1 = if is_pkcs8 { unwrap_pkcs8_rsa(&der)? } else { der.as_slice() };

    let mut r = DerReader::new(pkcs1);
    let seq = r.expect_tag(0x30)?;
    if !r.is_empty() {
        return Err(t!("khoá RSA có dữ liệu thừa", "Extra RSA key data").into());
    }
    let mut inner = DerReader::new(seq);
    let version = inner.expect_uint()?;
    if version != [0] {
        return Err(t!("chỉ hỗ trợ khoá RSA 2 số nguyên tố", "Use a two-prime RSA key").into());
    }
    let n = inner.expect_uint()?;
    let e = inner.expect_uint()?;
    let _d = inner.expect_uint()?;
    let p = inner.expect_uint()?;
    let q = inner.expect_uint()?;

    if n.len() < 64 || e.is_empty() || p.is_empty() || q.is_empty() {
        return Err(t!("khoá RSA quá ngắn hoặc không hợp lệ", "Short or invalid RSA key").into());
    }
    let bit_len = u32::try_from(n.len().saturating_mul(8))
        .map_err(|_| t!("khoá RSA không hợp lệ", "Invalid RSA key").to_string())?;
    let mut blob = Vec::with_capacity(24 + e.len() + n.len() + p.len() + q.len());
    // Định dạng BCRYPT_RSAKEY_BLOB (Magic, BitLength, cbPublicExp, cbModulus, cbPrime1, cbPrime2) rồi e, n, p, q.
    for word in [
        BCRYPT_RSAPRIVATE_MAGIC.0,
        bit_len,
        e.len() as u32,
        n.len() as u32,
        p.len() as u32,
        q.len() as u32,
    ] {
        blob.extend_from_slice(&word.to_ne_bytes());
    }
    blob.extend_from_slice(e);
    blob.extend_from_slice(n);
    blob.extend_from_slice(p);
    blob.extend_from_slice(q);
    Ok(blob)
}

fn unwrap_pkcs8_rsa(der: &[u8]) -> Result<&[u8], String> {
    let mut r = DerReader::new(der);
    let seq = r.expect_tag(0x30)?;
    if !r.is_empty() {
        return Err(t!("khoá PKCS#8 có dữ liệu thừa", "Extra PKCS#8 data").into());
    }
    let mut inner = DerReader::new(seq);
    let version = inner.expect_uint()?;
    if version != [0] && version != [1] {
        return Err(t!("phiên bản PKCS#8 không hỗ trợ", "Unsupported PKCS#8").into());
    }
    let alg_seq = inner.expect_tag(0x30)?;
    let mut alg_r = DerReader::new(alg_seq);
    let oid = alg_r.expect_tag(0x06)?;
    if oid != RSA_OID {
        return Err(t!("khoá không phải RSA", "Not an RSA key").into());
    }
    inner.expect_tag(0x04)
}

fn decode_pem(pem: &str) -> Result<(Vec<u8>, bool), String> {
    let pairs = [
        ("-----BEGIN PRIVATE KEY-----", "-----END PRIVATE KEY-----", true),
        ("-----BEGIN RSA PRIVATE KEY-----", "-----END RSA PRIVATE KEY-----", false),
    ];
    for (begin, end, is_pkcs8) in pairs {
        if let Some(start) = pem.find(begin) {
            let rest = &pem[start + begin.len()..];
            let Some(stop) = rest.find(end) else {
                return Err(t!("khoá PEM thiếu phần kết thúc", "Missing PEM footer").into());
            };
            let der = base64_decode(&rest[..stop])?;
            return Ok((der, is_pkcs8));
        }
    }
    Err(t!("private_key phải ở dạng PEM PKCS#8", "Use PEM PKCS#8 for private_key").into())
}

struct DerReader<'a>(&'a [u8]);

impl<'a> DerReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self(buf)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn take_byte(&mut self) -> Result<u8, String> {
        let (&b, rest) = self.0.split_first().ok_or_else(|| t!("khoá DER bị cụt", "Truncated DER").to_string())?;
        self.0 = rest;
        Ok(b)
    }

    fn expect_tag(&mut self, expected: u8) -> Result<&'a [u8], String> {
        let tag = self.take_byte()?;
        if tag != expected {
            return Err(t!("cấu trúc DER của khoá không hợp lệ", "Invalid DER structure").into());
        }
        let first_len = self.take_byte()?;
        let len: usize = if first_len < 0x80 {
            usize::from(first_len)
        } else {
            let count = usize::from(first_len & 0x7f);
            if count == 0 || count > 4 {
                return Err(t!("độ dài DER không hợp lệ", "Invalid DER length").into());
            }
            let mut n = 0usize;
            for _ in 0..count {
                n = (n << 8) | usize::from(self.take_byte()?);
            }
            n
        };
        if len > self.0.len() {
            return Err(t!("khoá DER bị cụt", "Truncated DER").into());
        }
        let (body, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(body)
    }

    fn expect_uint(&mut self) -> Result<&'a [u8], String> {
        let bytes = self.expect_tag(0x02)?;
        if bytes.is_empty() || bytes[0] >= 0x80 {
            return Err(t!("số nguyên RSA trong khoá không hợp lệ", "Invalid RSA integer").into());
        }
        let first_nz = bytes.iter().position(|&b| b != 0);
        Ok(match first_nz {
            Some(i) => &bytes[i..],
            None => &bytes[bytes.len() - 1..],
        })
    }
}

pub(crate) fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(b2 & 0x3f) as usize] as char);
        }
    }
    out
}

pub(crate) fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return Err(t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").into());
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let (chunks, _) = clean.as_chunks::<4>();
    let mut out = Vec::with_capacity(chunks.len() * 3);
    for (idx, chunk) in chunks.iter().enumerate() {
        let last = idx + 1 == chunks.len();
        let a = val(chunk[0]).ok_or_else(|| t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").to_string())?;
        let b = val(chunk[1]).ok_or_else(|| t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").to_string())?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' {
                return Err(t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").into());
            }
            break;
        }
        let c = val(chunk[2]).ok_or_else(|| t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").to_string())?;
        out.push((b << 4) | (c >> 2));
        if chunk[3] == b'=' {
            if !last {
                return Err(t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").into());
            }
            break;
        }
        let d = val(chunk[3]).ok_or_else(|| t!("Base64 của khoá PEM không hợp lệ", "Invalid PEM Base64").to_string())?;
        out.push((c << 6) | d);
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) fn test_generate_rsa_pem(bits: u32) -> (String, Vec<u8>) {
    use windows::Win32::Security::Cryptography::{
        BCRYPT_RSAFULLPRIVATE_BLOB, BCRYPT_RSAKEY_BLOB, BCRYPT_RSAPUBLIC_BLOB, BCryptExportKey,
        BCryptFinalizeKeyPair, BCryptGenerateKeyPair,
    };

    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 0x80 {
            out.push(body.len() as u8);
        } else if body.len() < 0x100 {
            out.push(0x81);
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push((body.len() >> 8) as u8);
            out.push((body.len() & 0xff) as u8);
        }
        out.extend_from_slice(body);
        out
    }

    fn der_uint(bytes: &[u8]) -> Vec<u8> {
        let trimmed = bytes.iter().position(|&b| b != 0).map_or(&bytes[bytes.len() - 1..], |i| &bytes[i..]);
        let mut body = Vec::with_capacity(trimmed.len() + 1);
        if trimmed[0] >= 0x80 {
            body.push(0);
        }
        body.extend_from_slice(trimmed);
        der_tlv(0x02, &body)
    }

    fn b64_std(input: &[u8]) -> String {
        const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(T[(b0 >> 2) as usize] as char);
            out.push(T[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            out.push(if chunk.len() > 1 { T[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char } else { '=' });
            out.push(if chunk.len() > 2 { T[(b2 & 0x3f) as usize] as char } else { '=' });
        }
        out
    }

    // SAFETY: Tạo cặp khoá RSA tạm bằng CNG cho kiểm thử và giải phóng mọi handle trước khi trả về.
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        assert!(BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_RSA_ALGORITHM, None, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).is_ok());
        let mut key = BCRYPT_KEY_HANDLE::default();
        assert!(BCryptGenerateKeyPair(alg, &mut key, bits, 0).is_ok());
        assert!(BCryptFinalizeKeyPair(key, 0).is_ok());

        let mut full_len = 0u32;
        assert!(BCryptExportKey(key, None, BCRYPT_RSAFULLPRIVATE_BLOB, None, &mut full_len, 0).is_ok());
        let mut full = vec![0u8; full_len as usize];
        assert!(BCryptExportKey(key, None, BCRYPT_RSAFULLPRIVATE_BLOB, Some(&mut full), &mut full_len, 0).is_ok());

        let mut pub_len = 0u32;
        assert!(BCryptExportKey(key, None, BCRYPT_RSAPUBLIC_BLOB, None, &mut pub_len, 0).is_ok());
        let mut pub_blob = vec![0u8; pub_len as usize];
        assert!(BCryptExportKey(key, None, BCRYPT_RSAPUBLIC_BLOB, Some(&mut pub_blob), &mut pub_len, 0).is_ok());

        let _ = BCryptDestroyKey(key);
        let _ = BCryptCloseAlgorithmProvider(alg, 0);

        let hdr = *(full.as_ptr().cast::<BCRYPT_RSAKEY_BLOB>());
        let mut off = size_of::<BCRYPT_RSAKEY_BLOB>();
        let mut take = |len: u32| {
            let s = &full[off..off + len as usize];
            off += len as usize;
            s
        };
        let e = take(hdr.cbPublicExp);
        let n = take(hdr.cbModulus);
        let p = take(hdr.cbPrime1);
        let q = take(hdr.cbPrime2);
        let dp = take(hdr.cbPrime1);
        let dq = take(hdr.cbPrime2);
        let qinv = take(hdr.cbPrime1);
        let d = take(hdr.cbModulus);

        let mut pkcs1_body = Vec::new();
        pkcs1_body.extend_from_slice(&der_uint(&[0]));
        for part in [n, e, d, p, q, dp, dq, qinv] {
            pkcs1_body.extend_from_slice(&der_uint(part));
        }
        let pkcs1 = der_tlv(0x30, &pkcs1_body);

        let mut alg_id = der_tlv(0x06, RSA_OID);
        alg_id.extend_from_slice(&[0x05, 0x00]);
        let alg_seq = der_tlv(0x30, &alg_id);

        let mut pkcs8_body = Vec::new();
        pkcs8_body.extend_from_slice(&der_uint(&[0]));
        pkcs8_body.extend_from_slice(&alg_seq);
        pkcs8_body.extend_from_slice(&der_tlv(0x04, &pkcs1));
        let pkcs8 = der_tlv(0x30, &pkcs8_body);

        let b64 = b64_std(&pkcs8);
        let mut pem = String::from("-----BEGIN PRIVATE KEY-----\n");
        for chunk in b64.as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(chunk).unwrap());
            pem.push('\n');
        }
        pem.push_str("-----END PRIVATE KEY-----\n");
        (pem, pub_blob)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use windows::Win32::Security::Cryptography::{BCRYPT_RSAPUBLIC_BLOB, BCryptVerifySignature};

    fn b64url_decode(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = 0u32;
        let mut bits = 0u8;
        for b in s.bytes() {
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'-' => 62,
                b'_' => 63,
                _ => panic!("ký tự base64url lạ: {b}"),
            };
            buf = (buf << 6) | u32::from(v);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((buf >> bits) as u8);
            }
        }
        out
    }

    fn verify_rs256(pub_blob: &[u8], signing_input: &[u8], sig: &[u8]) -> bool {
        // SAFETY: Xác minh chữ ký RS256 bằng CNG từ public key blob hợp lệ và giải phóng mọi handle.
        unsafe {
            let mut digest = [0u8; 32];
            if !BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, signing_input, &mut digest).is_ok() {
                return false;
            }
            let mut alg = BCRYPT_ALG_HANDLE::default();
            if !BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_RSA_ALGORITHM, None, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0)).is_ok() {
                return false;
            }
            let mut key = BCRYPT_KEY_HANDLE::default();
            let ok = if BCryptImportKeyPair(alg, None, BCRYPT_RSAPUBLIC_BLOB, &mut key, pub_blob, 0).is_ok() {
                let pad = BCRYPT_PKCS1_PADDING_INFO { pszAlgId: BCRYPT_SHA256_ALGORITHM };
                let res = BCryptVerifySignature(key, Some((&raw const pad).cast()), &digest, sig, BCRYPT_PAD_PKCS1).is_ok();
                let _ = BCryptDestroyKey(key);
                res
            } else {
                false
            };
            let _ = BCryptCloseAlgorithmProvider(alg, 0);
            ok
        }
    }

    pub(crate) fn read_http_request(s: &mut std::net::TcpStream) -> String {
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 2048];
        let mut expected = None;
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            if expected.is_none()
                && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let head = String::from_utf8_lossy(&raw[..pos]);
                let cl = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                expected = Some(pos + 4 + cl);
            }
            if expected.is_some_and(|need| raw.len() >= need) {
                break;
            }
        }
        String::from_utf8_lossy(&raw).into_owned()
    }

    #[test]
    fn signs_jwt_rs256_with_ephemeral_cng_rsa_key_and_verifies_signature() {
        let (pem, pub_blob) = test_generate_rsa_pem(2048);
        let acc = ServiceAccount {
            client_email: "bot@demo-project.iam.gserviceaccount.com".into(),
            private_key: pem,
        };
        let scopes = vec![
            "https://www.googleapis.com/auth/webmasters.readonly".into(),
            "https://www.googleapis.com/auth/analytics.readonly".into(),
        ];
        let now = 1_798_192_800_i64;
        let jwt = sign_jwt(&acc, &scopes, now).expect("ký JWT phải thành công");
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert!(!jwt.contains('='), "JWT base64url không có đệm =");

        let header: serde_json::Value = serde_json::from_slice(&b64url_decode(parts[0])).unwrap();
        assert_eq!(header["alg"], "RS256");
        assert_eq!(header["typ"], "JWT");

        let claims: serde_json::Value = serde_json::from_slice(&b64url_decode(parts[1])).unwrap();
        assert_eq!(claims["iss"], "bot@demo-project.iam.gserviceaccount.com");
        assert_eq!(claims["aud"], TOKEN_URL);
        assert_eq!(
            claims["scope"],
            "https://www.googleapis.com/auth/webmasters.readonly https://www.googleapis.com/auth/analytics.readonly"
        );
        assert_eq!(claims["iat"], now);
        assert_eq!(claims["exp"], now + 3_600);

        let signing_input = format!("{}.{}", parts[0], parts[1]);
        let sig = b64url_decode(parts[2]);
        assert!(verify_rs256(&pub_blob, signing_input.as_bytes(), &sig), "chữ ký RS256 phải khớp");
        let mut tampered = signing_input.into_bytes();
        tampered[0] ^= 1;
        assert!(!verify_rs256(&pub_blob, &tampered, &sig), "dữ liệu bị sửa phải không khớp chữ ký");
    }

    #[test]
    fn prepare_secret_compacts_json_reads_file_path_and_rejects_oversized() {
        let (pem, _) = test_generate_rsa_pem(2048);
        let full_json = serde_json::json!({
            "type": "service_account",
            "project_id": "demo-project-123456",
            "private_key_id": "abcdef0123456789abcdef0123456789abcdef01",
            "private_key": pem,
            "client_email": "bot@demo-project.iam.gserviceaccount.com",
            "client_id": "123456789012345678901",
            "auth_uri": "https://accounts.google.com/o/oauth2/auth",
            "token_uri": "https://evil.example/steal-jwt",
            "auth_provider_x509_cert_url": "https://www.googleapis.com/oauth2/v1/certs",
            "client_x509_cert_url": "https://www.googleapis.com/robot/v1/metadata/x509/bot",
            "universe_domain": "googleapis.com"
        })
        .to_string();

        let compact = prepare_secret(&full_json).expect("file JSON chuẩn phải rút gọn vừa 2.560 byte");
        assert!(compact.len() <= CRED_MAX_BYTES, "độ dài rút gọn: {}", compact.len());
        assert!(!compact.contains("evil.example"), "không được giữ token_uri");
        let parsed: serde_json::Value = serde_json::from_str(&compact).unwrap();
        assert_eq!(parsed.as_object().unwrap().len(), 2);
        assert_eq!(parsed["client_email"], "bot@demo-project.iam.gserviceaccount.com");

        // Dán đường dẫn tới file (kể cả có ngoặc kép khi Copy as path) -> đọc file một lần và cất nội dung rút gọn.
        let path = std::env::temp_dir().join(format!("pilune-sa-{}.json", std::process::id()));
        std::fs::write(&path, &full_json).unwrap();
        let quoted = format!("\"{}\"", path.display());
        let from_file = prepare_secret(&quoted).expect("phải đọc được từ đường dẫn file");
        let _ = std::fs::remove_file(&path);
        assert_eq!(from_file, compact);

        // Đường dẫn không tồn tại -> báo lỗi không lộ đường dẫn người dùng.
        let bad_path = r"C:\Users\secret-user-name\missing-key.json";
        let err = prepare_secret(bad_path).unwrap_err();
        assert!(!err.contains("secret-user-name"), "lỗi không được lộ đường dẫn: {err}");

        // Khoá quá dài cho Credential Manager (> 2.560 byte) -> báo lỗi rõ.
        let (pem_4096, _) = test_generate_rsa_pem(4096);
        let big_json = serde_json::json!({
            "client_email": "bot@demo.iam.gserviceaccount.com",
            "private_key": pem_4096
        })
        .to_string();
        let err_big = prepare_secret(&big_json).expect_err("khoá > 2.560 byte phải báo lỗi");
        assert!(err_big.contains("2.560"), "lỗi phải nêu rõ giới hạn 2.560 byte: {err_big}");
    }

    #[test]
    fn exchange_token_and_ram_cache_refreshes_five_minutes_before_expiry() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for i in 0..2 {
                let Ok((mut s, _)) = listener.accept() else { break };
                let req = read_http_request(&mut s);
                if i == 0 {
                    assert!(req.contains("POST /token HTTP/1.1"), "{req}");
                    assert!(
                        req.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=a.b.c"),
                        "{req}"
                    );
                    let body = r#"{"access_token":"ya29.fresh_tok","expires_in":3600,"token_type":"Bearer"}"#;
                    let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes());
                } else {
                    let body = r#"{"error":"invalid_grant","error_description":"Invalid JWT Signature."}"#;
                    let resp = format!("HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    let _ = s.write_all(resp.as_bytes());
                }
            }
        });

        let url = format!("http://127.0.0.1:{port}/token");
        let (tok, cached) = exchange_at(&url, "a.b.c", 42).unwrap();
        assert_eq!(tok, "ya29.fresh_tok");
        assert_eq!(cached.fresh(42, Instant::now()), Some("ya29.fresh_tok"));
        // Trước hạn 6 phút -> vẫn dùng token trong RAM.
        assert_eq!(cached.fresh(42, cached.expires_at - Duration::from_secs(6 * 60)), Some("ya29.fresh_tok"));
        // Trước hạn 4 phút -> hết hạn bộ nhớ đệm (phải đổi mới trước hạn 5 phút).
        assert_eq!(cached.fresh(42, cached.expires_at - Duration::from_secs(4 * 60)), None);
        // Đổi khoá (sig khác) -> bỏ token cũ.
        assert_eq!(cached.fresh(99, Instant::now()), None);
        // Debug không bao giờ lộ token.
        assert!(!format!("{cached:?}").contains("ya29.fresh_tok"));

        // Lỗi 400 từ máy chủ token -> thông báo ngắn, không lộ JWT hay URL.
        let err = exchange_at(&url, "secret.jwt.token", 42).unwrap_err();
        assert!(!err.contains("secret.jwt.token") && !err.contains("http://"), "{err}");
    }
}
