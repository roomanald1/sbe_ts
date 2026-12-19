//! Domain-neutral, point-in-time feature evidence and transport contract.
//!
//! This module defines data contracts only: it intentionally owns no provider,
//! persistence, cache, or runtime subscription behavior.

use crate::signals::SourceRecordIdentity;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const FEATURE_CONTRACT_VERSION: u16 = 1;
/// A conservative envelope bound; callers may impose smaller transport limits.
pub const MAX_FEATURE_PAYLOAD_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FeatureKey {
    pub feature_id: String,
    pub feature_version: String,
    pub calculation_version: String,
    pub scope: FeatureScope,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub venue: Option<String>,
    #[serde(default)]
    pub horizon: Option<String>,
    #[serde(default)]
    pub universe_id: Option<String>,
}

impl FeatureKey {
    pub fn validate(&self) -> Result<(), ContractError> {
        if !valid_component(&self.feature_id, 128)
            || !valid_component(&self.feature_version, 64)
            || !valid_component(&self.calculation_version, 64)
        {
            return Err(ContractError::InvalidKey);
        }
        for value in [
            self.symbol.as_deref(),
            self.group_id.as_deref(),
            self.venue.as_deref(),
            self.horizon.as_deref(),
            self.universe_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if !valid_component(value, 128) {
                return Err(ContractError::InvalidKey);
            }
        }
        let required_identity_present = match self.scope {
            FeatureScope::Global => true,
            FeatureScope::Universe => self.universe_id.is_some(),
            FeatureScope::Symbol => self.symbol.is_some(),
            FeatureScope::VenueInstrument => self.venue.is_some() && self.symbol.is_some(),
        };
        if !required_identity_present {
            return Err(ContractError::InvalidKey);
        }
        Ok(())
    }
}

fn valid_component(value: &str, max_bytes: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max_bytes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureScope {
    Global,
    Universe,
    Symbol,
    VenueInstrument,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimestampStatus {
    Observed,
    Estimated,
    Unavailable,
}

/// Millisecond timestamp with explicit provenance. Unavailable timestamps
/// carry no numeric value; zero remains a valid timestamp when available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimestampEvidence {
    pub status: TimestampStatus,
    #[serde(default)]
    pub at_ms: Option<u64>,
    #[serde(default)]
    pub uncertainty_ms: Option<u64>,
}

impl TimestampEvidence {
    pub const fn observed(at_ms: u64) -> Self {
        Self {
            status: TimestampStatus::Observed,
            at_ms: Some(at_ms),
            uncertainty_ms: None,
        }
    }

    pub const fn estimated(at_ms: u64, uncertainty_ms: Option<u64>) -> Self {
        Self {
            status: TimestampStatus::Estimated,
            at_ms: Some(at_ms),
            uncertainty_ms,
        }
    }

    pub const fn unavailable() -> Self {
        Self {
            status: TimestampStatus::Unavailable,
            at_ms: None,
            uncertainty_ms: None,
        }
    }

    fn is_well_formed(self) -> bool {
        match self.status {
            TimestampStatus::Unavailable => self.at_ms.is_none() && self.uncertainty_ms.is_none(),
            TimestampStatus::Observed => self.at_ms.is_some() && self.uncertainty_ms.is_none(),
            TimestampStatus::Estimated => self.at_ms.is_some(),
        }
    }

    fn conservative_upper_bound(self) -> Option<u64> {
        match (self.status, self.at_ms) {
            (TimestampStatus::Observed, Some(at)) => Some(at),
            (TimestampStatus::Estimated, Some(at)) => self
                .uncertainty_ms
                .and_then(|uncertainty| at.checked_add(uncertainty)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureFreshness {
    Fresh,
    Stale,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureQuality {
    Valid,
    Estimated,
    Provisional,
    Conflicting,
    Invalid,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FeatureAvailability {
    Available,
    WarmingUp,
    DevelopingOnly,
    MissingRequiredData,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureObservation {
    pub schema_version: u16,
    pub payload_version: String,
    pub observation_id: String,
    pub key: FeatureKey,
    pub source_id: String,
    pub source_version: String,
    pub source_record_identity: SourceRecordIdentity,
    #[serde(default)]
    pub revision_of: Option<String>,
    #[serde(default)]
    pub revision_sequence: Option<u64>,
    pub observed_at: TimestampEvidence,
    pub first_observed_at: TimestampEvidence,
    pub ingested_at: TimestampEvidence,
    pub available_at: TimestampEvidence,
    pub as_of: TimestampEvidence,
    pub freshness: FeatureFreshness,
    pub quality: FeatureQuality,
    pub availability: FeatureAvailability,
    pub payload: Value,
}

impl FeatureObservation {
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != FEATURE_CONTRACT_VERSION {
            return Err(ContractError::UnsupportedVersion(self.schema_version));
        }
        self.key.validate()?;
        if !valid_component(&self.payload_version, 64) {
            return Err(ContractError::InvalidPayloadVersion);
        }
        if !valid_component(&self.observation_id, 128)
            || !valid_component(&self.source_id, 128)
            || !valid_component(&self.source_version, 64)
            || !self.source_record_identity.is_valid()
        {
            return Err(ContractError::InvalidIdentity);
        }
        match (&self.revision_of, self.revision_sequence) {
            (Some(parent), Some(_))
                if valid_component(parent, 128) && parent != &self.observation_id => {}
            (None, None) => {}
            _ => return Err(ContractError::InvalidIdentity),
        }
        for timestamp in [
            self.observed_at,
            self.first_observed_at,
            self.ingested_at,
            self.available_at,
            self.as_of,
        ] {
            if !timestamp.is_well_formed() {
                return Err(ContractError::InvalidTimestamp);
            }
        }
        let bytes = serde_json::to_vec(&self.payload).map_err(|_| ContractError::InvalidPayload)?;
        if bytes.len() > MAX_FEATURE_PAYLOAD_BYTES {
            return Err(ContractError::PayloadTooLarge);
        }
        Ok(())
    }

    /// Conservative decision-time eligibility: availability evidence must be
    /// known and no later than the query, and the value must be usable.
    pub fn eligible_as_of(&self, query_at_ms: u64) -> bool {
        let availability_proven_by = self.available_at.conservative_upper_bound();
        let as_of_proven_by = self.as_of.conservative_upper_bound();
        self.validate().is_ok()
            && availability_proven_by.is_some_and(|at| at <= query_at_ms)
            && as_of_proven_by.is_some_and(|at| at <= query_at_ms)
            && self.availability == FeatureAvailability::Available
            && matches!(
                self.quality,
                FeatureQuality::Valid | FeatureQuality::Estimated
            )
            && self.freshness == FeatureFreshness::Fresh
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotCompleteness {
    Complete,
    Gap,
    OutOfOrder,
    Restarted,
    ResnapshotRequired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureSnapshot {
    pub schema_version: u16,
    pub key: FeatureKey,
    pub generation: u64,
    pub sequence: u64,
    pub as_of: TimestampEvidence,
    pub completeness: SnapshotCompleteness,
    pub observations: BTreeMap<String, FeatureObservation>,
}

impl FeatureSnapshot {
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != FEATURE_CONTRACT_VERSION {
            return Err(ContractError::UnsupportedVersion(self.schema_version));
        }
        self.key.validate()?;
        if !self.as_of.is_well_formed() {
            return Err(ContractError::InvalidTimestamp);
        }
        for (id, observation) in &self.observations {
            observation.validate()?;
            if id != &observation.observation_id || observation.key != self.key {
                return Err(ContractError::SnapshotKeyMismatch);
            }
        }
        Ok(())
    }

    /// Install a complete authoritative resnapshot. Older generations cannot
    /// roll state back; a generation change must begin from a full snapshot.
    pub fn install_resnapshot(
        &mut self,
        replacement: FeatureSnapshot,
    ) -> Result<(), ContractError> {
        replacement.validate()?;
        if replacement.completeness != SnapshotCompleteness::Complete
            || replacement.key != self.key
            || replacement.generation < self.generation
            || (replacement.generation == self.generation && replacement.sequence < self.sequence)
        {
            return Err(ContractError::InvalidResnapshot);
        }
        *self = replacement;
        Ok(())
    }

    /// Returns only decision-time-eligible observations from a complete
    /// snapshot. Partial data remain inspectable for diagnostics but cannot be
    /// consumed as a complete feature set.
    pub fn eligible_observations_as_of(
        &self,
        query_at_ms: u64,
    ) -> Result<Vec<&FeatureObservation>, ContractError> {
        self.validate()?;
        if self.completeness != SnapshotCompleteness::Complete
            || !self
                .as_of
                .conservative_upper_bound()
                .is_some_and(|as_of| as_of <= query_at_ms)
        {
            return Err(ContractError::SnapshotNotEligible);
        }
        Ok(self
            .observations
            .values()
            .filter(|observation| observation.eligible_as_of(query_at_ms))
            .collect())
    }

    pub fn apply_delta(&mut self, delta: FeatureDelta) -> Result<(), ContractError> {
        if let Err(error) = delta.validate() {
            self.completeness = SnapshotCompleteness::ResnapshotRequired;
            return Err(error);
        }
        if self.completeness != SnapshotCompleteness::Complete {
            return Err(ContractError::ResnapshotRequired);
        }
        if delta.key != self.key {
            self.completeness = SnapshotCompleteness::ResnapshotRequired;
            return Err(ContractError::GenerationMismatch);
        }
        if delta.generation < self.generation {
            return Err(ContractError::OutOfOrder);
        }
        if delta.generation > self.generation {
            self.completeness = SnapshotCompleteness::ResnapshotRequired;
            return Err(ContractError::GenerationMismatch);
        }
        let Some(expected) = self.sequence.checked_add(1) else {
            self.completeness = SnapshotCompleteness::ResnapshotRequired;
            return Err(ContractError::SequenceExhausted);
        };
        if delta.sequence < expected {
            self.completeness = SnapshotCompleteness::OutOfOrder;
            return Err(ContractError::OutOfOrder);
        }
        if delta.sequence > expected {
            self.completeness = SnapshotCompleteness::Gap;
            return Err(ContractError::SequenceGap);
        }
        match delta.change {
            FeatureChange::Upsert(observation) => {
                if let Some(existing) = self.observations.get(&observation.observation_id) {
                    if existing != &observation {
                        self.completeness = SnapshotCompleteness::ResnapshotRequired;
                        return Err(ContractError::ObservationIdentityConflict);
                    }
                }
                self.observations
                    .entry(observation.observation_id.clone())
                    .or_insert(observation);
            }
            FeatureChange::Remove { observation_id } => {
                self.observations.remove(&observation_id);
            }
        }
        self.sequence = delta.sequence;
        self.as_of = delta.as_of;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FeatureDelta {
    pub schema_version: u16,
    pub key: FeatureKey,
    pub generation: u64,
    pub sequence: u64,
    pub as_of: TimestampEvidence,
    pub change: FeatureChange,
}

impl FeatureDelta {
    fn validate(&self) -> Result<(), ContractError> {
        if self.schema_version != FEATURE_CONTRACT_VERSION {
            return Err(ContractError::UnsupportedVersion(self.schema_version));
        }
        self.key.validate()?;
        if !self.as_of.is_well_formed() {
            return Err(ContractError::InvalidTimestamp);
        }
        if let FeatureChange::Upsert(observation) = &self.change {
            observation.validate()?;
            if observation.key != self.key {
                return Err(ContractError::SnapshotKeyMismatch);
            }
        } else if let FeatureChange::Remove { observation_id } = &self.change {
            if observation_id.is_empty() {
                return Err(ContractError::InvalidIdentity);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum FeatureChange {
    Upsert(FeatureObservation),
    Remove { observation_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractError {
    InvalidKey,
    InvalidIdentity,
    InvalidPayloadVersion,
    InvalidTimestamp,
    InvalidPayload,
    PayloadTooLarge,
    UnsupportedVersion(u16),
    SnapshotKeyMismatch,
    ObservationIdentityConflict,
    InvalidResnapshot,
    GenerationMismatch,
    OutOfOrder,
    SequenceGap,
    SequenceExhausted,
    ResnapshotRequired,
    SnapshotNotEligible,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> FeatureKey {
        FeatureKey {
            feature_id: "sample".into(),
            feature_version: "1".into(),
            calculation_version: "1".into(),
            scope: FeatureScope::Symbol,
            symbol: Some("ABC".into()),
            group_id: None,
            venue: None,
            horizon: None,
            universe_id: None,
        }
    }

    fn observation(
        id: &str,
        revision: Option<&str>,
        available: TimestampEvidence,
        payload: Value,
    ) -> FeatureObservation {
        FeatureObservation {
            schema_version: FEATURE_CONTRACT_VERSION,
            payload_version: "json.v1".into(),
            observation_id: id.into(),
            key: key(),
            source_id: "source".into(),
            source_version: "1".into(),
            source_record_identity: SourceRecordIdentity::new("test", "epoch-1", id),
            revision_of: revision.map(str::to_owned),
            revision_sequence: revision.map(|_| 2),
            observed_at: TimestampEvidence::observed(0),
            first_observed_at: TimestampEvidence::observed(0),
            ingested_at: TimestampEvidence::observed(1),
            available_at: available,
            as_of: TimestampEvidence::observed(1),
            freshness: FeatureFreshness::Fresh,
            quality: FeatureQuality::Valid,
            availability: FeatureAvailability::Available,
            payload,
        }
    }

    fn snapshot() -> FeatureSnapshot {
        FeatureSnapshot {
            schema_version: FEATURE_CONTRACT_VERSION,
            key: key(),
            generation: 1,
            sequence: 0,
            as_of: TimestampEvidence::observed(1),
            completeness: SnapshotCompleteness::Complete,
            observations: BTreeMap::new(),
        }
    }

    #[test]
    fn zero_is_measured_and_unavailable_is_not() {
        let measured = observation(
            "zero",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(0),
        );
        assert!(measured.validate().is_ok());
        assert!(measured.eligible_as_of(1));
        let absent = observation(
            "missing",
            None,
            TimestampEvidence::unavailable(),
            Value::Null,
        );
        assert!(!absent.eligible_as_of(u64::MAX));
    }

    #[test]
    fn future_availability_is_not_eligible() {
        let future = observation(
            "future",
            None,
            TimestampEvidence::estimated(101, Some(5)),
            serde_json::json!(3),
        );
        assert!(!future.eligible_as_of(100));
        assert!(!future.eligible_as_of(105));
        assert!(future.eligible_as_of(106));
    }

    #[test]
    fn estimated_as_of_uses_its_conservative_upper_bound() {
        let mut value = observation(
            "as-of-estimate",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(3),
        );
        value.as_of = TimestampEvidence::estimated(100, Some(5));
        assert!(!value.eligible_as_of(104));
        assert!(value.eligible_as_of(105));
        value.as_of = TimestampEvidence::estimated(100, None);
        assert!(!value.eligible_as_of(100));
    }

    #[test]
    fn key_requires_scope_identity_and_bounded_nonempty_components() {
        let mut value = key();
        value.symbol = None;
        assert_eq!(value.validate(), Err(ContractError::InvalidKey));
        value.scope = FeatureScope::Universe;
        value.universe_id = Some("universe-v1".into());
        assert_eq!(value.validate(), Ok(()));
        value.scope = FeatureScope::VenueInstrument;
        value.venue = Some("venue".into());
        assert_eq!(value.validate(), Err(ContractError::InvalidKey));
        value.symbol = Some("instrument".into());
        assert_eq!(value.validate(), Ok(()));
        value.venue = Some(" ".into());
        assert_eq!(value.validate(), Err(ContractError::InvalidKey));
    }

    #[test]
    fn invalid_payload_version_and_revision_identity_are_rejected() {
        let mut value = observation(
            "obs",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(1),
        );
        value.payload_version.clear();
        assert_eq!(value.validate(), Err(ContractError::InvalidPayloadVersion));
        value.payload_version = "json.v1".into();
        value.revision_of = Some("obs".into());
        value.revision_sequence = Some(1);
        assert_eq!(value.validate(), Err(ContractError::InvalidIdentity));
        value.revision_of = Some(String::new());
        assert_eq!(value.validate(), Err(ContractError::InvalidIdentity));
    }

    #[test]
    fn feature_payload_limit_is_enforced() {
        let value = observation(
            "bounded-payload",
            None,
            TimestampEvidence::observed(0),
            Value::String("x".repeat(MAX_FEATURE_PAYLOAD_BYTES + 1)),
        );
        assert_eq!(value.validate(), Err(ContractError::PayloadTooLarge));
    }

    #[test]
    fn timestamp_evidence_rejects_inconsistent_provenance() {
        let mut value = observation(
            "timestamp-check",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(1),
        );
        value.ingested_at.uncertainty_ms = Some(1);
        assert_eq!(value.validate(), Err(ContractError::InvalidTimestamp));
        value.ingested_at = TimestampEvidence {
            status: TimestampStatus::Unavailable,
            at_ms: None,
            uncertainty_ms: Some(1),
        };
        assert_eq!(value.validate(), Err(ContractError::InvalidTimestamp));
    }

    #[test]
    fn observation_idempotence_preserves_content_and_rejects_conflict() {
        let existing = observation(
            "same-id",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(1),
        );
        let mut state = snapshot();
        state
            .observations
            .insert(existing.observation_id.clone(), existing.clone());
        let delta = |sequence, value| FeatureDelta {
            schema_version: FEATURE_CONTRACT_VERSION,
            key: key(),
            generation: 1,
            sequence,
            as_of: TimestampEvidence::observed(sequence),
            change: FeatureChange::Upsert(value),
        };
        assert_eq!(state.apply_delta(delta(1, existing.clone())), Ok(()));
        assert_eq!(state.observations.len(), 1);
        let conflicting = observation(
            "same-id",
            None,
            TimestampEvidence::observed(0),
            serde_json::json!(2),
        );
        assert_eq!(
            state.apply_delta(delta(2, conflicting)),
            Err(ContractError::ObservationIdentityConflict)
        );
        assert_eq!(state.observations["same-id"], existing);
        assert_eq!(state.completeness, SnapshotCompleteness::ResnapshotRequired);
    }

    #[test]
    fn resnapshot_cannot_roll_sequence_back_in_same_generation() {
        let mut state = snapshot();
        state.sequence = 4;
        let mut replacement = snapshot();
        replacement.sequence = 3;
        assert_eq!(
            state.install_resnapshot(replacement),
            Err(ContractError::InvalidResnapshot)
        );
        assert_eq!(state.sequence, 4);
    }

    #[test]
    fn revisions_have_distinct_identity_and_preserve_prior_observation() {
        let first = observation(
            "revision-1",
            None,
            TimestampEvidence::observed(1),
            serde_json::json!(7),
        );
        let revised = observation(
            "revision-2",
            Some("revision-1"),
            TimestampEvidence::observed(2),
            serde_json::json!(8),
        );
        let mut state = snapshot();
        state
            .observations
            .insert(first.observation_id.clone(), first);
        let delta = FeatureDelta {
            schema_version: 1,
            key: key(),
            generation: 1,
            sequence: 1,
            as_of: TimestampEvidence::observed(2),
            change: FeatureChange::Upsert(revised),
        };
        state.apply_delta(delta).unwrap();
        assert_eq!(state.observations.len(), 2);
        assert_eq!(
            state.observations["revision-1"].payload,
            serde_json::json!(7)
        );
    }

    #[test]
    fn out_of_order_fails_closed_and_gap_requires_resnapshot() {
        let mut state = snapshot();
        let delta = |sequence| FeatureDelta {
            schema_version: 1,
            key: key(),
            generation: 1,
            sequence,
            as_of: TimestampEvidence::observed(sequence),
            change: FeatureChange::Remove {
                observation_id: "x".into(),
            },
        };
        assert_eq!(state.apply_delta(delta(0)), Err(ContractError::OutOfOrder));
        assert_eq!(state.sequence, 0);
        assert_eq!(
            state.apply_delta(delta(1)),
            Err(ContractError::ResnapshotRequired)
        );
        let mut recovered = snapshot();
        recovered.generation = 2;
        assert_eq!(state.install_resnapshot(recovered), Ok(()));
        assert_eq!(state.completeness, SnapshotCompleteness::Complete);

        let mut gap_state = snapshot();
        assert_eq!(
            gap_state.apply_delta(delta(2)),
            Err(ContractError::SequenceGap)
        );
        assert_eq!(gap_state.completeness, SnapshotCompleteness::Gap);
    }

    #[test]
    fn incomplete_or_future_snapshot_is_not_consumable() {
        let mut state = snapshot();
        assert!(state.eligible_observations_as_of(1).unwrap().is_empty());
        assert_eq!(
            state.eligible_observations_as_of(0),
            Err(ContractError::SnapshotNotEligible)
        );
        state.completeness = SnapshotCompleteness::Gap;
        assert_eq!(
            state.eligible_observations_as_of(u64::MAX),
            Err(ContractError::SnapshotNotEligible)
        );
    }

    #[test]
    fn serde_round_trip_additive_compatibility_and_version_rejection() {
        let value = serde_json::to_value(snapshot()).unwrap();
        let mut older = value.clone();
        older.as_object_mut().unwrap().remove("future_extension");
        for field in ["symbol", "group_id", "venue", "horizon", "universe_id"] {
            older["key"].as_object_mut().unwrap().remove(field);
        }
        let mut expected = snapshot();
        expected.key.symbol = None;
        assert_eq!(
            serde_json::from_value::<FeatureSnapshot>(older).unwrap(),
            expected
        );
        let round_trip: FeatureSnapshot = serde_json::from_value(value).unwrap();
        assert_eq!(round_trip.validate(), Ok(()));
        let mut bad_version = round_trip;
        bad_version.schema_version = 99;
        assert_eq!(
            bad_version.validate(),
            Err(ContractError::UnsupportedVersion(99))
        );
    }
}
