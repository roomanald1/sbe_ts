//! Versioned portfolio configuration contract.
//!
//! Portfolio revisions select canonical catalogue identities and freeze their
//! parameters. Learning may submit proposals, but only an explicit promotion
//! operation can make a validated revision active.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioEntryStatus {
    Enabled,
    Disabled,
    Blocked,
    Paused,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioExecutionMode {
    Paper,
    Disabled,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PortfolioEntry {
    pub strategy_id: String,
    pub implementation_version: String,
    pub status: PortfolioEntryStatus,
    pub configuration_hash: Option<String>,
    pub parameters: Value,
    pub symbols: Vec<String>,
    pub timeframe: Option<String>,
    pub market_universe: Option<String>,
    pub execution_mode: PortfolioExecutionMode,
    pub execution_destination: Option<String>,
    pub allocation_pool_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PortfolioRevision {
    pub schema_version: u16,
    pub revision_id: String,
    pub revision: u64,
    pub created_at_ms: u64,
    pub provenance: String,
    pub entries: BTreeMap<String, PortfolioEntry>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortfolioProposalStatus {
    Proposed,
    Rejected,
    Validated,
    Promoted,
    RolledBack,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PortfolioRevisionProposal {
    pub proposal_id: String,
    pub base_revision_id: String,
    pub proposed_revision: PortfolioRevision,
    pub proposer: String,
    pub evidence: Vec<Value>,
    pub status: PortfolioProposalStatus,
    pub submitted_at_ms: u64,
    pub resolved_at_ms: Option<u64>,
    pub resolution_reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PortfolioValidationError {
    InvalidSchemaVersion,
    InvalidRevisionIdentity,
    DuplicateEntryIdentity,
    UnknownStrategy(String),
    MissingStrategy(String),
    BlockedStrategy(String),
    ConfigurationHashMismatch(String),
    ParametersMismatch(String),
    SymbolMismatch(String),
    TimeframeMismatch(String),
    EnabledWithoutPaperDestination(String),
    EnabledWithoutAllocationPool(String),
}

impl PortfolioRevision {
    /// Validate revision identity and every enabled entry against the shared
    /// canonical strategy catalogue. Runtime approvals remain an additional,
    /// fail-closed AutoTrader admission control.
    pub fn validate_against_catalogue(
        &self,
        catalogue: &[super::super::StrategyCatalogueRecord],
    ) -> Result<(), PortfolioValidationError> {
        if self.schema_version != 1 {
            return Err(PortfolioValidationError::InvalidSchemaVersion);
        }
        if self.revision_id.trim().is_empty() || self.revision == 0 || self.created_at_ms == 0 {
            return Err(PortfolioValidationError::InvalidRevisionIdentity);
        }
        let mut seen = std::collections::BTreeSet::new();
        for (key, entry) in &self.entries {
            if key != &entry.strategy_id || !seen.insert(key) {
                return Err(PortfolioValidationError::DuplicateEntryIdentity);
            }
            let Some(definition) = catalogue.iter().find(|record| record.strategy_id == *key) else {
                return Err(PortfolioValidationError::UnknownStrategy(key.clone()));
            };
            if definition.definition["blocked"] == true
                && entry.status == PortfolioEntryStatus::Enabled
            {
                return Err(PortfolioValidationError::BlockedStrategy(key.clone()));
            }
            if entry.configuration_hash != definition.configuration_hash {
                return Err(PortfolioValidationError::ConfigurationHashMismatch(key.clone()));
            }
            if !entry.symbols.is_empty()
                && definition.symbol.as_ref().is_some_and(|symbol| {
                    !entry.symbols.iter().any(|configured| configured == symbol)
                })
            {
                return Err(PortfolioValidationError::SymbolMismatch(key.clone()));
            }
            if entry.timeframe != definition.timeframe {
                return Err(PortfolioValidationError::TimeframeMismatch(key.clone()));
            }
            let expected_parameters = if definition.provenance == "historical" {
                definition.definition.get("configuration")
            } else if definition.definition["kind"] != "research_metadata_only" {
                Some(&definition.definition)
            } else {
                None
            };
            if let Some(expected_parameters) = expected_parameters {
                if &entry.parameters != expected_parameters {
                    return Err(PortfolioValidationError::ParametersMismatch(key.clone()));
                }
            }
            if entry.status == PortfolioEntryStatus::Enabled
                && (entry.configuration_hash.is_none()
                    || entry.execution_mode != PortfolioExecutionMode::Paper
                    || entry.execution_destination.as_deref() != Some("paper_exchange"))
            {
                return Err(PortfolioValidationError::EnabledWithoutPaperDestination(
                    key.clone(),
                ));
            }
            if entry.status == PortfolioEntryStatus::Enabled
                && definition.provenance == "qepr_frozen"
                && entry.allocation_pool_id.as_deref() != Some("qepr_shared")
            {
                return Err(PortfolioValidationError::EnabledWithoutAllocationPool(
                    key.clone(),
                ));
            }
        }
        for definition in catalogue {
            if !self.entries.contains_key(&definition.strategy_id) {
                return Err(PortfolioValidationError::MissingStrategy(
                    definition.strategy_id.clone(),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn revision_with_catalogue_entries() -> (PortfolioRevision, Vec<super::super::super::StrategyCatalogueRecord>) {
        let catalogue = super::super::super::canonical_strategy_catalogue().unwrap();
        let entries = catalogue
            .iter()
            .map(|definition| {
                let metadata_only = definition.definition["kind"] == "research_metadata_only";
                let parameters = if definition.provenance == "historical" {
                    definition.definition["configuration"].clone()
                } else if metadata_only {
                    Value::Null
                } else {
                    definition.definition.clone()
                };
                let status = if metadata_only {
                    PortfolioEntryStatus::Blocked
                } else {
                    PortfolioEntryStatus::Disabled
                };
                (
                    definition.strategy_id.clone(),
                    PortfolioEntry {
                        strategy_id: definition.strategy_id.clone(),
                        implementation_version: definition
                            .configuration_version
                            .map(|version| version.to_string())
                            .unwrap_or_else(|| "blocked".to_owned()),
                        status,
                        configuration_hash: definition.configuration_hash.clone(),
                        parameters,
                        symbols: definition.symbol.iter().cloned().collect(),
                        timeframe: definition.timeframe.clone(),
                        market_universe: None,
                        execution_mode: PortfolioExecutionMode::Disabled,
                        execution_destination: None,
                        allocation_pool_id: None,
                    },
                )
            })
            .collect();
        (
            PortfolioRevision {
                schema_version: 1,
                revision_id: "test-revision-1".to_owned(),
                revision: 1,
                created_at_ms: 1,
                provenance: "test".to_owned(),
                entries,
            },
            catalogue,
        )
    }

    #[test]
    fn revision_covers_canonical_catalogue_and_enabled_entries_require_paper() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        assert_eq!(revision.entries.len(), 44);
        revision
            .validate_against_catalogue(&catalogue)
            .expect("complete disabled revision should validate");

        let strategy_id = catalogue
            .iter()
            .find(|definition| definition.provenance == "historical")
            .unwrap()
            .strategy_id
            .clone();
        let entry = revision.entries.get_mut(&strategy_id).unwrap();
        entry.status = PortfolioEntryStatus::Enabled;
        entry.execution_mode = PortfolioExecutionMode::Paper;
        entry.execution_destination = Some("paper_exchange".to_owned());
        revision.validate_against_catalogue(&catalogue).unwrap();
    }

    #[test]
    fn revision_rejects_hash_drift_and_enabled_metadata_only_candidates() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        let day001 = revision.entries.get_mut("DAY001").unwrap();
        day001.configuration_hash = Some("sha256:wrong".to_owned());
        assert_eq!(
            revision.validate_against_catalogue(&catalogue),
            Err(PortfolioValidationError::ConfigurationHashMismatch(
                "DAY001".to_owned()
            ))
        );

        let (mut revision, catalogue) = revision_with_catalogue_entries();
        let candidate = revision.entries.get_mut("QEPR00270").unwrap();
        candidate.status = PortfolioEntryStatus::Enabled;
        assert_eq!(
            revision.validate_against_catalogue(&catalogue),
            Err(PortfolioValidationError::BlockedStrategy(
                "QEPR00270".to_owned()
            ))
        );
    }
}
