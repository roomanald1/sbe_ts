#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewsHeadlineAttribution {
    pub title: String,
    pub url: String,
    pub published_at: String,
    pub received_at_ms: u64,
    pub matched_asset: String,
    pub direction: String,
    pub score: f64,
    pub sentiment_model: String,
    pub sentiment_confidence: f64,
    pub matched_keywords: Vec<String>,
    pub signal_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NewsAttribution {
    pub pre_news_score: f64,
    pub post_news_score: f64,
    pub aggregate_score: f64,
    pub weight: f64,
    pub article_count: usize,
    pub source: String,
    pub articles: Vec<NewsHeadlineAttribution>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalSnapshot {
    pub symbol: String,
    pub timestamp: u64,
    pub direction: String,
    pub score: f64,
    pub strength: f64,
    pub components: SignalComponents,
    pub reasons: Vec<String>,
    /// News evidence that contributed to this signal, captured for decision audits.
    #[serde(default)]
    pub news_attribution: Option<NewsAttribution>,
    pub stale: bool,
    /// Heuristic probability (0..1) that recent prices are trading in a range.
    #[serde(default)]
    pub ranging_probability: Option<f64>,
    /// Observed low/high over the five-minute analysis window.
    #[serde(default)]
    pub range_lower_bound: Option<f64>,
    #[serde(default)]
    pub range_upper_bound: Option<f64>,
    /// Current price location within the observed range, normalized to 0..1.
    #[serde(default)]
    pub range_location: Option<f64>,
    /// Fraction of the engine's directional inputs that were available.
    #[serde(default)]
    pub evidence_coverage: Option<f64>,
    /// Outcome-calibrated hit-rate estimate. `strength` remains raw conviction.
    #[serde(default)]
    pub estimated_accuracy: Option<f64>,
    /// Read-only reversal assessments from closed-bar structure; no trade attribution is implied.
    #[serde(default)]
    pub candle_reversals: Vec<StructureReversalProjection>,
    #[serde(default)]
    pub continuations: Vec<StructureContinuationProjection>,
}

/// Bounded, versioned source checkpoint for active detector occurrences.
/// A missing, malformed, or unsupported version is treated as unknown.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StructureIdentityCheckpoint {
    pub version: u16,
    pub symbol: String,
    pub watermark: u64,
    /// Closed structure-bar event epoch/cursor. Missing legacy values stay unknown.
    #[serde(default)]
    pub closed_bar_epoch: Option<u64>,
    #[serde(default)]
    pub closed_bar_cursor: Option<u64>,
    pub occurrences: Vec<StructureOccurrenceIdentity>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalOpportunityDisposition {
    #[default]
    MissingProducerAssociation,
    AmbiguousProducerAssociation,
    Associated,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StructureOccurrenceIdentity {
    pub catalogue_id: String,
    pub detector_version: String,
    pub variant_id: String,
    pub parameters_sha256: String,
    pub parameters: std::collections::BTreeMap<String, f64>,
    /// Detector-local lifecycle identity. Unlike opportunity_cluster_id, this
    /// remains unique when a trusted producer associates multiple detectors
    /// with one canonical source opportunity.
    #[serde(default)]
    pub detector_occurrence_id: String,
    pub opportunity_cluster_id: String,
    /// Present only when an upstream producer explicitly associates this
    /// occurrence with a causal episode. Local detector IDs are not aliases.
    #[serde(default)]
    pub producer_opportunity: Option<ProducerOpportunityIdentity>,
    #[serde(default)]
    pub opportunity_association_schema: String,
    #[serde(default)]
    pub opportunity_family: String,
    #[serde(default)]
    pub opportunity_created_at_ms: Option<u64>,
    #[serde(default)]
    pub opportunity_schema_version: Option<u16>,
    #[serde(default)]
    pub canonical_opportunity_disposition: CanonicalOpportunityDisposition,
    #[serde(default)]
    pub source_records: Option<Vec<SourceRecordIdentity>>,
    /// Exact source events supplied by the opportunity producer. None means
    /// no cross-detector association is asserted.
    #[serde(default)]
    pub source_event_ids: Option<Vec<String>>,
    /// Direction asserted by the detector while this occurrence was a match.
    /// Persisted so a later directionless NoMatch invalidation never infers
    /// which side of the original pattern was active.
    #[serde(default)]
    pub structure_direction: Option<String>,
    #[serde(default)]
    pub sfp_direction: Option<String>,
    #[serde(default)]
    pub sfp_sweep_extreme: Option<f64>,
    #[serde(default)]
    pub sfp_expiry_at_ms: Option<u64>,
}

/// Producer-issued identity of one causal episode. The producer contract is
/// that an episode ID is minted for one origin event/lifecycle, remains stable
/// over replay, and is never reused for a distinct causal opportunity.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProducerOpportunityIdentity {
    pub producer_namespace: String,
    pub source_epoch: String,
    pub causal_episode_id: String,
}

impl ProducerOpportunityIdentity {
    pub fn is_valid(&self) -> bool {
        let valid = |value: &str| {
            !value.is_empty()
                && value.len() <= 128
                && value.is_ascii()
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        };
        valid(&self.producer_namespace)
            && valid(&self.source_epoch)
            && valid(&self.causal_episode_id)
    }

    /// An unambiguous encoding of the exact producer-owned identity tuple.
    pub fn canonical_root_id(&self) -> Option<String> {
        self.is_valid().then(|| {
            format!(
                "producer-opportunity:v1:{}:{}:{}:{}:{}:{}",
                self.producer_namespace.len(),
                self.producer_namespace,
                self.source_epoch.len(),
                self.source_epoch,
                self.causal_episode_id.len(),
                self.causal_episode_id,
            )
        })
    }
}

/// Explicit producer-owned association between detector occurrences and one
/// causal episode. Two projections are the same opportunity only when this
/// exact producer identity, association schema and opportunity family match.
/// Shared source records alone are not an association. Insights never derives
/// this link from timestamps, direction, geometry, or candle equality.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StructureOpportunityAssociation {
    pub version: u16,
    pub association_schema: String,
    pub opportunity_family: String,
    pub created_at_ms: u64,
    pub episode_schema_version: u16,
    pub producer_opportunity: ProducerOpportunityIdentity,
    pub source_records: Vec<SourceRecordIdentity>,
    pub occurrences: Vec<StructureOpportunityOccurrenceRef>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StructureOpportunityOccurrenceRef {
    pub detector_version: String,
    pub detector_occurrence_id: String,
}

impl StructureOpportunityAssociation {
    pub fn is_valid_shape(&self) -> bool {
        fn valid_op1_id(value: &str) -> bool {
            value.len() == 36
                && value.starts_with("op1-")
                && value[4..]
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        }
        if self.version != 1
            || self.association_schema != "producer_episode:v1"
            || self.opportunity_family.is_empty()
            || self.opportunity_family.len() > 64
            || self.created_at_ms == 0
            || self.episode_schema_version == 0
            || !self.opportunity_family.is_ascii()
            || !self.producer_opportunity.is_valid()
            || !(1..=LIVE_BAR_SOURCE_RECORD_LIMIT).contains(&self.source_records.len())
            || !(2..=16).contains(&self.occurrences.len())
        {
            return false;
        }
        let mut source_events = std::collections::BTreeSet::new();
        if !self.source_records.iter().all(|source| {
            source.is_valid()
                && source.producer_namespace == self.producer_opportunity.producer_namespace
                && source.source_epoch == self.producer_opportunity.source_epoch
                && source_events.insert(source)
        }) {
            return false;
        }
        let mut detectors = std::collections::BTreeSet::new();
        let mut occurrence_ids = std::collections::BTreeSet::new();
        self.occurrences.iter().all(|reference| {
            !reference.detector_version.is_empty()
                && reference.detector_version.len() <= 64
                && catalogue_id_for_detector(&reference.detector_version).is_some()
                && valid_op1_id(&reference.detector_occurrence_id)
                && detectors.insert(reference.detector_version.as_str())
                && occurrence_ids.insert(reference.detector_occurrence_id.as_str())
        })
    }

    pub fn same_causal_opportunity(&self, other: &Self) -> bool {
        self.is_valid_shape()
            && other.is_valid_shape()
            && self.association_schema == other.association_schema
            && self.version == other.version
            && self.opportunity_family == other.opportunity_family
            && self.created_at_ms == other.created_at_ms
            && self.episode_schema_version == other.episode_schema_version
            && self.producer_opportunity == other.producer_opportunity
            && self.source_records == other.source_records
    }

    /// Applies this explicit producer contract to exact active occurrence
    /// identities. Missing, duplicate, or conflicting references fail closed.
    pub fn apply_to_occurrences(
        &self,
        active: &[StructureOccurrenceIdentity],
    ) -> Result<Vec<StructureOccurrenceIdentity>, CanonicalOpportunityDisposition> {
        if !self.is_valid_shape() {
            return Err(
                if !self.producer_opportunity.is_valid() || self.source_records.is_empty() {
                    CanonicalOpportunityDisposition::MissingProducerAssociation
                } else {
                    CanonicalOpportunityDisposition::AmbiguousProducerAssociation
                },
            );
        }
        let root_id = self
            .producer_opportunity
            .canonical_root_id()
            .ok_or(CanonicalOpportunityDisposition::MissingProducerAssociation)?;
        let mut projected = Vec::with_capacity(self.occurrences.len());
        for reference in &self.occurrences {
            let mut matching = active.iter().filter(|identity| {
                identity.detector_version == reference.detector_version
                    && identity.detector_occurrence_id == reference.detector_occurrence_id
            });
            let Some(first) = matching.next() else {
                return Err(CanonicalOpportunityDisposition::MissingProducerAssociation);
            };
            let mut identity = first.clone();
            if matching.next().is_some()
                || identity
                    .producer_opportunity
                    .as_ref()
                    .is_some_and(|existing| existing != &self.producer_opportunity)
                || (identity.producer_opportunity.is_some()
                    && (identity.opportunity_family != self.opportunity_family
                        || identity.opportunity_created_at_ms != Some(self.created_at_ms)
                        || identity.opportunity_schema_version
                            != Some(self.episode_schema_version)
                        || identity.source_records.as_ref() != Some(&self.source_records)))
            {
                return Err(CanonicalOpportunityDisposition::AmbiguousProducerAssociation);
            }
            identity.opportunity_cluster_id = root_id.clone();
            identity.producer_opportunity = Some(self.producer_opportunity.clone());
            identity.opportunity_association_schema = self.association_schema.clone();
            identity.opportunity_family = self.opportunity_family.clone();
            identity.opportunity_created_at_ms = Some(self.created_at_ms);
            identity.opportunity_schema_version = Some(self.episode_schema_version);
            identity.canonical_opportunity_disposition =
                CanonicalOpportunityDisposition::Associated;
            identity.source_records = Some(self.source_records.clone());
            projected.push(identity);
        }
        Ok(projected)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStructureReason {
    Invalidated,
    Expired,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TerminalStructureDisposition {
    pub detector_id: String,
    pub reason: TerminalStructureReason,
    /// Empty when the occurrence has no producer-owned canonical association.
    #[serde(default)]
    pub opportunity_cluster_id: String,
    pub source_time_ms: u64,
    pub event_epoch: u64,
    pub cursor: u64,
}

/// Causal reversal projection carried with the market signal into Scout input.
/// Source detectors fill geometry, lifecycle, and canonical identity when known.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StructureReversalProjection {
    pub detector_id: String,
    pub result: String,
    pub direction: Option<String>,
    pub timeframe_ms: u64,
    pub availability: String,
    /// Trade-stream ordering/formation status, separate from model readiness.
    pub market_stream_status: String,
    pub volume_status: String,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
    pub observed_at_ms: Option<u64>,
    /// Optional causal geometry is populated for structural reversal detectors
    /// such as REV-SFP; ordinary candle hypotheses leave it absent.
    pub level: Option<f64>,
    pub sweep_extreme: Option<f64>,
    pub target_level: Option<f64>,
    pub atr_at_sweep: Option<f64>,
    pub penetration_atr: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    pub confirmation_bars: Option<u8>,
    #[serde(default)]
    pub geometry: Option<StructureReversalGeometry>,
    /// Additive pattern-specific geometry; legacy point-based consumers remain unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern_geometry: Option<StructurePatternGeometry>,
    #[serde(default)]
    pub opportunity_cluster_id: Option<String>,
    #[serde(default)]
    pub catalogue_id: Option<String>,
    #[serde(default)]
    pub opportunity_identity_version: Option<u16>,
    #[serde(default)]
    pub detector_version: Option<String>,
    #[serde(default)]
    pub variant_id: Option<String>,
    #[serde(default)]
    pub parameters_sha256: Option<String>,
    #[serde(default)]
    pub parameters: Option<std::collections::BTreeMap<String, f64>>,
    #[serde(default)]
    pub terminal_disposition: Option<TerminalStructureDisposition>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StructureReversalGeometry {
    pub point1: Option<(u64, f64)>,
    pub point2: Option<(u64, f64)>,
    pub point3: Option<(u64, f64)>,
    pub invalidation_level: Option<f64>,
    /// Ordered occurrence-time/price pivots for multi-swing detectors. Absent
    /// on legacy payloads and detectors that do not publish a pivot sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivots: Option<Vec<(u64, f64)>>,
}

/// Ordered multi-swing pattern evidence without overloading the legacy
/// five-pivot REV-3DRIVE attribution contract.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StructurePatternGeometry {
    pub detector_id: String,
    pub observed_at_ms: Option<u64>,
    pub pivots: Option<Vec<(u64, f64)>>,
    pub pivot_detection_at_ms: Option<Vec<u64>>,
    pub pivot_confirmation_at_ms: Option<Vec<u64>>,
    pub invalidation_anchor_index: Option<usize>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    pub invalidated_at_ms: Option<u64>,
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmonic_geometry: Option<StructureHarmonicGeometry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StructureHarmonicGeometry {
    pub measured_ratios: std::collections::BTreeMap<String, f64>,
    pub ratio_residuals: std::collections::BTreeMap<String, f64>,
    pub completion_zone_lower: Option<f64>,
    pub completion_zone_upper: Option<f64>,
    pub completion_zone_atr: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StructureContinuationProjection {
    pub detector_id: String,
    pub result: String,
    pub direction: Option<String>,
    pub timeframe_ms: u64,
    pub availability: String,
    pub market_stream_status: String,
    pub volume_status: String,
    pub gap_count: u64,
    pub rejected_out_of_order: u64,
    pub restart_generation: u64,
    pub observed_at_ms: Option<u64>,
    #[serde(default)]
    pub boundary_level: Option<f64>,
    #[serde(default)]
    pub breakout_at_ms: Option<u64>,
    #[serde(default)]
    pub retest_at_ms: Option<u64>,
    #[serde(default)]
    pub atr_at_breakout: Option<f64>,
    #[serde(default)]
    pub retest_tolerance_atr: Option<f64>,
    #[serde(default)]
    pub expiry_at_ms: Option<u64>,
    #[serde(default)]
    pub attempt_number: Option<u8>,
    #[serde(default)]
    pub trend_swing_occurrence_at_ms: Option<[u64; 4]>,
    #[serde(default)]
    pub trend_swing_confirmation_at_ms: Option<[u64; 4]>,
    #[serde(default)]
    pub countertrend_close_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cup_geometry: Option<StructureCupGeometry>,
    #[serde(default)]
    pub opportunity_cluster_id: Option<String>,
    #[serde(default)]
    pub catalogue_id: Option<String>,
    #[serde(default)]
    pub opportunity_identity_version: Option<u16>,
    #[serde(default)]
    pub detector_version: Option<String>,
    #[serde(default)]
    pub variant_id: Option<String>,
    #[serde(default)]
    pub parameters_sha256: Option<String>,
    #[serde(default)]
    pub parameters: Option<std::collections::BTreeMap<String, f64>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StructureCupGeometry {
    /// advance origin, left rim, left bowl, inner-left, base, inner-right,
    /// right bowl, right rim, handle low, each as (occurrence time, price).
    pub pivots: Option<Vec<(u64, f64)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot_detection_at_ms: Option<Vec<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pivot_confirmation_at_ms: Option<Vec<u64>>,
    pub rim_level: Option<f64>,
    pub base_level: Option<f64>,
    pub invalidation_level: Option<f64>,
    pub target_level: Option<f64>,
    pub occurred_at_ms: Option<u64>,
    pub detected_at_ms: Option<u64>,
    pub confirmed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalidated_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expired_at_ms: Option<u64>,
    pub expiry_at_ms: Option<u64>,
}

impl SignalSnapshot {
    /// Drop all source identity claims when the checkpoint was not durably ACKed.
    pub fn withhold_structure_identity(&mut self) {
        for projection in &mut self.candle_reversals {
            if projection.terminal_disposition.is_some() {
                projection.result = "no_match".to_owned();
            }
            projection.terminal_disposition = None;
            projection.opportunity_cluster_id = None;
            projection.catalogue_id = None;
            projection.opportunity_identity_version = None;
            projection.detector_version = None;
            projection.variant_id = None;
            projection.parameters_sha256 = None;
            projection.parameters = None;
        }
        for projection in &mut self.continuations {
            projection.opportunity_cluster_id = None;
            projection.catalogue_id = None;
            projection.opportunity_identity_version = None;
            projection.detector_version = None;
            projection.variant_id = None;
            projection.parameters_sha256 = None;
            projection.parameters = None;
        }
    }
}

#[cfg(test)]
mod structure_identity_contract_tests {
    use super::*;

    #[test]
    fn legacy_projections_decode_with_unknown_identity_and_fail_closed_clears_claims() {
        let legacy: StructureReversalProjection = serde_json::from_value(serde_json::json!({
            "detector_id": "REV-SFP:v1",
            "result": "match",
            "timeframe_ms": 60000,
            "availability": "available",
            "market_stream_status": "continuous",
            "volume_status": "complete",
            "gap_count": 0,
            "rejected_out_of_order": 0,
            "restart_generation": 1
        }))
        .unwrap();
        assert!(legacy.opportunity_cluster_id.is_none());
        assert!(legacy.catalogue_id.is_none());
        assert!(legacy.opportunity_identity_version.is_none());

        let mut snapshot = SignalSnapshot {
            symbol: "BTC-USDT".into(),
            timestamp: 1,
            direction: "neutral".into(),
            score: 0.0,
            strength: 0.0,
            components: SignalComponents::default(),
            reasons: Vec::new(),
            news_attribution: None,
            stale: false,
            ranging_probability: None,
            range_lower_bound: None,
            range_upper_bound: None,
            range_location: None,
            evidence_coverage: None,
            estimated_accuracy: None,
            candle_reversals: vec![StructureReversalProjection {
                opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
                catalogue_id: Some("REV-SFP".into()),
                opportunity_identity_version: Some(1),
                ..legacy
            }],
            continuations: Vec::new(),
        };
        snapshot.withhold_structure_identity();
        assert!(
            snapshot.candle_reversals[0]
                .opportunity_cluster_id
                .is_none()
        );
        assert!(snapshot.candle_reversals[0].catalogue_id.is_none());
    }

    #[test]
    fn producer_association_requires_explicit_causal_root_and_exact_source_refs() {
        let association = StructureOpportunityAssociation {
            version: 1,
            association_schema: "producer_episode:v1".into(),
            opportunity_family: "sweep_reclaim".into(),
            created_at_ms: 100,
            episode_schema_version: 1,
            producer_opportunity: ProducerOpportunityIdentity {
                producer_namespace: "feed-x".into(),
                source_epoch: "session-7".into(),
                causal_episode_id: "episode-91".into(),
            },
            source_records: vec![
                SourceRecordIdentity {
                    producer_namespace: "feed-x".into(),
                    source_epoch: "session-7".into(),
                    record_id: "record-1".into(),
                },
                SourceRecordIdentity {
                    producer_namespace: "feed-x".into(),
                    source_epoch: "session-7".into(),
                    record_id: "record-2".into(),
                },
            ],
            occurrences: vec![
                StructureOpportunityOccurrenceRef {
                    detector_version: "REV-SFP:v1".into(),
                    detector_occurrence_id: "op1-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
                },
                StructureOpportunityOccurrenceRef {
                    detector_version: "CLASS-CUP:v1".into(),
                    detector_occurrence_id: "op1-cccccccccccccccccccccccccccccccc".into(),
                },
            ],
        };
        assert!(association.is_valid_shape());

        let mut same_occurrence = association.clone();
        same_occurrence.occurrences[1].detector_occurrence_id = same_occurrence.occurrences[0]
            .detector_occurrence_id
            .clone();
        assert!(!same_occurrence.is_valid_shape());

        let mut ambiguous_sources = association.clone();
        ambiguous_sources.source_records[1] = ambiguous_sources.source_records[0].clone();
        assert!(!ambiguous_sources.is_valid_shape());

        let mut missing_source_identity = association.clone();
        missing_source_identity
            .producer_opportunity
            .causal_episode_id
            .clear();
        assert!(!missing_source_identity.is_valid_shape());

        let mut missing_source_identity = association.clone();
        missing_source_identity.source_records.clear();
        assert!(!missing_source_identity.is_valid_shape());

        let mut unbounded_sources = association.clone();
        unbounded_sources.source_records = (0..=LIVE_BAR_SOURCE_RECORD_LIMIT)
            .map(|index| SourceRecordIdentity {
                producer_namespace: "feed-x".into(),
                source_epoch: "session-7".into(),
                record_id: format!("record-{index}"),
            })
            .collect();
        assert!(!unbounded_sources.is_valid_shape());

        let same_root_other_projection = StructureOpportunityAssociation {
            occurrences: vec![
                StructureOpportunityOccurrenceRef {
                    detector_version: "REV-SFP:v1".into(),
                    detector_occurrence_id: "op1-dddddddddddddddddddddddddddddddd".into(),
                },
                StructureOpportunityOccurrenceRef {
                    detector_version: "CLASS-CUP:v1".into(),
                    detector_occurrence_id: "op1-eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".into(),
                },
            ],
            ..association.clone()
        };
        assert!(association.same_causal_opportunity(&same_root_other_projection));
        assert_ne!(
            association.occurrences[0].detector_occurrence_id,
            same_root_other_projection.occurrences[0].detector_occurrence_id
        );

        // Overlapping source records do not associate distinct producer episodes.
        let mut distinct_root = same_root_other_projection;
        distinct_root.producer_opportunity.causal_episode_id = "episode-92".into();
        assert!(!association.same_causal_opportunity(&distinct_root));
        assert_eq!(association.source_records, distinct_root.source_records);

        let mut incompatible_family = association.clone();
        incompatible_family.opportunity_family = "different_family".into();
        assert!(!association.same_causal_opportunity(&incompatible_family));

        let encoded = serde_json::to_vec(&association).unwrap();
        let decoded: StructureOpportunityAssociation = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(association, decoded);
        assert_eq!(
            association.producer_opportunity.canonical_root_id(),
            decoded.producer_opportunity.canonical_root_id()
        );

        let mut first = mint_structure_occurrence_identity("REV-SFP:v1").unwrap();
        let mut second = mint_structure_occurrence_identity("CLASS-CUP:v1").unwrap();
        let mut explicit = association.clone();
        explicit.occurrences[0].detector_occurrence_id = first.detector_occurrence_id.clone();
        explicit.occurrences[1].detector_occurrence_id = second.detector_occurrence_id.clone();
        let projected = explicit
            .apply_to_occurrences(&[first.clone(), second.clone()])
            .expect("exact active producer references associate");
        first = projected[0].clone();
        second = projected[1].clone();
        assert_eq!(first.opportunity_cluster_id, second.opportunity_cluster_id);
        assert_ne!(first.detector_occurrence_id, second.detector_occurrence_id);
        assert_eq!(
            first.producer_opportunity,
            Some(explicit.producer_opportunity.clone())
        );
        assert_eq!(first.source_records, Some(explicit.source_records.clone()));
        let identity_checkpoint = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".into(),
            watermark: 2,
            closed_bar_epoch: Some(1),
            closed_bar_cursor: Some(1),
            occurrences: projected,
        };
        assert!(valid_structure_identity_checkpoint(&identity_checkpoint));
        let restored: StructureIdentityCheckpoint =
            serde_json::from_slice(&serde_json::to_vec(&identity_checkpoint).unwrap()).unwrap();
        assert_eq!(identity_checkpoint, restored);
        assert_eq!(
            explicit.apply_to_occurrences(&[]).unwrap_err(),
            CanonicalOpportunityDisposition::MissingProducerAssociation
        );

        let mut ambiguous_active = vec![first.clone(), second.clone()];
        ambiguous_active.push(first);
        assert_eq!(
            explicit
                .apply_to_occurrences(&ambiguous_active)
                .unwrap_err(),
            CanonicalOpportunityDisposition::AmbiguousProducerAssociation
        );

        let mut engine = SignalEngine::default();
        let first_active = mint_structure_occurrence_identity("REV-SFP:v1").unwrap();
        let second_active = mint_structure_occurrence_identity("CLASS-CUP:v1").unwrap();
        let mut engine_association = explicit.clone();
        engine_association.occurrences[0].detector_occurrence_id =
            first_active.detector_occurrence_id.clone();
        engine_association.occurrences[1].detector_occurrence_id =
            second_active.detector_occurrence_id.clone();
        engine
            .structure_occurrence_identities
            .insert(first_active.detector_version.clone(), first_active);
        engine
            .structure_occurrence_identities
            .insert(second_active.detector_version.clone(), second_active);
        engine.structure_closed_bar_epoch = Some(1);
        engine.structure_closed_bar_cursor = Some(1);
        assert_eq!(
            engine.apply_structure_opportunity_association(&engine_association),
            CanonicalOpportunityDisposition::Associated
        );
        let persisted = engine.structure_identity_checkpoint("BTC-USDT");
        assert!(valid_structure_identity_checkpoint(&persisted));
        assert_eq!(
            persisted.occurrences[0].opportunity_cluster_id,
            persisted.occurrences[1].opportunity_cluster_id
        );
        assert_eq!(
            engine.apply_structure_opportunity_association(&engine_association),
            CanonicalOpportunityDisposition::Associated,
            "duplicate delivery of the exact producer association is idempotent"
        );
        assert_eq!(engine.structure_identity_checkpoint("BTC-USDT"), persisted);
        let mut conflicting = engine_association.clone();
        conflicting.opportunity_family = "conflicting_family".into();
        assert_eq!(
            engine.apply_structure_opportunity_association(&conflicting),
            CanonicalOpportunityDisposition::AmbiguousProducerAssociation
        );
        assert_eq!(engine.structure_identity_checkpoint("BTC-USDT"), persisted);
    }
}

impl SignalSnapshot {
    pub fn refresh_raw_strength(&mut self) {
        if let Some(coverage) = self
            .evidence_coverage
            .filter(|coverage| coverage.is_finite() && (0.0..=1.0).contains(coverage))
        {
            self.strength = (self.score.abs() * coverage).clamp(0.0, 1.0);
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WindowedSignalValue {
    pub window_seconds: u16,
    pub value: Option<f64>,
    #[serde(default)]
    pub sample_count: u16,
    #[serde(default)]
    pub span_ms: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DepthSignalValue {
    pub depth_levels: u8,
    pub value: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AbsorptionPressureValue {
    pub window_seconds: u16,
    pub replenishment_window_ms: u32,
    pub touch_tolerance_bps: f64,
    pub value: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SignalComponents {
    pub trend_1m_percent: Option<f64>,
    pub momentum_10s_percent: Option<f64>,
    pub trade_flow_imbalance: Option<f64>,
    pub book_imbalance: Option<f64>,
    pub volatility_1m_percent: Option<f64>,
    #[serde(default)]
    pub trend_5m_percent: Option<f64>,
    #[serde(default)]
    pub trend_5m_volatility_units: Option<f64>,
    #[serde(default)]
    pub mispricing_vs_vwap_bps: Option<f64>,
    #[serde(default)]
    pub pressure_without_price_move: Option<f64>,
    #[serde(default)]
    pub aggressor_cost_bps: Option<f64>,
    /// Feature values at supported live-strategy lookbacks; window is in seconds.
    #[serde(default)]
    pub momentum_by_window: Vec<WindowedSignalValue>,
    #[serde(default)]
    pub trend_volatility_units_by_window: Vec<WindowedSignalValue>,
    #[serde(default)]
    pub trade_flow_by_window: Vec<WindowedSignalValue>,
    /// Bid/ask size imbalance using the first N displayed book levels.
    #[serde(default)]
    pub book_imbalance_by_depth: Vec<DepthSignalValue>,
    #[serde(default)]
    pub vwap_dislocation_by_window: Vec<WindowedSignalValue>,
    #[serde(default)]
    pub absorption_pressure_by_window: Vec<AbsorptionPressureValue>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalOutcome {
    pub record_type: String,
    pub symbol: String,
    pub signal_timestamp: u64,
    #[serde(default)]
    pub evaluated_timestamp: u64,
    pub horizon_seconds: u64,
    pub return_percent: f64,
    pub direction_match: bool,
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub strength: f64,
    #[serde(default)]
    pub net_return_percent: Option<f64>,
    #[serde(default)]
    pub execution_cost_percent: Option<f64>,
    #[serde(default)]
    pub trend_5m_volatility_units: Option<f64>,
    #[serde(default)]
    pub trend_5m_direction_match: Option<bool>,
    #[serde(default)]
    pub trend_5m_net_return_percent: Option<f64>,
    #[serde(default)]
    pub features: Option<[f64; 4]>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalResearchFeatures {
    pub symbol: String,
    pub timestamp: u64,
    pub spread_bps: Option<f64>,
    pub microprice_offset_bps: Option<f64>,
    pub bid_notional_10bps: Option<f64>,
    pub ask_notional_10bps: Option<f64>,
    pub depth_imbalance_10bps: Option<f64>,
    pub depth_imbalance_change_1s: Option<f64>,
    pub depth_imbalance_change_5s: Option<f64>,
    pub trade_flow_5s: Option<f64>,
    pub trade_flow_15s: Option<f64>,
    pub trade_flow_60s: Option<f64>,
    pub trade_flow_acceleration: Option<f64>,
    pub signed_trade_notional_5s: Option<f64>,
    pub signed_trade_notional_15s: Option<f64>,
    pub trade_count_5s: u64,
    pub trade_count_60s: u64,
    pub average_trade_notional_5s: Option<f64>,
    pub price_response_bps_per_1000usd_5s: Option<f64>,
    pub btc_return_1m_percent: Option<f64>,
    pub btc_return_5m_percent: Option<f64>,
    pub eth_return_1m_percent: Option<f64>,
    pub eth_return_5m_percent: Option<f64>,
    /// At most one current stage observation per implemented setup detector.
    /// Repeated `setup_id` values in later samples are stage observations, not
    /// distinct setup events. Omitted when no setup is currently detected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub setup_candidates: Vec<ResearchSetupCandidate>,
}

/// Read-only market-structure candidate included in the existing bounded
/// research feature stream. It is deliberately not a StrategySignal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchSetupCandidate {
    pub setup_id: String,
    pub setup_type: String,
    pub version: String,
    pub symbol: String,
    pub direction: String,
    pub interval_seconds: u16,
    pub decision_bar_timestamp_ms: u64,
    pub stage: String,
    /// Current SignalBar has no durable source-record identity. Keep this
    /// absent rather than implying complete lineage.
    pub source_record_ids: Option<Vec<String>>,
    pub source_coverage: String,
    pub details: ResearchSetupDetails,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResearchSetupDetails {
    SweepReclaim(SetupCandidate),
    CompressionBreakout(CompressionBreakoutCandidate),
    ImpulsePullback(ImpulsePullbackCandidate),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExternalMarketFeatures {
    pub underlying: String,
    pub timestamp: u64,
    pub swap_instrument: String,
    pub funding_rate: Option<f64>,
    pub next_funding_rate: Option<f64>,
    pub open_interest_contracts: Option<f64>,
    pub open_interest_currency: Option<f64>,
    pub open_interest_change_percent: Option<f64>,
    pub mark_price: Option<f64>,
    pub index_price: Option<f64>,
    pub perp_basis_bps: Option<f64>,
    pub options_atm_iv: Option<f64>,
    pub options_25d_skew: Option<f64>,
    pub options_expiry_timestamp: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalBookSnapshot {
    pub symbol: String,
    pub timestamp: u64,
    pub bid_levels: Vec<(f64, f64)>,
    pub ask_levels: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignalEvaluation {
    pub symbol: String,
    pub signal_timestamp: u64,
    pub evaluated_timestamp: u64,
    pub horizon_seconds: u64,
    pub signal_direction: String,
    pub signal_score: f64,
    pub ranging_probability: Option<f64>,
    pub reference_entry_price: f64,
    pub reference_exit_price: f64,
    pub entry_bid: Option<f64>,
    pub entry_ask: Option<f64>,
    pub entry_quote_timestamp: Option<u64>,
    pub exit_bid: Option<f64>,
    pub exit_ask: Option<f64>,
    pub exit_quote_timestamp: Option<u64>,
    pub taker_fee_rate: f64,
    pub long_gross_percent: f64,
    pub short_gross_percent: f64,
    pub long_net_percent: Option<f64>,
    pub short_net_percent: Option<f64>,
    pub path_high: f64,
    pub path_high_timestamp: u64,
    pub path_low: f64,
    pub path_low_timestamp: u64,
    /// Directional time to positive net after spread and configured taker fees.
    #[serde(default)]
    pub long_time_to_positive_net_seconds: Option<u64>,
    #[serde(default)]
    pub short_time_to_positive_net_seconds: Option<u64>,
    /// Streaming, executable-side Scout path summary. Missing on legacy rows.
    #[serde(default)]
    pub scout_path_evidence: Option<ScoutPathEvidence>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScoutPathEvidence {
    pub schema_version: u16,
    pub source: String,
    /// Describes the sampling rule without implying a feed-side symbol SLA.
    #[serde(default)]
    pub completeness_basis: String,
    /// False until FeedHandlers publishes an explicit per-symbol freshness contract.
    #[serde(default)]
    pub per_symbol_freshness_guaranteed: bool,
    pub observation_only: bool,
    pub direction: String,
    pub executable_side: String,
    pub entry_quote_timestamp: Option<u64>,
    pub first_source_event_timestamp: Option<u64>,
    pub last_source_event_timestamp: Option<u64>,
    pub evaluated_timestamp: u64,
    pub source_freshness_ms: Option<u64>,
    pub sample_count: u64,
    pub maximum_gap_ms: u64,
    pub source_timestamps_monotonic: bool,
    pub maximum_favorable_excursion_percent: Option<f64>,
    pub maximum_adverse_excursion_percent: Option<f64>,
    #[serde(default)]
    pub compact_learning_evidence: Option<serde_json::Value>,
    pub complete: bool,
    pub completeness_reason: String,
}

/// A bounded, executable-side book observation captured for an active Scout.
/// Sequence is monotonic within a path; epoch changes whenever Insights starts.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScoutPathSample {
    pub decision_id: String,
    pub symbol: String,
    pub path_epoch: u64,
    pub sequence: u64,
    pub timestamp: u64,
    pub bid: f64,
    pub ask: f64,
    pub freshness_ms: u64,
    pub gap_ms: u64,
    pub first_source_timestamp: Option<u64>,
    pub maximum_gap_ms: u64,
    pub source_timestamps_monotonic: bool,
    pub maximum_favorable_excursion_percent: Option<f64>,
    pub maximum_adverse_excursion_percent: Option<f64>,
    pub sample_count: u64,
    pub capture_complete: bool,
}

// Retained only to decode historical kind-6 records. New evaluations never
// generate or persist quote paths.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CounterfactualQuoteSample {
    pub timestamp: u64,
    pub bid_execution_price: Option<f64>,
    pub ask_execution_price: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CounterfactualQuotePath {
    pub symbol: String,
    pub signal_timestamp: u64,
    pub horizon_seconds: u64,
    pub samples: Vec<CounterfactualQuoteSample>,
}

#[derive(Clone, Debug)]
pub struct CompletedSignalOutcome {
    pub legacy: SignalOutcome,
    pub evaluation: SignalEvaluation,
    pub scout_id: Option<String>,
    pub strategy: Option<String>,
    pub scout_exit_reason: Option<&'static str>,
    pub scout_observation_only: bool,
}
