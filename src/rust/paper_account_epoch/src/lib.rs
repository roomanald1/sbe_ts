use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct PaperAccountEpoch {
    pub epoch_id: String,
    pub started_at_ms: u64,
    pub initial_balance_usd: f64,
    #[serde(default)]
    pub previous_epoch_id: Option<String>,
}

impl PaperAccountEpoch {
    pub fn validate(&self) -> anyhow::Result<()> {
        if !valid_epoch_id(&self.epoch_id) {
            bail!("paper account epoch id is invalid");
        }
        if self.started_at_ms == 0
            || !self.initial_balance_usd.is_finite()
            || self.initial_balance_usd <= 0.0
        {
            bail!("paper account epoch timestamp or initial balance is invalid");
        }
        if self
            .previous_epoch_id
            .as_deref()
            .is_some_and(|value| value != "legacy" && !valid_epoch_id(value))
        {
            bail!("previous paper account epoch id is invalid");
        }
        Ok(())
    }

    pub fn validate_configured_balance(&self, configured: f64) -> anyhow::Result<()> {
        self.validate()?;
        if !configured.is_finite() || configured <= 0.0 || configured != self.initial_balance_usd {
            bail!("configured paper balance does not match the active paper account epoch");
        }
        Ok(())
    }
}

pub fn valid_epoch_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn state_path_for_epoch(base: &Path, epoch_id: &str) -> anyhow::Result<PathBuf> {
    if !valid_epoch_id(epoch_id) {
        bail!("paper account epoch id is invalid");
    }
    let parent = base.parent().unwrap_or_else(|| Path::new("."));
    let stem = base
        .file_stem()
        .context("paper account state path has no file stem")?
        .to_string_lossy();
    let extension = base.extension().map(|value| value.to_string_lossy());
    let filename = match extension {
        Some(extension) => format!("{stem}.epoch-{epoch_id}.{extension}"),
        None => format!("{stem}.epoch-{epoch_id}"),
    };
    Ok(parent.join(filename))
}

pub fn state_path_for_marker(
    base: &Path,
    marker_path: &Path,
) -> anyhow::Result<(PathBuf, Option<PaperAccountEpoch>)> {
    let marker = load_epoch_marker(marker_path)?;
    let path = marker
        .as_ref()
        .map(|value| state_path_for_epoch(base, &value.epoch_id))
        .transpose()?
        .unwrap_or_else(|| base.to_path_buf());
    Ok((path, marker))
}

pub fn prior_state_path(
    base: &Path,
    marker: &PaperAccountEpoch,
) -> anyhow::Result<Option<PathBuf>> {
    match marker.previous_epoch_id.as_deref() {
        None | Some("legacy") => Ok(Some(base.to_path_buf())),
        Some(previous_epoch) if valid_epoch_id(previous_epoch) => {
            Ok(Some(state_path_for_epoch(base, previous_epoch)?))
        }
        Some(_) => bail!("previous paper account epoch id is invalid"),
    }
}

pub fn load_epoch_marker(path: &Path) -> anyhow::Result<Option<PaperAccountEpoch>> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(path).with_context(|| {
        format!(
            "failed to read paper account epoch marker {}",
            path.display()
        )
    })?;
    let marker: PaperAccountEpoch = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid paper account epoch marker {}", path.display()))?;
    marker.validate()?;
    Ok(Some(marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_path_is_isolated_and_rejects_path_injection() {
        assert_eq!(
            state_path_for_epoch(Path::new("/data/positions.sqlite"), "epoch-123").unwrap(),
            PathBuf::from("/data/positions.epoch-epoch-123.sqlite")
        );
        assert!(state_path_for_epoch(Path::new("/data/positions.sqlite"), "../live").is_err());
    }

    #[test]
    fn marker_requires_explicit_positive_balance_and_epoch_identity() {
        let marker = PaperAccountEpoch {
            epoch_id: "epoch-1".into(),
            started_at_ms: 100,
            initial_balance_usd: 10_000.0,
            previous_epoch_id: Some("legacy".into()),
        };
        assert!(marker.validate_configured_balance(10_000.0).is_ok());
        assert!(marker.validate_configured_balance(9_999.0).is_err());
        assert!(
            PaperAccountEpoch {
                epoch_id: "../bad".into(),
                ..marker
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn active_epoch_marker_resolves_same_fresh_store_after_restart() {
        let root = std::env::temp_dir().join(format!(
            "paper-epoch-marker-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let marker_path = root.join("paper_account_epoch.json");
        let base_path = root.join("positions.sqlite");
        let marker = PaperAccountEpoch {
            epoch_id: "restart-epoch".into(),
            started_at_ms: 1_800_000_000_000,
            initial_balance_usd: 10_000.0,
            previous_epoch_id: Some("legacy".into()),
        };
        std::fs::write(&marker_path, serde_json::to_vec(&marker).unwrap()).unwrap();

        let first_start = state_path_for_marker(&base_path, &marker_path).unwrap();
        let restarted_service = state_path_for_marker(&base_path, &marker_path).unwrap();
        let expected = state_path_for_epoch(&base_path, "restart-epoch").unwrap();
        assert_eq!(first_start.0, expected);
        assert_eq!(restarted_service.0, expected);
        assert_eq!(restarted_service.1.unwrap(), marker);
        assert_ne!(expected, base_path);

        std::fs::remove_dir_all(root).unwrap();
    }
}
