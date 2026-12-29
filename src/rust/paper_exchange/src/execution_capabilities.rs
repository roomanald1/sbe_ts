use anyhow::{Context, bail};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

pub const PAPER_EXECUTION_CAPABILITY_SCHEMA: &str = "paper_execution_capabilities:v1";
pub const PAPER_EXECUTION_CAPABILITY_SOURCE: &str = "paper_exchange_simulator";

type HmacSha256 = Hmac<Sha256>;

/// Capabilities of the configured Paper Exchange simulator account. This is
/// deliberately narrower than OKX: the current simulator profile is cash/spot
/// only and never asserts margin or short-position support.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct PaperExecutionCapabilitySnapshot {
    pub schema_version: String,
    pub source_id: String,
    pub account_id: String,
    pub account_epoch: String,
    pub account_profile: String,
    pub observed_at_utc_ms: u64,
    pub valid_until_utc_ms: u64,
    pub execution_destination: String,
    pub account_mode: String,
    pub position_mode: Option<String>,
    pub instrument_types: Vec<String>,
    pub can_open_long: bool,
    pub can_close_long: bool,
    pub can_open_short: bool,
    pub can_close_short: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct SignedPaperExecutionCapabilities {
    pub snapshot: PaperExecutionCapabilitySnapshot,
    pub hmac_sha256: String,
}

impl SignedPaperExecutionCapabilities {
    pub fn sign(snapshot: PaperExecutionCapabilitySnapshot, key: &[u8]) -> anyhow::Result<Self> {
        validate_key(key)?;
        let bytes = serde_json::to_vec(&snapshot)?;
        let mut mac = HmacSha256::new_from_slice(key).context("invalid capability HMAC key")?;
        mac.update(&bytes);
        let digest = mac.finalize().into_bytes();
        Ok(Self {
            snapshot,
            hmac_sha256: digest.iter().map(|byte| format!("{byte:02x}")).collect(),
        })
    }

    pub fn verify(&self, key: &[u8]) -> anyhow::Result<()> {
        validate_key(key)?;
        let supplied = decode_hex_32(&self.hmac_sha256)?;
        let bytes = serde_json::to_vec(&self.snapshot)?;
        let mut mac = HmacSha256::new_from_slice(key).context("invalid capability HMAC key")?;
        mac.update(&bytes);
        mac.verify_slice(&supplied)
            .map_err(|_| anyhow::anyhow!("Paper Exchange capability authentication failed"))
    }
}

pub fn validate_key(key: &[u8]) -> anyhow::Result<()> {
    if key.len() < 32 {
        bail!("Paper Exchange capability HMAC key must contain at least 32 bytes");
    }
    Ok(())
}

fn decode_hex_32(value: &str) -> anyhow::Result<[u8; 32]> {
    if value.len() != 64 {
        bail!("Paper Exchange capability HMAC has an invalid length");
    }
    let mut decoded = [0u8; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(pair)?;
        decoded[index] = u8::from_str_radix(text, 16)
            .context("Paper Exchange capability HMAC is not hexadecimal")?;
    }
    Ok(decoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> PaperExecutionCapabilitySnapshot {
        PaperExecutionCapabilitySnapshot {
            schema_version: PAPER_EXECUTION_CAPABILITY_SCHEMA.into(),
            source_id: PAPER_EXECUTION_CAPABILITY_SOURCE.into(),
            account_id: "paper-default".into(),
            account_epoch: "epoch-1".into(),
            account_profile: "v35-paper-sim-spot".into(),
            observed_at_utc_ms: 100,
            valid_until_utc_ms: 5_100,
            execution_destination: "paper_exchange".into(),
            account_mode: "cash".into(),
            position_mode: None,
            instrument_types: vec!["SPOT".into()],
            can_open_long: true,
            can_close_long: true,
            can_open_short: false,
            can_close_short: false,
        }
    }

    #[test]
    fn simulator_capability_snapshot_is_authenticated_and_tamper_evident() {
        let key = [7u8; 32];
        let signed = SignedPaperExecutionCapabilities::sign(snapshot(), &key).unwrap();
        signed.verify(&key).unwrap();
        let mut tampered = signed;
        tampered.snapshot.can_open_short = true;
        assert!(tampered.verify(&key).is_err());
    }

    #[test]
    fn simulator_capability_key_must_be_provisioned() {
        assert!(validate_key(&[1u8; 31]).is_err());
        assert!(validate_key(&[1u8; 32]).is_ok());
    }
}
