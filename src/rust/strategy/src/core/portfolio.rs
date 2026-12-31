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
    /// Paper Exchange spot execution for strategies whose evaluators can emit
    /// bearish signals. Only bullish entries are admissible in this mode;
    /// bearish decisions are rejected before order admission, never mapped to
    /// spot sells or position exits.
    PaperLongOnly,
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
    LongOnlyModeRequired(String),
    LongOnlyModeUnsupported(String),
}

/// Compare JSON configuration values while allowing the lossless integer /
/// floating representation change introduced by JSON clients such as
/// JavaScript (`JSON.stringify(1.0)` emits `1`). The exact frozen content hash
/// is still validated separately, so this does not permit parameter drift.
fn catalogue_parameters_match(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Number(expected), Value::Number(actual)) => {
            if expected == actual {
                return true;
            }
            let (integer, float) = if expected.is_f64() && !actual.is_f64() {
                (actual, expected)
            } else if actual.is_f64() && !expected.is_f64() {
                (expected, actual)
            } else {
                return false;
            };
            let Some(float) = float.as_f64() else {
                return false;
            };
            // Match only exactly representable safe integers. Never coerce
            // larger integers through f64, where distinct values can alias.
            const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
            if !float.is_finite() || float.fract() != 0.0 || float.abs() > MAX_SAFE_INTEGER {
                return false;
            }
            integer
                .as_i64()
                .is_some_and(|integer| integer as f64 == float)
                || integer
                    .as_u64()
                    .is_some_and(|integer| integer as f64 == float)
        }
        (Value::Array(expected), Value::Array(actual)) => {
            expected.len() == actual.len()
                && expected
                    .iter()
                    .zip(actual)
                    .all(|(expected, actual)| catalogue_parameters_match(expected, actual))
        }
        (Value::Object(expected), Value::Object(actual)) => {
            expected.len() == actual.len()
                && expected.iter().all(|(key, expected)| {
                    actual
                        .get(key)
                        .is_some_and(|actual| catalogue_parameters_match(expected, actual))
                })
        }
        _ => expected == actual,
    }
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
            let Some(definition) = catalogue.iter().find(|record| record.strategy_id == *key)
            else {
                return Err(PortfolioValidationError::UnknownStrategy(key.clone()));
            };
            if definition.definition["blocked"] == true
                && entry.status == PortfolioEntryStatus::Enabled
            {
                return Err(PortfolioValidationError::BlockedStrategy(key.clone()));
            }
            if entry.configuration_hash != definition.configuration_hash {
                return Err(PortfolioValidationError::ConfigurationHashMismatch(
                    key.clone(),
                ));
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
                if !catalogue_parameters_match(expected_parameters, &entry.parameters) {
                    return Err(PortfolioValidationError::ParametersMismatch(key.clone()));
                }
            }
            if entry.status == PortfolioEntryStatus::Enabled
                && (entry.configuration_hash.is_none()
                    || !matches!(
                        entry.execution_mode,
                        PortfolioExecutionMode::Paper | PortfolioExecutionMode::PaperLongOnly
                    )
                    || entry.execution_destination.as_deref() != Some("paper_exchange"))
            {
                return Err(PortfolioValidationError::EnabledWithoutPaperDestination(
                    key.clone(),
                ));
            }
            if entry.status == PortfolioEntryStatus::Enabled {
                let supports_long_only = super::super::Strategy::from_name(key)
                    .is_some_and(super::super::Strategy::supports_paper_long_only_execution);
                match (supports_long_only, entry.execution_mode) {
                    (true, PortfolioExecutionMode::Paper) => {
                        return Err(PortfolioValidationError::LongOnlyModeRequired(key.clone()));
                    }
                    (false, PortfolioExecutionMode::PaperLongOnly) => {
                        return Err(PortfolioValidationError::LongOnlyModeUnsupported(
                            key.clone(),
                        ));
                    }
                    _ => {}
                }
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

    fn normalize_javascript_json_numbers(value: &Value) -> Value {
        match value {
            Value::Number(number) if number.is_f64() => {
                let Some(value) = number.as_f64() else {
                    return value.clone();
                };
                const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
                if value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER {
                    Value::Number(serde_json::Number::from(value as i64))
                } else {
                    value.into()
                }
            }
            Value::Array(values) => Value::Array(
                values
                    .iter()
                    .map(normalize_javascript_json_numbers)
                    .collect(),
            ),
            Value::Object(values) => Value::Object(
                values
                    .iter()
                    .map(|(key, value)| (key.clone(), normalize_javascript_json_numbers(value)))
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    fn javascript_json_round_trip(revision: &PortfolioRevision) -> PortfolioRevision {
        let serialized = serde_json::to_value(revision).expect("portfolio revision serializes");
        let normalized = normalize_javascript_json_numbers(&serialized);
        serde_json::from_value(normalized).expect("JSON client payload deserializes")
    }

    fn revision_with_catalogue_entries() -> (
        PortfolioRevision,
        Vec<super::super::super::StrategyCatalogueRecord>,
    ) {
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

        let strategy_id = super::super::super::Strategy::Donchian20Btc200
            .as_str()
            .to_owned();
        let entry = revision.entries.get_mut(&strategy_id).unwrap();
        entry.status = PortfolioEntryStatus::Enabled;
        entry.execution_mode = PortfolioExecutionMode::Paper;
        entry.execution_destination = Some("paper_exchange".to_owned());
        revision.validate_against_catalogue(&catalogue).unwrap();
    }

    #[test]
    fn bidirectional_live_strategies_require_explicit_paper_long_only_mode() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        let strategy = super::super::super::Strategy::LiveMomentum;
        let entry = revision.entries.get_mut(strategy.as_str()).unwrap();
        entry.status = PortfolioEntryStatus::Enabled;
        entry.execution_mode = PortfolioExecutionMode::Paper;
        entry.execution_destination = Some("paper_exchange".to_owned());
        assert_eq!(
            revision.validate_against_catalogue(&catalogue),
            Err(PortfolioValidationError::LongOnlyModeRequired(
                strategy.as_str().to_owned()
            ))
        );

        revision
            .entries
            .get_mut(strategy.as_str())
            .unwrap()
            .execution_mode = PortfolioExecutionMode::PaperLongOnly;
        revision
            .validate_against_catalogue(&catalogue)
            .expect("explicit long-only execution is a valid durable mode");
    }

    #[test]
    fn paper_long_only_mode_is_not_available_to_unrelated_strategies() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        let strategy = super::super::super::Strategy::Donchian20Btc200;
        let entry = revision.entries.get_mut(strategy.as_str()).unwrap();
        entry.status = PortfolioEntryStatus::Enabled;
        entry.execution_mode = PortfolioExecutionMode::PaperLongOnly;
        entry.execution_destination = Some("paper_exchange".to_owned());
        assert_eq!(
            revision.validate_against_catalogue(&catalogue),
            Err(PortfolioValidationError::LongOnlyModeUnsupported(
                strategy.as_str().to_owned()
            ))
        );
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

    #[test]
    fn revision_extension_accepts_lossless_json_client_number_round_trip() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        let de001_hash = revision.entries["DE001"].configuration_hash.clone();
        revision = javascript_json_round_trip(&revision);
        assert_eq!(revision.entries["DE001"].configuration_hash, de001_hash);
        let de001 = revision.entries.get_mut("DE001").unwrap();
        assert_eq!(
            de001.parameters["entry"]["conditions"]["conditions"][0]["conditions"]["parameters"]["threshold_bps"]
                ["value"],
            serde_json::json!(0)
        );

        // Enabling an individually ready candidate must not fail because an
        // unchanged, disabled DE001 entry crossed a JSON client boundary.
        let day004 = revision.entries.get_mut("DAY004").unwrap();
        day004.status = PortfolioEntryStatus::Enabled;
        day004.execution_mode = PortfolioExecutionMode::Paper;
        day004.execution_destination = Some("paper_exchange".to_owned());
        day004.allocation_pool_id = Some("qepr_shared".to_owned());

        revision
            .validate_against_catalogue(&catalogue)
            .expect("lossless JSON number representation changes preserve frozen parameters");
        assert_eq!(
            revision.entries["DE001"].status,
            PortfolioEntryStatus::Disabled
        );
    }

    #[test]
    fn revision_extension_rejects_actual_de001_parameter_change() {
        let (mut revision, catalogue) = revision_with_catalogue_entries();
        revision = javascript_json_round_trip(&revision);
        revision.entries.get_mut("DE001").unwrap().parameters["entry"]["conditions"]["conditions"]
            [0]["conditions"]["parameters"]["threshold_bps"]["value"] = serde_json::json!(0.25);
        let day004 = revision.entries.get_mut("DAY004").unwrap();
        day004.status = PortfolioEntryStatus::Enabled;
        day004.execution_mode = PortfolioExecutionMode::Paper;
        day004.execution_destination = Some("paper_exchange".to_owned());
        day004.allocation_pool_id = Some("qepr_shared".to_owned());

        assert_eq!(
            revision.validate_against_catalogue(&catalogue),
            Err(PortfolioValidationError::ParametersMismatch(
                "DE001".to_owned()
            ))
        );
    }
}
