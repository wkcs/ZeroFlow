//! 基于 `blake3::keyed_hash` 的作用域 `ZF_RUN_TOKEN` 签发与校验。

use chrono::Utc;
use thiserror::Error;
use zf_contracts::model::RunTokenClaims;

#[derive(Debug, Error)]
pub enum TokenError {
    #[error("令牌格式非法")]
    Malformed,
    #[error("令牌签名校验失败")]
    InvalidSignature,
    #[error("令牌已过期")]
    Expired,
}

#[derive(Clone)]
pub struct RunTokenSigner {
    key: [u8; 32],
}

impl RunTokenSigner {
    pub fn from_secret(secret: &[u8]) -> Self {
        let key = *blake3::hash(secret).as_bytes();
        Self { key }
    }

    pub fn random() -> Self {
        let id = uuid::Uuid::new_v4();
        Self::from_secret(id.as_bytes())
    }

    pub fn sign(&self, claims: &RunTokenClaims) -> Result<String, TokenError> {
        let payload = serde_json::to_vec(claims).map_err(|_| TokenError::Malformed)?;
        let payload_hex = hex_encode(&payload);
        let mac = blake3::keyed_hash(&self.key, payload_hex.as_bytes());
        Ok(format!("{payload_hex}.{}", mac.to_hex()))
    }

    pub fn verify(&self, token: &str) -> Result<RunTokenClaims, TokenError> {
        let (payload_hex, sig_hex) = token.split_once('.').ok_or(TokenError::Malformed)?;
        let expected_mac = blake3::keyed_hash(&self.key, payload_hex.as_bytes());
        if !constant_time_eq(expected_mac.to_hex().as_bytes(), sig_hex.as_bytes()) {
            return Err(TokenError::InvalidSignature);
        }
        let payload = hex_decode(payload_hex).ok_or(TokenError::Malformed)?;
        let claims: RunTokenClaims =
            serde_json::from_slice(&payload).map_err(|_| TokenError::Malformed)?;
        if Utc::now() > claims.expires_at {
            return Err(TokenError::Expired);
        }
        Ok(claims)
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = (bytes[i] as char).to_digit(16)? as u8;
        let lo = (bytes[i + 1] as char).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use zf_contracts::model::RunRole;

    #[test]
    fn sign_and_verify_scoped_token() {
        let signer = RunTokenSigner::from_secret(b"test-secret");
        let claims = RunTokenClaims {
            token_id: "tok-1".into(),
            role: RunRole::Executor,
            workspace_id: "ws-1".into(),
            flow_id: "flow-1".into(),
            node_key: Some("clarify".into()),
            agent_run_id: Some("zfa-test-1".into()),
            parent_run_id: Some("zfa-orch-1".into()),
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + Duration::hours(1),
        };
        let token = signer.sign(&claims).unwrap();
        let decoded = signer.verify(&token).unwrap();
        assert_eq!(decoded.role, RunRole::Executor);
        assert_eq!(decoded.allowed_artifacts, vec!["prd".to_string()]);

        let tampered = format!("{token}0");
        assert!(signer.verify(&tampered).is_err());
    }
}
