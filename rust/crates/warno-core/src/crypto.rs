//! 密码哈希（兼容 Python `scrypt`）、自签 TLS 证书与指纹、审计敏感字段脱敏。

use rand::RngCore;
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use regex::Regex;
use scrypt::{Params, scrypt};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use subtle::ConstantTimeEq;

use crate::{CoreError, CoreResult};

const SCRYPT_N: u32 = 16384;
const SCRYPT_R: u32 = 8;
const SCRYPT_P: u32 = 1;
const SCRYPT_DKLEN: usize = 32;

static RCON_PW_CMD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(\s*setsvar\s+password)(?:\s+(.+?))?\s*$").expect("valid rcon pw regex")
});

fn is_sensitive_key(key: &str) -> bool {
    let kl = key.to_ascii_lowercase();
    matches!(
        kl.as_str(),
        "password" | "pw" | "passwd" | "rcon_password" | "token" | "secret"
    ) || kl.contains("password")
}

/// 生成兼容 Python `web/auth_db.py` 的 scrypt 哈希字符串：
/// `scrypt$16384$8$1$<salt_hex>$<dk_hex>`。
pub fn hash_password(password: &str) -> CoreResult<String> {
    let len = password.chars().count();
    if len < 6 {
        return Err(CoreError::Validation("密码长度不能少于 6 位".to_string()));
    }
    if len > 128 {
        return Err(CoreError::Validation("密码长度不能超过 128 位".to_string()));
    }
    let mut salt = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut salt);

    let log_n = SCRYPT_N.trailing_zeros() as u8;
    let params = Params::new(log_n, SCRYPT_R, SCRYPT_P, SCRYPT_DKLEN)
        .map_err(|e| CoreError::Crypto(format!("scrypt 参数错误: {e}")))?;
    let mut dk = [0u8; SCRYPT_DKLEN];
    scrypt(password.as_bytes(), &salt, &params, &mut dk)
        .map_err(|e| CoreError::Crypto(format!("scrypt 计算失败: {e}")))?;

    Ok(format!(
        "scrypt${SCRYPT_N}${SCRYPT_R}${SCRYPT_P}${}${}",
        hex::encode(salt),
        hex::encode(dk)
    ))
}

/// 恒定时间校验明文密码是否匹配 `scrypt$n$r$p$<salt>$<dk>`。
pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 6 || parts[0] != "scrypt" {
        return false;
    }
    let Ok(n) = parts[1].parse::<u32>() else {
        return false;
    };
    if n == 0 || !n.is_power_of_two() {
        return false;
    }
    let Ok(r) = parts[2].parse::<u32>() else {
        return false;
    };
    let Ok(p) = parts[3].parse::<u32>() else {
        return false;
    };
    let Ok(salt) = hex::decode(parts[4]) else {
        return false;
    };
    let Ok(expected) = hex::decode(parts[5]) else {
        return false;
    };
    if expected.is_empty() {
        return false;
    }
    let log_n = n.trailing_zeros() as u8;
    let Ok(params) = Params::new(log_n, r, p, expected.len()) else {
        return false;
    };
    let mut actual = vec![0u8; expected.len()];
    if scrypt(password.as_bytes(), &salt, &params, &mut actual).is_err() {
        return false;
    }
    bool::from(actual.ct_eq(&expected))
}

/// 计算会话 Token 的 SHA-256 小写 hex 摘要。
pub fn hash_token(raw_token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_token.as_bytes());
    hex::encode(hasher.finalize())
}

// ============================================================
//  自签 TLS 证书与 SHA-256 指纹固定
// ============================================================

#[derive(Debug, Clone)]
pub struct SelfSignedCertBundle {
    pub cert_pem: String,
    pub key_pem: String,
    pub cert_der: Vec<u8>,
    pub fingerprint: String,
}

/// 使用 `rcgen`（`ring` 后端）生成自签 TLS 证书与 SHA-256 指纹。
pub fn generate_self_signed_cert(sans: &[String]) -> CoreResult<SelfSignedCertBundle> {
    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "warno-agent");
    params.subject_alt_names = sans
        .iter()
        .filter_map(|s| {
            let trimmed = s.trim();
            if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
                Some(SanType::IpAddress(ip))
            } else {
                trimmed.to_string().try_into().ok().map(SanType::DnsName)
            }
        })
        .collect();

    let key_pair =
        KeyPair::generate().map_err(|e| CoreError::Crypto(format!("生成私钥失败: {e}")))?;
    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| CoreError::Crypto(format!("生成自签证书失败: {e}")))?;
    let cert_der = cert.der().to_vec();
    let fingerprint = cert_der_sha256_fingerprint(&cert_der);
    Ok(SelfSignedCertBundle {
        cert_pem: cert.pem(),
        key_pem: key_pair.serialize_pem(),
        cert_der,
        fingerprint,
    })
}

pub fn pem_cert_to_der(cert_pem: &str) -> CoreResult<Vec<u8>> {
    let parsed =
        pem::parse(cert_pem).map_err(|e| CoreError::Crypto(format!("解析 PEM 证书失败: {e}")))?;
    Ok(parsed.contents().to_vec())
}

/// 将证书 DER 计算为大写冒号分隔 SHA-256 指纹（`AA:BB:CC:...`）。
pub fn cert_der_sha256_fingerprint(der: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(der);
    let digest = hex::encode_upper(hasher.finalize());
    let mut parts = Vec::with_capacity(digest.len() / 2);
    let bytes = digest.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        parts.push(format!("{}{}", bytes[i] as char, bytes[i + 1] as char));
        i += 2;
    }
    parts.join(":")
}

pub fn normalize_fingerprint(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

pub fn verify_fingerprint(expected: &str, actual: &str) -> bool {
    let e = normalize_fingerprint(expected);
    let a = normalize_fingerprint(actual);
    if e.is_empty() || e.len() != a.len() {
        return false;
    }
    bool::from(e.as_bytes().ct_eq(a.as_bytes()))
}

// ============================================================
//  审计脱敏
// ============================================================

/// 将 `setsvar Password <val>` 中的密码值脱敏为 `<redacted>`。
pub fn redact_rcon_password_command(cmd: &str) -> String {
    if let Some(caps) = RCON_PW_CMD_RE.captures(cmd) {
        let head = caps.get(1).map_or("", |m| m.as_str()).trim();
        let has_val = caps.get(2).is_some_and(|m| !m.as_str().trim().is_empty());
        if has_val {
            return format!("{head} <redacted>");
        }
        return head.to_string();
    }
    cmd.to_string()
}

/// 递归脱敏审计详情中的敏感字段。
pub fn redact_detail(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                if is_sensitive_key(k) {
                    let is_empty = match v {
                        Value::Null => true,
                        Value::String(s) => s.is_empty(),
                        Value::Bool(b) => !*b,
                        _ => false,
                    };
                    out.insert(
                        k.clone(),
                        Value::String(if is_empty {
                            String::new()
                        } else {
                            "<redacted>".to_string()
                        }),
                    );
                } else if k.eq_ignore_ascii_case("command") {
                    match v {
                        Value::String(s) => {
                            out.insert(k.clone(), Value::String(redact_rcon_password_command(s)));
                        }
                        other => {
                            out.insert(k.clone(), redact_detail(other));
                        }
                    }
                } else {
                    out.insert(k.clone(), redact_detail(v));
                }
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(redact_detail).collect()),
        other => other.clone(),
    }
}

/// 将 `variables.ini` 条目中的 `Password` 值替换为 `<redacted>`（仅用于审计）。
pub fn mask_variable_entries_for_audit(entries: &[(String, String)]) -> Vec<Value> {
    entries
        .iter()
        .map(|(k, v)| {
            let masked = if k.eq_ignore_ascii_case("password") {
                "<redacted>"
            } else {
                v.as_str()
            };
            serde_json::json!({ "key": k, "value": masked })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrypt_verifies_python_golden_sample_and_roundtrips() {
        // 由本机 Python web/auth_db.py::hash_password('WarnoTest!2026') 真实生成
        let py_hash = "scrypt$16384$8$1$1e8ce83310a20e943fa058e410543742$ae7998aa210f09fdcbc3674b2660a1c0ce87049d1c49f68556743be716107e6c";
        assert!(verify_password("WarnoTest!2026", py_hash));
        assert!(!verify_password("WrongPassword", py_hash));

        let rust_hash = hash_password("AnotherPass#99").unwrap();
        println!("RUST_SCRYPT_SAMPLE={rust_hash}");
        assert!(rust_hash.starts_with("scrypt$16384$8$1$"));
        assert!(verify_password("AnotherPass#99", &rust_hash));
        assert!(!verify_password("nope", &rust_hash));
    }

    #[test]
    fn self_signed_cert_and_fingerprint_roundtrip() {
        let bundle =
            generate_self_signed_cert(&["127.0.0.1".to_string(), "localhost".to_string()]).unwrap();
        let der = pem_cert_to_der(&bundle.cert_pem).unwrap();
        assert_eq!(der, bundle.cert_der);
        let fp = cert_der_sha256_fingerprint(&der);
        assert_eq!(fp, bundle.fingerprint);
        assert!(verify_fingerprint(
            &fp.replace(':', ""),
            &bundle.fingerprint
        ));
        assert!(!verify_fingerprint("00:11:22", &bundle.fingerprint));
    }

    #[test]
    fn audit_redaction_masks_secrets() {
        assert_eq!(
            redact_rcon_password_command("setsvar Password mysecret"),
            "setsvar Password <redacted>"
        );
        assert_eq!(
            redact_rcon_password_command("setsvar Password"),
            "setsvar Password"
        );
        let obj = serde_json::json!({
            "user": "admin",
            "password": "123",
            "rcon_password": "",
            "nested": { "token": "abc", "command": "setsvar Password xyz" }
        });
        let masked = redact_detail(&obj);
        assert_eq!(masked["password"], "<redacted>");
        assert_eq!(masked["rcon_password"], "");
        assert_eq!(masked["nested"]["token"], "<redacted>");
        assert_eq!(masked["nested"]["command"], "setsvar Password <redacted>");
    }
}
