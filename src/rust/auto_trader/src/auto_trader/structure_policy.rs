const MAX_STRUCTURE_POLICY_AGE_MS: u64 = 24 * 60 * 60 * 1_000;
const MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS: u64 = 5 * 60 * 1_000;

fn structure_policy_key(policy: &strategy::LearnedStructurePolicy) -> String {
    format!("{}:v{}", policy.policy_id, policy.policy_version)
}

fn valid_structure_policy(policy: &strategy::LearnedStructurePolicy, now_ms: u64) -> bool {
    let age_valid = policy.as_of_ms <= now_ms.saturating_add(MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS)
        && now_ms.saturating_sub(policy.as_of_ms) <= MAX_STRUCTURE_POLICY_AGE_MS;
    age_valid
        && strategy::is_autotrader_symbol_allowed(&policy.symbol)
        && Strategy::from_name(&policy.strategy).is_some_and(|kind| !kind.is_legacy_composite())
        && matches!(
            policy.identity.catalogue_id.as_str(),
            "REV-SFP"
                | "REV-123"
                | "CLASS-RECTANGLE"
                | "CLASS-ASCENDING-TRIANGLE"
                | "CLASS-DESCENDING-TRIANGLE"
                | "CLASS-SYMMETRIC-TRIANGLE"
                | "CLASS-RISING-WEDGE"
                | "CLASS-FALLING-WEDGE"
        )
        && policy_identity_action_supported(policy)
        && policy.is_publishable()
}

fn policy_identity_action_supported(policy: &strategy::LearnedStructurePolicy) -> bool {
    let Some(action) = policy.action.as_ref() else {
        return false;
    };
    match policy.identity.catalogue_id.as_str() {
        "REV-SFP" => {
            policy.identity.detector_id == "REV-SFP:v1"
                && policy.identity.detector_version == "REV-SFP:v1"
                && action.stop_anchor == "sweep_extreme_plus_atr_buffer"
                && action.target_anchor == "confirmed_opposing_swing"
                && (0.05..=1.0).contains(&action.stop_buffer_atr)
        }
        "REV-123" => {
            policy.identity.detector_id == "REV-123:v1"
                && policy.identity.detector_version == "REV-123:v1"
                && policy.identity.variant_id == "default"
                && action.stop_anchor == "point1_invalidation"
                && action.stop_buffer_atr == 0.0
                && action.target_anchor == "confirmed_opposing_swing"
        }
        "CLASS-RECTANGLE" => {
            policy.identity.detector_id == "CLASS-RECTANGLE:v1"
                && policy.identity.detector_version == "CLASS-RECTANGLE:v1"
                && policy.identity.variant_id == "default"
                && policy.identity.has_verified_parameters()
                && action.entry_timing == "confirmation_close"
                && action.entry_buffer_atr.is_none_or(|buffer| buffer == 0.0)
                && action.stop_anchor == "pattern_invalidation"
                && action.stop_buffer_atr == 0.0
                && action.target_anchor == "pattern_target"
                && action
                    .pattern_boundary
                    .as_ref()
                    .is_some_and(|selector| selector.is_valid())
                && action.trailing_activation_percent.is_none()
                && action.trailing_distance_percent.is_none()
        }
        "CLASS-ASCENDING-TRIANGLE"
        | "CLASS-DESCENDING-TRIANGLE"
        | "CLASS-SYMMETRIC-TRIANGLE"
        | "CLASS-RISING-WEDGE"
        | "CLASS-FALLING-WEDGE" => {
            let expected_detector = format!("{}:v1", policy.identity.catalogue_id);
            policy.identity.detector_id == expected_detector
                && policy.identity.detector_version == expected_detector
                && policy.identity.variant_id == "default"
                && policy.identity.has_verified_parameters()
                && action.entry_timing == "confirmation_close"
                && action.entry_buffer_atr.is_none_or(|buffer| buffer == 0.0)
                && action.stop_anchor == "pattern_invalidation"
                && action.stop_buffer_atr == 0.0
                && action.target_anchor == "pattern_target"
                && action.pattern_boundary.as_ref().is_some_and(|selector| {
                    selector.pattern_id == policy.identity.catalogue_id && selector.is_valid()
                })
                && action.matches_identity(&policy.identity)
                && action.trailing_activation_percent.is_none()
                && action.trailing_distance_percent.is_none()
        }
        _ => false,
    }
}

/// Rehydrates a decision-time absolute reversal anchor only from provenance
/// written after exact stored-policy validation. The lifecycle reference and
/// source geometry must still agree with the recorded selected anchor.
fn validated_rev_sfp_policy_anchor(position: &TraderPosition, kind: &str) -> Option<f64> {
    let provenance = position.exit_parameter_provenance.as_ref()?;
    let application = provenance.get("structure_policy_application")?;
    let catalogue_id = application["catalogue_id"].as_str()?;
    if application["status"].as_str() != Some("applied")
        || !matches!(catalogue_id, "REV-SFP" | "REV-123")
    {
        return None;
    }
    let reference = serde_json::from_value::<strategy::StructurePolicyReference>(
        application["policy_reference"].clone(),
    )
    .ok()?;
    let lifecycle = position.lifecycle_identity.as_ref()?;
    if lifecycle.structure_policy_reference.as_ref() != Some(&reference)
        || lifecycle.profile_id.as_deref() != provenance["profile_id"].as_str()
        || lifecycle.profile_version != provenance["profile_version"].as_u64()
    {
        return None;
    }
    let attribution = lifecycle.structure_attribution.as_ref()?;
    if attribution.catalogue_id != catalogue_id
        || attribution.detector_id != application["detector_id"].as_str()?
        || attribution.detector_version != application["detector_version"].as_str()?
        || attribution.variant_id != application["variant_id"].as_str()?
        || attribution.parameters_sha256 != application["parameters_sha256"].as_str()?
        || attribution.opportunity_cluster_id != application["opportunity_cluster_id"].as_str()?
    {
        return None;
    }
    let context = attribution.context.as_ref()?;
    if catalogue_id == "REV-123"
        && application["source_structure_geometry"]
            != serde_json::to_value(context.structure_geometry.as_ref()).ok()?
    {
        return None;
    }
    let source_key = match (catalogue_id, kind) {
        ("REV-SFP", "stop_loss" | "take_profit") => "validated_rev_sfp_structure_policy",
        ("REV-123", "stop_loss" | "take_profit") => "validated_rev_123_structure_policy",
        _ => return None,
    };
    if provenance[kind]["source"].as_str() != Some(source_key) {
        return None;
    }
    let anchor = provenance[kind]["absolute_anchor_price"].as_f64()?;
    if !anchor.is_finite() || anchor <= 0.0 {
        return None;
    }
    let expected = match kind {
        "stop_loss" if catalogue_id == "REV-123" => {
            let geometry = context.structure_geometry.as_ref()?;
            let (Some((t1, p1)), Some((t2, _)), Some((t3, _)), Some(invalidation)) = (
                geometry.point1,
                geometry.point2,
                geometry.point3,
                geometry.invalidation_level,
            ) else {
                return None;
            };
            if !(t1 < t2 && t2 < t3)
                || (p1 - invalidation).abs()
                    > f64::EPSILON * p1.abs().max(invalidation.abs()).max(1.0) * 8.0
                || application["stop_anchor"].as_str() != Some("point1_invalidation")
                || application["stop_buffer_atr"].as_f64() != Some(0.0)
            {
                return None;
            }
            match (position.quantity > 0.0, context.direction.as_deref()) {
                (true, Some("bullish")) if invalidation < context.level? => invalidation,
                (false, Some("bearish")) if invalidation > context.level? => invalidation,
                _ => return None,
            }
        }
        "stop_loss" => {
            let sweep = context.sweep_extreme?;
            let atr = context.atr_at_sweep?;
            let buffer = application["stop_buffer_atr"].as_f64()?;
            match (position.quantity > 0.0, context.direction.as_deref()) {
                (true, Some("bullish")) => sweep - buffer * atr,
                (false, Some("bearish")) => sweep + buffer * atr,
                _ => return None,
            }
        }
        "take_profit" => {
            let target = context.target_level?;
            let level = context.level?;
            match (position.quantity > 0.0, context.direction.as_deref()) {
                (true, Some("bullish")) if target > level => target,
                (false, Some("bearish")) if target < level => target,
                _ => return None,
            }
        }
        _ => unreachable!(),
    };
    (expected.is_finite()
        && (expected - anchor).abs() <= f64::EPSILON * expected.abs().max(1.0) * 8.0)
        .then_some(anchor)
}

fn apply_structure_policies(
    policies: Vec<strategy::LearnedStructurePolicy>,
    now_ms: u64,
) -> BTreeMap<String, strategy::LearnedStructurePolicy> {
    let mut accepted = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for policy in policies {
        if !valid_structure_policy(&policy, now_ms) {
            continue;
        }
        let key = structure_policy_key(&policy);
        if conflicts.contains(&key) {
            continue;
        }
        match accepted.get(&key) {
            Some(existing) if existing != &policy => {
                accepted.remove(&key);
                conflicts.insert(key);
            }
            Some(_) => {}
            None => {
                accepted.insert(key, policy);
            }
        }
    }
    accepted
}

/// Isolated test-only policy intake. Production snapshot intake never calls
/// this function and the shared policy DTO remains non-publishable.
#[cfg(test)]
pub(super) fn apply_test_only_structure_policies(
    policies: Vec<strategy::LearnedStructurePolicy>,
    now_ms: u64,
    expected_token: &str,
) -> BTreeMap<String, strategy::LearnedStructurePolicy> {
    let mut accepted = BTreeMap::new();
    let mut conflicts = BTreeSet::new();
    for policy in policies {
        if !valid_test_only_structure_policy(&policy, now_ms, expected_token) {
            continue;
        }
        let key = structure_policy_key(&policy);
        if conflicts.contains(&key) {
            continue;
        }
        match accepted.get(&key) {
            Some(existing) if existing != &policy => {
                accepted.remove(&key);
                conflicts.insert(key);
            }
            Some(_) => {}
            None => {
                accepted.insert(key, policy);
            }
        }
    }
    accepted
}

#[cfg(test)]
pub(super) fn valid_test_only_structure_policy(
    policy: &strategy::LearnedStructurePolicy,
    now_ms: u64,
    expected_token: &str,
) -> bool {
    let age_valid = policy.as_of_ms <= now_ms.saturating_add(MAX_STRUCTURE_POLICY_CLOCK_SKEW_MS)
        && now_ms.saturating_sub(policy.as_of_ms) <= MAX_STRUCTURE_POLICY_AGE_MS;
    age_valid
        && policy.synthetic_evidence
        && policy.test_only_token.as_deref() == Some(expected_token)
        && strategy::is_autotrader_symbol_allowed(&policy.symbol)
        && Strategy::from_name(&policy.strategy).is_some_and(|kind| !kind.is_legacy_composite())
        && matches!(
            policy.identity.catalogue_id.as_str(),
            "REV-SFP"
                | "REV-123"
                | "CLASS-RECTANGLE"
                | "CLASS-ASCENDING-TRIANGLE"
                | "CLASS-DESCENDING-TRIANGLE"
                | "CLASS-SYMMETRIC-TRIANGLE"
                | "CLASS-RISING-WEDGE"
                | "CLASS-FALLING-WEDGE"
        )
        && policy_identity_action_supported(policy)
        && policy.has_valid_contract()
}

#[cfg(test)]
mod structure_policy_tests {
    use super::*;

    #[test]
    fn unpublishable_structure_action_never_enters_active_policy_store() {
        let policy = strategy::LearnedStructurePolicy {
            policy_id: "unqualified-rev-sfp".into(),
            policy_version: 1,
            policy_hash: "".into(),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "profile-btc-v4".into(),
            profile_version: 4,
            direction: Some("bullish".into()),
            market_regime: Some("range".into()),
            timeframe: Some("60000ms".into()),
            horizon_seconds: Some(60),
            identity: strategy::StructurePolicyIdentity {
                schema_version: strategy::StructurePolicyIdentity::SCHEMA_VERSION.into(),
                catalogue_id: "REV-SFP".into(),
                detector_id: "REV-SFP:v1".into(),
                detector_version: "REV-SFP:v1".into(),
                variant_id: "reclaim-close".into(),
                parameters_sha256:
                    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
                parameters: None,
                context: None,
            },
            action: None,
            action_sha256: None,
            source_evidence_run_id: None,
            source_certificate_id: String::new(),
            source_certificate_hash: String::new(),
            synthetic_evidence: false,
            test_only_token: None,
            source_event_ids: Vec::new(),
            publication_eligible: true,
            blockers: Vec::new(),
            as_of_ms: 20,
        };
        assert!(apply_structure_policies(vec![policy], 20).is_empty());
    }

    #[test]
    fn rejected_or_unattributed_positions_cannot_rehydrate_structural_anchors() {
        let mut position = TraderPosition::default();
        position.exit_parameter_provenance = Some(serde_json::json!({
            "stop_loss": {
                "source":"validated_rev_sfp_structure_policy",
                "absolute_anchor_price":99.0
            },
            "take_profit": {
                "source":"validated_rev_sfp_structure_policy",
                "absolute_anchor_price":105.0
            },
            "structure_policy_application": {
                "schema_version":1,
                "status":"rejected_not_selected",
                "catalogue_id":"REV-SFP"
            }
        }));
        assert!(validated_rev_sfp_policy_anchor(&position, "stop_loss").is_none());
        assert!(validated_rev_sfp_policy_anchor(&position, "take_profit").is_none());
        position.exit_parameter_provenance.as_mut().unwrap()["structure_policy_application"]["status"] =
            serde_json::json!("applied");
        assert!(validated_rev_sfp_policy_anchor(&position, "stop_loss").is_none());
        assert!(validated_rev_sfp_policy_anchor(&position, "take_profit").is_none());
    }
}
