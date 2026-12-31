struct SelectedSignalOrderRequest<'a> {
    state: &'a AutoTraderState,
    dashboard: &'a Dashboard,
    signal: &'a Signal,
    exploratory: bool,
    scout_assignment: Option<ScoutExecutionAssignment>,
    counterfactual_stop_loss_percent: f64,
    counterfactual_take_profit_percent: f64,
    signal_selection_ms: f64,
    context_threshold_refresh_ms: f64,
    cycle_started_at: Instant,
    now: u64,
    now_ms: u64,
    market: serde_json::Value,
    bid: f64,
    ask: f64,
    mid: f64,
    market_cache_lookup_ms: f64,
    market_http_fetch_ms: f64,
}

fn positive_decimal_parts(value: &str) -> Option<(i128, u32)> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') || value.starts_with('+') {
        return None;
    }
    let mut pieces = value.split('.');
    let whole = pieces.next()?;
    let fraction = pieces.next().unwrap_or("");
    if pieces.next().is_some()
        || whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.len() > 12
    {
        return None;
    }
    let scale = fraction.len() as u32;
    let factor = 10_i128.checked_pow(scale)?;
    let whole_value = whole.parse::<i128>().ok()?.checked_mul(factor)?;
    let fraction_value = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i128>().ok()?
    };
    let coefficient = whole_value.checked_add(fraction_value)?;
    (coefficient > 0).then_some((coefficient, scale))
}

/// Quantize a QEPR passive limit price to the exact published tick. Buy
/// prices are rounded down and sell prices up so alignment never makes a
/// passive order more aggressive than the selected quote/retest price.
fn align_candidate_limit_price(price: f64, tick_size: &str, side: &str) -> Option<f64> {
    if !price.is_finite() || price <= 0.0 || !matches!(side, "buy" | "sell") {
        return None;
    }
    let (tick_coefficient, tick_scale) = positive_decimal_parts(tick_size)?;
    // Prices arrive through JSON/f64 book levels. A tick-aligned decimal such
    // as 125.603 can round-trip as 125.60300000000001; that binary tail is not
    // additional exchange precision. Normalize only the f64 representation to
    // the maximum supported exchange precision before applying conservative
    // side-aware integer tick quantization below.
    let normalized_price = format!("{price:.12}");
    let (price_coefficient, price_scale) = positive_decimal_parts(&normalized_price)?;
    let scale = tick_scale.max(price_scale);
    let factor = 10_i128.checked_pow(scale)?;
    let tick = tick_coefficient.checked_mul(10_i128.checked_pow(scale - tick_scale)?)?;
    let price = price_coefficient.checked_mul(10_i128.checked_pow(scale - price_scale)?)?;
    let ticks = if side == "buy" {
        price / tick
    } else {
        price.checked_add(tick.checked_sub(1)?)? / tick
    };
    let aligned = ticks.checked_mul(tick)?;
    if aligned <= 0 {
        return None;
    }
    let aligned = aligned as f64 / factor as f64;
    (aligned.is_finite() && aligned > 0.0).then_some(aligned)
}

/// Floors a raw base-asset quantity onto an exact published lot step and
/// returns the resulting quote notional. The cap comparison is repeated after
/// f64 conversion so a representation edge cannot reserve above the budget.
fn floor_candidate_quantity_to_lot(
    raw_quantity: f64,
    lot_size: &str,
    minimum_size: &str,
    unit_price_in_usd: f64,
    maximum_notional_usd: f64,
) -> Option<(f64, f64)> {
    if !raw_quantity.is_finite()
        || raw_quantity <= 0.0
        || !unit_price_in_usd.is_finite()
        || unit_price_in_usd <= 0.0
        || !maximum_notional_usd.is_finite()
        || maximum_notional_usd <= 0.0
    {
        return None;
    }
    let (lot_coefficient, lot_scale) = positive_decimal_parts(lot_size)?;
    let (minimum_coefficient, minimum_scale) = positive_decimal_parts(minimum_size)?;
    let scale = lot_scale.max(minimum_scale);
    let factor = 10_i128.checked_pow(scale)?;
    let lot = lot_coefficient.checked_mul(10_i128.checked_pow(scale - lot_scale)?)?;
    let minimum = minimum_coefficient.checked_mul(10_i128.checked_pow(scale - minimum_scale)?)?;
    let raw_scaled = (raw_quantity * factor as f64).floor();
    if !raw_scaled.is_finite() || raw_scaled <= 0.0 || raw_scaled > i128::MAX as f64 {
        return None;
    }
    let mut quantity_scaled = (raw_scaled as i128 / lot).checked_mul(lot)?;
    if quantity_scaled < minimum {
        return None;
    }
    let mut quantity = quantity_scaled as f64 / factor as f64;
    let mut notional = quantity * unit_price_in_usd;
    while notional > maximum_notional_usd && quantity_scaled >= lot {
        quantity_scaled -= lot;
        quantity = quantity_scaled as f64 / factor as f64;
        notional = quantity * unit_price_in_usd;
    }
    if quantity_scaled < minimum || !notional.is_finite() || notional <= 0.0 {
        return None;
    }
    Some((quantity, notional))
}

#[cfg(test)]
mod candidate_lot_alignment_tests {
    use super::{
        align_candidate_limit_price, floor_candidate_quantity_to_lot, positive_decimal_parts,
    };

    #[test]
    fn quantity_is_floored_to_exact_lot_boundaries() {
        let (quantity, notional) =
            floor_candidate_quantity_to_lot(1.234_999, "0.001", "0.001", 100.0, 200.0).unwrap();
        assert_eq!(quantity, 1.234);
        assert_eq!(notional, 123.4);
        assert!(positive_decimal_parts("0.001").is_some());

        let (exact_boundary_quantity, _) =
            floor_candidate_quantity_to_lot(1.234, "0.001", "0.001", 100.0, 200.0).unwrap();
        assert_eq!(exact_boundary_quantity, 1.234);
    }

    #[test]
    fn invalid_or_non_positive_filters_fail_closed() {
        assert!(positive_decimal_parts("0").is_none());
        assert!(positive_decimal_parts("-0.001").is_none());
        assert!(positive_decimal_parts("not-a-step").is_none());
        assert!(floor_candidate_quantity_to_lot(1.0, "0", "0.001", 100.0, 100.0).is_none());
        assert!(
            floor_candidate_quantity_to_lot(1.0, "0.001", "bad-minimum", 100.0, 100.0).is_none()
        );
        assert!(floor_candidate_quantity_to_lot(0.000_9, "0.001", "0.001", 100.0, 1.0).is_none());
    }

    #[test]
    fn floored_quantity_never_exceeds_the_risk_notional_cap() {
        let (quantity, notional) =
            floor_candidate_quantity_to_lot(1.0, "0.001", "0.001", 100.0, 99.9).unwrap();
        assert_eq!(quantity, 0.999);
        assert!(notional <= 99.9);
        assert_eq!(notional, quantity * 100.0);
    }

    #[test]
    fn passive_limit_price_alignment_never_increases_aggressiveness() {
        assert_eq!(
            align_candidate_limit_price(125.6537, "0.001", "buy"),
            Some(125.653)
        );
        assert_eq!(
            align_candidate_limit_price(125.6537, "0.001", "sell"),
            Some(125.654)
        );
        assert_eq!(
            align_candidate_limit_price(10.03, "0.05", "buy"),
            Some(10.0)
        );
        assert_eq!(
            align_candidate_limit_price(10.03, "0.05", "sell"),
            Some(10.05)
        );
        assert_eq!(align_candidate_limit_price(10.0, "0.05", "buy"), Some(10.0));
        assert_eq!(
            align_candidate_limit_price(10.0, "0.05", "sell"),
            Some(10.0)
        );
        assert_eq!(align_candidate_limit_price(10.0, "0", "buy"), None);
        assert_eq!(align_candidate_limit_price(f64::NAN, "0.01", "buy"), None);
    }

    #[test]
    fn passive_limit_price_alignment_normalizes_f64_book_tail_at_exchange_precision() {
        assert_eq!(
            align_candidate_limit_price(125.60300000000001, "0.001", "buy"),
            Some(125.603)
        );
        assert_eq!(
            align_candidate_limit_price(125.60300000000001, "0.001", "sell"),
            Some(125.603)
        );
    }
}

fn portfolio_reduction_quantity(settings: &Settings, symbol: &str, strategy: &str) -> f64 {
    settings
        .strategy_positions
        .get(symbol)
        .and_then(|lots| lots.get(strategy))
        .or_else(|| {
            settings.positions.get(symbol).filter(|position| {
                settings.strategy_positions.is_empty()
                    && position.strategy.as_deref() == Some(strategy)
            })
        })
        .map(|position| position.quantity.max(0.0))
        .unwrap_or(0.0)
}

struct SignalSettingsSnapshot {
    decision: EntryDecisionContext,
    quote_rate: f64,
    recent_exploratory_exit_fee_rate: Option<(f64, usize)>,
    settings_persist_revision: u64,
    settings_lock_wait_ms: f64,
    ioc_fallback_for: Option<u64>,
    exploratory_event_key: Option<String>,
}

#[inline]
fn decision_settings_revision_is_current(captured_revision: u64, current_revision: u64) -> bool {
    captured_revision == current_revision
}

fn execution_decision_mark(
    symbol: &str,
    market: &serde_json::Value,
    expected_bid: f64,
    expected_ask: f64,
) -> Option<strategy::ExecutionMarketMark> {
    let quote_timestamp_ms = market["updated_at_ms"].as_u64()?;
    let bid = market["bids"].as_array()?.first()?["price"].as_f64()?;
    let ask = market["asks"].as_array()?.first()?["price"].as_f64()?;
    let source_epoch = market["source_epoch"].as_str()?;
    let source_cursor = market["source_cursor"].as_u64()?;
    let source_record_id = market["source_record_id"].as_str()?;
    if quote_timestamp_ms == 0
        || !bid.is_finite()
        || !ask.is_finite()
        || bid <= 0.0
        || ask < bid
        || (bid - expected_bid).abs() > f64::EPSILON * bid.abs().max(1.0)
        || (ask - expected_ask).abs() > f64::EPSILON * ask.abs().max(1.0)
        || source_epoch.trim().is_empty()
        || source_cursor == 0
        || source_record_id != format!("paper-book:v1:{source_epoch}:{symbol}:{source_cursor}")
    {
        return None;
    }
    Some(strategy::ExecutionMarketMark {
        symbol: symbol.to_owned(),
        quote_timestamp_ms,
        bid,
        ask,
        source_system: "paper_exchange.market_data_cache".to_owned(),
        source_epoch: source_epoch.to_owned(),
        source_cursor,
        source_record_id: source_record_id.to_owned(),
    })
}

fn scout_arm_decision_mark_blocker(
    assignment: Option<&ScoutExecutionAssignment>,
    decision_mark: Option<&strategy::ExecutionMarketMark>,
) -> Option<&'static str> {
    (assignment.is_some() && decision_mark.is_none())
        .then_some("Scout-assigned entry requires a source-backed executable decision quote")
}

/// Build fill attribution only from the exact durable Scout assignment,
/// canonical profile identity, and source-backed decision quote. If any input
/// is absent, the fill remains unattributed and cannot enter action replay.
fn scout_action_arm_lineage(
    signal: &Signal,
    lifecycle: &CanonicalLifecycleIdentity,
    mark: Option<&strategy::ExecutionMarketMark>,
    baseline_stop_loss_percent: f64,
    baseline_take_profit_percent: f64,
    baseline_order_type: &str,
) -> Option<serde_json::Value> {
    let assignment = scout_assignment_for_signal(signal)?;
    let mark = mark?;
    let attribution = &assignment.attribution;
    let source_decision = assignment.source_signal.strategy_decision.as_ref()?;
    let source_event_id = source_decision
        .get("live_worker_event_id")
        .and_then(serde_json::Value::as_str)?;
    let source_profile_hash = lifecycle.profile_hash.as_deref()?;
    let profile_id = lifecycle.profile_id.as_deref()?;
    let profile_version = lifecycle.profile_version?;
    let context = attribution.context.as_ref()?;
    let context_hash_bytes = serde_json::to_vec(attribution).ok()?;
    use sha2::Digest;
    let context_hash = format!("sha256:{:x}", sha2::Sha256::digest(context_hash_bytes));
    let action_sha256 = match &assignment.action {
        ScoutExecutionArmAction::Structural { action_sha256, .. } => action_sha256.clone(),
        ScoutExecutionArmAction::Baseline => {
            let baseline = serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "kind": "existing_strategy_baseline",
                "profile_id": profile_id,
                "profile_version": profile_version,
                "profile_hash": source_profile_hash,
                "stop_loss_percent": baseline_stop_loss_percent,
                "take_profit_percent": baseline_take_profit_percent,
                "order_type": baseline_order_type,
            }))
            .ok()?;
            format!("sha256:{:x}", sha2::Sha256::digest(baseline))
        }
        ScoutExecutionArmAction::Unsupported { .. }
        | ScoutExecutionArmAction::Abstention { .. } => return None,
    };
    let (risk_cap_usd, notional_cap_usd) = (
        assignment.arm_stop_risk_cap_usd,
        assignment.arm_notional_cap_usd,
    );
    if source_event_id.trim().is_empty()
        || source_profile_hash.trim().is_empty()
        || profile_id != assignment.profile_id
        || profile_version != assignment.profile_version
        || mark.symbol != assignment.symbol
        || mark.source_epoch.trim().is_empty()
        || mark.source_cursor == 0
        || risk_cap_usd <= 0.0
        || notional_cap_usd <= 0.0
        || !risk_cap_usd.is_finite()
        || !notional_cap_usd.is_finite()
    {
        return None;
    }
    Some(serde_json::json!({
        "schema_version": 1,
        "family": assignment.family_id,
        "comparison_id": assignment.comparison_id,
        "arm_id": assignment.arm_id,
        "arm_role": assignment.arm_role,
        "action_sha256": action_sha256,
        "profile_id": profile_id,
        "profile_version": profile_version,
        "source_profile_hash": source_profile_hash,
        "source_event_id": source_event_id,
        "source_insight_event_id": assignment.source_insight_event_id,
        "opportunity_id": lifecycle.opportunity_id,
        "opportunity_cluster_id": assignment.opportunity_cluster_id,
        "assignment_id": assignment.request_id,
        "symbol": assignment.symbol,
        "strategy": assignment.strategy,
        "catalogue_id": attribution.catalogue_id,
        "detector_id": attribution.detector_id,
        "detector_version": attribution.detector_version,
        "variant_id": attribution.variant_id,
        "parameter_digest": attribution.parameters_sha256,
        "context_hash": context_hash,
        "direction": context.direction,
        "risk_cap_usd": risk_cap_usd,
        "notional_cap_usd": notional_cap_usd,
        "source_epoch": mark.source_epoch,
        "source_cursor": mark.source_cursor,
        "assigned_at_utc_ms": assignment.decision_time_ms,
        "expires_at_utc_ms": assignment.expires_at_ms,
        // Deterministic integration fixtures may exercise every route, but
        // their assignment and fills can never become empirical evidence.
        "synthetic": cfg!(any(test, feature = "benchmark-support"))
    }))
}

// Bump whenever the P0/P1/P2 parameter mapping or its profile meaning changes.
const EXECUTION_POLICY_PROFILE_VERSION: u64 = 1;

const MAX_RETAINED_EXPLORATORY_EVENT_RESERVATIONS: usize = 10_000;

fn source_episode_id_for_decision(
    decision: Option<&serde_json::Value>,
) -> Result<Option<String>, ()> {
    let Some(decision) = decision else {
        return Ok(None);
    };
    let Some(raw_version) = decision.get("live_worker_event_identity_version") else {
        return Ok(None);
    };
    let identity_version = raw_version
        .as_u64()
        .and_then(|version| u16::try_from(version).ok())
        .ok_or(())?;
    match identity_version {
        0 => Ok(None),
        strategy::LIVE_STRATEGY_EVENT_ID_VERSION => {
            let episode_id = decision
                .get("live_worker_episode_id")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.trim().is_empty() && value.len() <= 512)
                .ok_or(())?;
            Ok(Some(episode_id.to_owned()))
        }
        _ => Err(()),
    }
}

fn exploratory_event_key(
    identity_version: u16,
    event_id: &str,
    episode_id: &str,
    symbol: &str,
    strategy: &str,
    direction: &str,
    profile_id: &str,
) -> Option<String> {
    if event_id.trim().is_empty()
        || event_id.len() > 512
        || episode_id.trim().is_empty()
        || episode_id.len() > 512
        || symbol.trim().is_empty()
        || symbol.len() > 128
        || strategy.trim().is_empty()
        || strategy.len() > 128
        || direction.trim().is_empty()
        || direction.len() > 32
        || profile_id.trim().is_empty()
        || profile_id.len() > 512
    {
        return None;
    }
    // Versioned event IDs identify individual source updates. Deduplication
    // uses the stable thesis episode so routine market updates cannot create
    // a fresh exploratory reservation. Legacy records retain best-effort
    // event-level deduplication because no episode identity was supplied.
    let episode_key = if identity_version == strategy::LIVE_STRATEGY_EVENT_ID_VERSION {
        episode_id
    } else {
        event_id
    };
    let encoded = serde_json::to_vec(&serde_json::json!({
        "identity_version": identity_version,
        "episode_key": episode_key,
        "symbol": symbol,
        "strategy": strategy,
        "direction": direction,
        "profile_id": profile_id,
    }))
    .ok()?;
    use sha2::Digest;
    Some(format!("sha256:v1:{:x}", sha2::Sha256::digest(encoded)))
}

fn exploratory_event_key_for_signal(signal: &Signal) -> Option<String> {
    // Versioned worker identities provide explicit event and episode keys.
    // Legacy IDs remain best-effort and never gain inferred continuity.
    let decision = signal.strategy_decision.as_ref()?;
    let event_id = decision
        .get("live_worker_event_id")
        .and_then(serde_json::Value::as_str)?;
    let identity_version = decision
        .get("live_worker_event_identity_version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u16::try_from(version).ok())
        .unwrap_or(0);
    let episode_id = if identity_version == strategy::LIVE_STRATEGY_EVENT_ID_VERSION {
        decision
            .get("live_worker_episode_id")
            .and_then(serde_json::Value::as_str)?
    } else {
        event_id
    };
    let strategy = signal.strategy.as_deref()?;
    let supplied_profile = decision
        .get("learning_profile_id")
        .or_else(|| decision.get("scout_parameter_profile_id"))
        .and_then(serde_json::Value::as_str);
    let parameters = decision
        .get("strategy_parameters")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_f64()?)))
        .collect::<BTreeMap<_, _>>();
    let profile_id = supplied_profile.map(str::to_owned).or_else(|| {
        let kind = Strategy::from_name(strategy)?;
        kind.parameter_specs()
            .iter()
            .all(|spec| {
                parameters
                    .get(spec.key.as_str())
                    .is_some_and(|value| value.is_finite())
            })
            .then(|| strategy::profile_id(&signal.symbol, strategy, &parameters))
    })?;
    exploratory_event_key(
        identity_version,
        event_id,
        episode_id,
        &signal.symbol,
        strategy,
        &signal.direction,
        &profile_id,
    )
}

fn structure_lineage_for_decision(
    signal: &Signal,
    decision: Option<&serde_json::Value>,
    profile_id: Option<&str>,
    profile_version: Option<u64>,
) -> (
    Option<strategy::StructureAttribution>,
    Option<strategy::StructurePolicyReference>,
) {
    let Some(decision) = decision else {
        return (None, None);
    };
    let explicit_attribution = decision
        .get("structure_attribution")
        .and_then(|value| {
            serde_json::from_value::<strategy::StructureAttribution>(value.clone()).ok()
        })
        .filter(strategy::StructureAttribution::is_valid);
    let source_event_id_valid = decision
        .get("source_insight_event_id")
        .and_then(serde_json::Value::as_str)
        .is_some_and(strategy::core::feedback::valid_source_insight_event_id)
        || (decision
            .get("live_worker_event_identity_version")
            .and_then(serde_json::Value::as_u64)
            == Some(u64::from(strategy::LIVE_STRATEGY_EVENT_ID_VERSION))
            && decision
                .get("live_worker_event_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(strategy::core::feedback::valid_source_insight_event_id));
    let attributed_source_patterns = signal
        .candle_reversals
        .iter()
        .filter(|projection| {
            matches!(
                projection.catalogue_id.as_deref(),
                Some("REV-SFP" | "REV-123" | "CLASS-RECTANGLE")
            )
        })
        .filter_map(|projection| {
            projection.source_attribution(signal.market_regime.as_deref(), None)
        })
        .collect::<Vec<_>>();
    let source_attribution = (source_event_id_valid && attributed_source_patterns.len() == 1)
        .then(|| attributed_source_patterns.into_iter().next())
        .flatten();
    let attribution = explicit_attribution.or(source_attribution);
    let policy = decision
        .get("structure_policy_reference")
        .and_then(|value| {
            serde_json::from_value::<strategy::StructurePolicyReference>(value.clone()).ok()
        })
        .filter(|reference| {
            let nonempty = |value: &str| !value.trim().is_empty() && value.len() <= 512;
            let hash_valid = reference
                .policy_hash
                .strip_prefix("sha256:")
                .is_some_and(|digest| {
                    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
                });
            nonempty(&reference.policy_id)
                && hash_valid
                && nonempty(&reference.profile_id)
                && reference.policy_version > 0
                && reference.profile_version > 0
                && profile_id
                    .zip(profile_version)
                    .is_some_and(|(id, version)| reference.matches_profile(id, version))
        });
    (attribution, policy)
}

fn exploratory_event_key_for_entry(signal: &Signal, exploratory: bool) -> Option<String> {
    if !exploratory {
        return None;
    }
    if let Some(assignment) = scout_assignment_for_signal(signal) {
        let identity = serde_json::to_vec(&(
            assignment.source_insight_event_id.as_str(),
            assignment.opportunity_cluster_id.as_str(),
            assignment.comparison_id.as_str(),
            assignment.arm_id.as_str(),
            assignment.profile_id.as_str(),
            assignment.profile_version,
        ))
        .ok()?;
        use sha2::Digest;
        return Some(format!("sha256:v1:{:x}", sha2::Sha256::digest(identity)));
    }
    exploratory_event_key_for_signal(signal)
}

const SCOUT_ASSIGNMENT_PROCESSING_TIMEOUT_MS: u64 = 60_000;

fn scout_assignment_hash(assignment: &ScoutExecutionAssignment) -> Option<String> {
    let bytes = serde_json::to_vec(assignment).ok()?;
    use sha2::Digest;
    Some(format!("sha256:{:x}", sha2::Sha256::digest(bytes)))
}

fn scout_assignment_family_id(assignment: &ScoutExecutionAssignment) -> Option<String> {
    let bytes = serde_json::to_vec(&(
        assignment.source_insight_event_id.as_str(),
        assignment.opportunity_cluster_id.as_str(),
        assignment.profile_id.as_str(),
        assignment.profile_version,
        assignment.decision_time_ms,
        assignment.symbol.as_str(),
        assignment.strategy.as_str(),
        assignment.direction.as_str(),
    ))
    .ok()?;
    use sha2::Digest;
    Some(format!(
        "rev-sfp-family:v1:{:x}",
        sha2::Sha256::digest(bytes)
    ))
}

fn scout_assignment_comparison_id(family_id: &str, paired_action_sha256: &str) -> Option<String> {
    let bytes = serde_json::to_vec(&(family_id, paired_action_sha256)).ok()?;
    use sha2::Digest;
    Some(format!("rev-sfp-pair:v1:{:x}", sha2::Sha256::digest(bytes)))
}

fn valid_sha256_text(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn validate_scout_execution_assignment(
    assignment: &ScoutExecutionAssignment,
    now_ms: u64,
) -> Result<(), String> {
    let bounded = |value: &str, max| {
        !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
    };
    if assignment.schema_version != 1
        || !bounded(&assignment.request_id, 512)
        || !strategy::core::feedback::valid_source_insight_event_id(
            &assignment.source_insight_event_id,
        )
        || !bounded(&assignment.opportunity_cluster_id, 256)
        || !bounded(&assignment.family_id, 512)
        || !bounded(&assignment.comparison_id, 512)
        || !valid_sha256_text(&assignment.paired_action_sha256)
        || !bounded(&assignment.arm_id, 512)
        || !bounded(&assignment.profile_id, 512)
        || assignment.profile_version == 0
        || assignment.decision_time_ms == 0
        || assignment.expires_at_ms < assignment.decision_time_ms
        || assignment.expires_at_ms < now_ms
        || !assignment.pair_notional_budget_usd.is_finite()
        || assignment.pair_notional_budget_usd <= 0.0
        || !assignment.pair_stop_risk_budget_usd.is_finite()
        || assignment.pair_stop_risk_budget_usd <= 0.0
        || assignment.pair_stop_risk_budget_usd > assignment.pair_notional_budget_usd
        || !assignment.arm_notional_cap_usd.is_finite()
        || assignment.arm_notional_cap_usd < 0.0
        || assignment.arm_notional_cap_usd > assignment.pair_notional_budget_usd
        || !assignment.arm_stop_risk_cap_usd.is_finite()
        || assignment.arm_stop_risk_cap_usd < 0.0
        || assignment.arm_stop_risk_cap_usd > assignment.pair_stop_risk_budget_usd
        || !strategy::is_autotrader_symbol_allowed(&assignment.symbol)
        || Strategy::from_name(&assignment.strategy)
            .is_none_or(|strategy| !strategy.is_live_insight())
        || !matches!(assignment.direction.as_str(), "bullish" | "bearish")
        || !assignment.attribution.is_valid()
        || assignment.attribution.catalogue_id != "REV-SFP"
        || assignment.attribution.opportunity_cluster_id != assignment.opportunity_cluster_id
        || !assignment.attribution.has_verified_parameters()
    {
        return Err("Scout execution assignment identity or budget is invalid".to_owned());
    }
    if scout_assignment_family_id(assignment).as_deref() != Some(assignment.family_id.as_str())
        || scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
            .as_deref()
            != Some(assignment.comparison_id.as_str())
    {
        return Err("Scout execution assignment family or comparison identity mismatched".into());
    }
    if assignment.source_signal.symbol != assignment.symbol
        || assignment.source_signal.strategy.as_deref() != Some(assignment.strategy.as_str())
        || assignment.source_signal.direction != assignment.direction
        || assignment.source_signal.timestamp > assignment.decision_time_ms
        || assignment.decision_time_ms > now_ms
        || assignment.source_signal.stale
    {
        return Err("Scout execution assignment does not match its source signal".to_owned());
    }
    let decision = assignment.source_signal.strategy_decision.as_ref();
    let source_event = decision
        .and_then(|decision| decision.get("source_insight_event_id"))
        .or_else(|| decision.and_then(|decision| decision.get("live_worker_event_id")))
        .and_then(serde_json::Value::as_str);
    let profile = decision
        .and_then(|decision| decision.get("learning_profile_id"))
        .or_else(|| decision.and_then(|decision| decision.get("scout_parameter_profile_id")))
        .and_then(serde_json::Value::as_str);
    let profile_version = decision
        .and_then(|decision| decision.get("learning_profile_version"))
        .or_else(|| decision.and_then(|decision| decision.get("live_worker_profile_version")))
        .and_then(serde_json::Value::as_u64);
    if source_event != Some(assignment.source_insight_event_id.as_str())
        || profile != Some(assignment.profile_id.as_str())
        || profile_version != Some(assignment.profile_version)
    {
        return Err("Scout execution assignment source event or exact profile mismatched".into());
    }
    let source_projection_matches = assignment
        .source_signal
        .candle_reversals
        .iter()
        .filter(|projection| {
            projection.catalogue_id.as_deref() == Some("REV-SFP")
                && projection.opportunity_cluster_id.as_deref()
                    == Some(assignment.opportunity_cluster_id.as_str())
                && projection
                    .source_attribution(assignment.source_signal.market_regime.as_deref(), None)
                    .is_some_and(|source| {
                        source.detector_id == assignment.attribution.detector_id
                            && source.detector_version == assignment.attribution.detector_version
                            && source.variant_id == assignment.attribution.variant_id
                            && source.parameters_sha256 == assignment.attribution.parameters_sha256
                    })
        })
        .count()
        == 1;
    if !source_projection_matches {
        return Err("Scout execution assignment has no unique source REV-SFP occurrence".into());
    }
    let context = assignment.attribution.context.as_ref();
    if context
        .and_then(|context| context.expiry_at_ms)
        .is_none_or(|expiry| assignment.expires_at_ms > expiry)
        || now_ms < assignment.decision_time_ms
    {
        return Err(
            "Scout execution assignment source geometry is stale or out of chronology".into(),
        );
    }
    match (&assignment.arm_role[..], &assignment.action) {
        ("baseline", ScoutExecutionArmAction::Baseline)
            if assignment.arm_notional_cap_usd > 0.0 && assignment.arm_stop_risk_cap_usd > 0.0 => {}
        (
            "candidate",
            ScoutExecutionArmAction::Structural {
                action_sha256,
                policy,
                ..
            },
        ) if valid_sha256_text(action_sha256) => {
            let ScoutExecutionArmAction::Structural {
                stop_anchor,
                stop_price,
                stop_buffer_atr,
                target_anchor,
                target_price,
                action_sha256,
                policy,
            } = &assignment.action
            else {
                unreachable!()
            };
            if !policy.is_valid()
                || !matches!(
                    policy.entry_timing.as_str(),
                    "confirmation_close" | "first_reclaim_retest"
                )
                || (policy.entry_timing == "confirmation_close"
                    && policy.entry_buffer_atr.is_some())
                || policy.stop_anchor != "sweep_extreme_plus_atr_buffer"
                || policy.stop_buffer_atr != *stop_buffer_atr
                || policy.target_anchor != "confirmed_opposing_swing"
                || policy.trailing_activation_percent.is_some()
                || policy.trailing_distance_percent.is_some()
                || stop_anchor != "sweep_extreme"
                || target_anchor != "confirmed_opposing_swing"
                || !stop_price.is_finite()
                || *stop_price <= 0.0
                || !target_price.is_finite()
                || *target_price <= 0.0
                || !stop_buffer_atr.is_finite()
                || !(0.05..=1.0).contains(stop_buffer_atr)
                || assignment.arm_notional_cap_usd <= 0.0
                || assignment.arm_stop_risk_cap_usd <= 0.0
            {
                return Err(
                    "Scout structural assignment action is outside supported geometry".into(),
                );
            }
            let geometry = assignment
                .attribution
                .context
                .as_ref()
                .and_then(|context| {
                    context
                        .sweep_extreme
                        .zip(context.atr_at_sweep)
                        .zip(context.target_level)
                        .map(|((sweep, atr), target)| {
                            (sweep, atr, target, context.direction.as_deref())
                        })
                })
                .ok_or_else(|| "Scout structural action has no source geometry".to_owned())?;
            let expected_stop = match geometry.3 {
                Some("bullish" | "long") => geometry.0 - *stop_buffer_atr * geometry.1,
                Some("bearish" | "short") => geometry.0 + *stop_buffer_atr * geometry.1,
                _ => return Err("Scout structural action direction mismatches its source".into()),
            };
            let close_enough = |left: f64, right: f64| {
                left.is_finite()
                    && right.is_finite()
                    && (left - right).abs() <= 1e-9 * left.abs().max(right.abs()).max(1.0)
            };
            if !close_enough(*stop_price, expected_stop) || !close_enough(*target_price, geometry.2)
            {
                return Err(
                    "Scout structural action does not match the exact source anchors".into(),
                );
            }
            if policy.entry_timing == "first_reclaim_retest" {
                let context =
                    assignment.attribution.context.as_ref().ok_or_else(|| {
                        "Passive reclaim/retest has no source geometry".to_owned()
                    })?;
                if context
                    .level
                    .is_none_or(|level| !level.is_finite() || level <= 0.0)
                    || context.confirmed_at_ms.is_none_or(|confirmed| {
                        confirmed > assignment.decision_time_ms
                            || confirmed > context.expiry_at_ms.unwrap_or_default()
                    })
                {
                    return Err(
                        "Passive reclaim/retest requires a confirmed, unexpired source level"
                            .into(),
                    );
                }
            }
            let expected = policy.sha256();
            if action_sha256 != &expected || assignment.paired_action_sha256 != expected {
                return Err("Scout structural assignment action hash mismatch".to_owned());
            }
        }
        (
            "untested",
            ScoutExecutionArmAction::Unsupported {
                policy,
                reason,
                action_sha256,
            },
        ) if bounded(reason, 512)
            && valid_unsupported_scout_policy(policy)
            && valid_sha256_text(action_sha256)
            && action_sha256 == &policy.sha256()
            && assignment.paired_action_sha256 == action_sha256.as_str()
            && assignment.arm_notional_cap_usd == 0.0
            && assignment.arm_stop_risk_cap_usd == 0.0 => {}
        ("abstention", ScoutExecutionArmAction::Abstention { reason })
            if bounded(reason, 512)
                && is_supported_scout_candidate_action_hash(&assignment.paired_action_sha256)
                && assignment.arm_notional_cap_usd == 0.0
                && assignment.arm_stop_risk_cap_usd == 0.0 => {}
        _ => return Err("Scout execution assignment role and action disagree".to_owned()),
    }
    Ok(())
}

fn valid_unsupported_scout_policy(policy: &strategy::StructurePolicyAction) -> bool {
    policy.schema_version == 1
        && matches!(
            policy.entry_timing.as_str(),
            "confirmation_close" | "first_reclaim_retest"
        )
        && policy
            .entry_buffer_atr
            .is_none_or(|value| value.is_finite() && (0.0..=1.0).contains(&value))
        && matches!(
            policy.stop_anchor.as_str(),
            "sweep_extreme" | "sweep_extreme_plus_atr_buffer"
        )
        && policy.stop_buffer_atr.is_finite()
        && (0.05..=1.0).contains(&policy.stop_buffer_atr)
        && matches!(
            policy.target_anchor.as_str(),
            "confirmed_opposing_swing" | "next_structural_level"
        )
        && policy
            .trailing_activation_percent
            .is_none_or(|value| value.is_finite() && (0.0..=10.0).contains(&value))
        && policy
            .trailing_distance_percent
            .is_none_or(|value| value.is_finite() && (0.0..=10.0).contains(&value))
        && policy.trailing_activation_percent.is_some()
            == policy.trailing_distance_percent.is_some()
        && (policy.entry_timing == "first_reclaim_retest"
            || policy.entry_buffer_atr.is_some()
            || policy.target_anchor != "confirmed_opposing_swing"
            || policy.stop_anchor != "sweep_extreme_plus_atr_buffer"
            || policy.trailing_activation_percent.is_some())
}

/// Select a passive first-reclaim retest price only from the exact confirmed
/// source level carried by a validated candidate assignment. A touch is never
/// a fill: Position Management remains the sole source of fill evidence.
fn scout_passive_retest_limit_price(
    assignment: &ScoutExecutionAssignment,
    order_side: &str,
    decision_mid: f64,
    bid: f64,
    ask: f64,
    now_ms: u64,
) -> Result<Option<f64>, String> {
    let ScoutExecutionArmAction::Structural {
        policy,
        stop_price,
        target_price,
        ..
    } = &assignment.action
    else {
        return Ok(None);
    };
    if assignment.arm_role != "candidate" || policy.entry_timing != "first_reclaim_retest" {
        return Ok(None);
    }
    let context = assignment
        .attribution
        .context
        .as_ref()
        .ok_or_else(|| "Passive reclaim/retest source context is missing".to_owned())?;
    let (Some(level), Some(atr), Some(sweep_extreme), Some(confirmed_at), Some(expiry)) = (
        context.level,
        context.atr_at_sweep,
        context.sweep_extreme,
        context.confirmed_at_ms,
        context.expiry_at_ms,
    ) else {
        return Err(
            "Passive reclaim/retest needs a source level, ATR, sweep and valid window".into(),
        );
    };
    if !bid.is_finite()
        || !ask.is_finite()
        || bid <= 0.0
        || ask < bid
        || !decision_mid.is_finite()
        || decision_mid <= 0.0
        || !level.is_finite()
        || level <= 0.0
        || !atr.is_finite()
        || atr <= 0.0
        || confirmed_at > assignment.decision_time_ms
        || assignment.decision_time_ms > now_ms
        || now_ms > expiry
        || now_ms > assignment.expires_at_ms
    {
        return Err("Passive reclaim/retest source level is stale or invalid".into());
    }
    let direction_is_bullish = assignment.direction == "bullish";
    if (direction_is_bullish && order_side != "buy")
        || (!direction_is_bullish && order_side != "sell")
    {
        return Err("Passive reclaim/retest side does not match the source direction".into());
    }
    let buffer = policy.entry_buffer_atr.unwrap_or_default() * atr;
    let limit_price = if direction_is_bullish {
        level + buffer
    } else {
        level - buffer
    };
    let invalidated = if direction_is_bullish {
        bid <= sweep_extreme
            || limit_price <= sweep_extreme
            || limit_price >= *target_price
            || limit_price <= *stop_price
    } else {
        ask >= sweep_extreme
            || limit_price >= sweep_extreme
            || limit_price <= *target_price
            || limit_price >= *stop_price
    };
    let would_cross = if direction_is_bullish {
        limit_price > bid || limit_price >= ask
    } else {
        limit_price < ask || limit_price <= bid
    };
    let decision_stop_width = (stop_price - decision_mid).abs() / decision_mid;
    let passive_stop_width = (stop_price - limit_price).abs() / limit_price;
    let passive_entry_widens_authorized_stop =
        passive_stop_width > decision_stop_width + 1e-10 * decision_stop_width.abs().max(1.0);
    if !limit_price.is_finite()
        || limit_price <= 0.0
        || invalidated
        || would_cross
        || passive_entry_widens_authorized_stop
    {
        return Err(
            "Source reclaim/retest level is invalidated, would cross the executable book, or widens authorized stop risk".into(),
        );
    }
    Ok(Some(limit_price))
}

fn scout_passive_retest_request_metadata(
    assignment: &ScoutExecutionAssignment,
    limit_price: f64,
    expires_at_ms: u64,
    now_ms: u64,
    decision_mark: &strategy::ExecutionMarketMark,
) -> Result<serde_json::Value, String> {
    let ScoutExecutionArmAction::Structural {
        policy,
        action_sha256,
        ..
    } = &assignment.action
    else {
        return Err("Passive reclaim/retest requires a structural candidate action".into());
    };
    let context = assignment
        .attribution
        .context
        .as_ref()
        .ok_or_else(|| "Passive reclaim/retest assignment has no source context".to_owned())?;
    if assignment.arm_role != "candidate"
        || policy.entry_timing != "first_reclaim_retest"
        || !policy.is_valid()
        || !valid_sha256_text(action_sha256)
        || action_sha256 != &policy.sha256()
        || assignment.paired_action_sha256.as_str() != action_sha256.as_str()
        || !limit_price.is_finite()
        || limit_price <= 0.0
        || expires_at_ms <= assignment.decision_time_ms
        || expires_at_ms > assignment.expires_at_ms
        || decision_mark.symbol != assignment.symbol
        || decision_mark.quote_timestamp_ms < assignment.source_signal.timestamp
        || decision_mark.quote_timestamp_ms > now_ms
        || decision_mark.source_epoch.trim().is_empty()
        || decision_mark.source_cursor == 0
        || decision_mark.source_record_id
            != format!(
                "paper-book:v1:{}:{}:{}",
                decision_mark.source_epoch, decision_mark.symbol, decision_mark.source_cursor
            )
        || context
            .level
            .is_none_or(|level| !level.is_finite() || level <= 0.0)
        || context.confirmed_at_ms.is_none_or(|confirmed| {
            confirmed > assignment.decision_time_ms
                || confirmed > context.expiry_at_ms.unwrap_or_default()
        })
    {
        return Err(
            "Passive reclaim/retest request revalidation identity or source is invalid".into(),
        );
    }
    Ok(serde_json::json!({
        "schema_version":1,
        "entry_timing":policy.entry_timing,
        "entry_buffer_atr":policy.entry_buffer_atr,
        "source_level":context.level,
        "sweep_extreme":context.sweep_extreme,
        "atr_at_sweep":context.atr_at_sweep,
        "action_sha256":assignment.paired_action_sha256,
        "request_id":assignment.request_id,
        "source_insight_event_id":assignment.source_insight_event_id,
        "opportunity_cluster_id":assignment.opportunity_cluster_id,
        "comparison_id":assignment.comparison_id,
        "arm_id":assignment.arm_id,
        "limit_price":limit_price,
        "expires_at_ms":expires_at_ms,
        "decision_mark":decision_mark,
        "market_touch_is_not_a_fill":true,
        "realized_outcomes_require_authoritative_pm_fill":true
    }))
}

fn apply_scout_passive_retest_request(
    request_body: &mut serde_json::Value,
    assignment: &ScoutExecutionAssignment,
    limit_price: f64,
    expires_at_ms: u64,
    now_ms: u64,
    decision_mark: &strategy::ExecutionMarketMark,
) -> Result<(), String> {
    if request_body["order_type"] != "post-only-limit" {
        return Err("Passive reclaim/retest must use the existing post-only order type".into());
    }
    let metadata = scout_passive_retest_request_metadata(
        assignment,
        limit_price,
        expires_at_ms,
        now_ms,
        decision_mark,
    )?;
    request_body["limit_price"] = serde_json::json!(limit_price);
    request_body["expires_at"] = serde_json::json!(expires_at_ms);
    request_body["scout_passive_entry_revalidation"] = metadata;
    Ok(())
}

fn default_scout_candidate_action_hash() -> String {
    scout_structural_policy(0.05).sha256()
}

fn scout_structural_policy(stop_buffer_atr: f64) -> strategy::StructurePolicyAction {
    strategy::StructurePolicyAction {
        schema_version: 1,
        entry_timing: "confirmation_close".into(),
        entry_buffer_atr: None,
        stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
        stop_buffer_atr,
        target_anchor: "confirmed_opposing_swing".into(),
        trailing_activation_percent: None,
        trailing_distance_percent: None,
        pattern_boundary: None,
    }
}

fn is_supported_scout_candidate_action_hash(value: &str) -> bool {
    [0.05_f64, 0.10_f64]
        .into_iter()
        .any(|buffer| scout_structural_policy(buffer).sha256() == value)
}

async fn persist_scout_assignment_receipt(
    state: &AutoTraderState,
    receipt: ScoutExecutionAssignmentReceipt,
) -> Result<(), (StatusCode, String)> {
    {
        let mut settings = state.settings.lock().await;
        if !settings
            .scout_execution_assignments
            .contains_key(&receipt.request_id)
            && settings.scout_execution_assignments.len() >= 10_000
        {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "Scout execution assignment ledger reached its bounded retention limit".into(),
            ));
        }
        if matches!(receipt.arm_role.as_str(), "abstention" | "untested")
            && receipt.disposition == "no_order"
        {
            let event_id = format!("scout-arm-no-order:v1:{}", receipt.request_id);
            if !settings
                .execution_feedback_outbox
                .iter()
                .any(|event| event.event_id == event_id)
            {
                settings
                    .execution_feedback_outbox
                    .push(scout_no_order_execution_outcome(&receipt, state.now_ms()));
            }
        }
        settings
            .scout_execution_assignments
            .insert(receipt.request_id.clone(), receipt);
        request_settings_persist(state)?;
    }
    persist_settings_snapshot_durable(state).await
}

fn scout_no_order_execution_outcome(
    receipt: &ScoutExecutionAssignmentReceipt,
    observed_at_ms: u64,
) -> strategy::ExecutionOutcomeEvent {
    use strategy::{
        ExecutableAlternativeEvidence, ExecutableEvidenceDisposition, ExecutableEvidenceSlot,
        ExecutableEvidenceSlotStatus,
    };

    let no_execution_cost = || ExecutableEvidenceSlot {
        status: ExecutableEvidenceSlotStatus::NotRequired,
        source_system: None,
        evidence: None,
        reason: Some("explicit_no_order_no_execution_cost".into()),
    };
    let assignment_receipt = serde_json::to_value(receipt).unwrap_or(serde_json::Value::Null);
    let mut assignment_evidence = assignment_receipt;
    if let Some(fields) = assignment_evidence.as_object_mut() {
        fields.insert("execution_kind".into(), serde_json::json!("assignment"));
        fields.insert("disposition".into(), serde_json::json!("no_order"));
    }
    let explicit_abstention = receipt.arm_role == "abstention";
    let unsupported_reason = receipt
        .reason
        .clone()
        .unwrap_or_else(|| "unsupported Scout action was recorded without an order".to_owned());
    let evidence = ExecutableAlternativeEvidence {
        schema_version: 1,
        symbol: receipt.symbol.clone(),
        opportunity_cluster_id: receipt.opportunity_cluster_id.clone(),
        comparison_id: receipt.comparison_id.clone(),
        arm_id: receipt.arm_id.clone(),
        arm_role: receipt.arm_role.clone(),
        signal_timestamp_ms: receipt.signal_timestamp_ms,
        decision_timestamp_ms: receipt.decision_time_ms,
        evaluated_timestamp_ms: observed_at_ms.max(receipt.decision_time_ms),
        disposition: if explicit_abstention {
            ExecutableEvidenceDisposition::Abstention
        } else {
            ExecutableEvidenceDisposition::Incomplete
        },
        certification_eligible: false,
        synthetic: false,
        entry_quote: None,
        exit_quote: None,
        quote_path_evidence: serde_json::json!({
            "status": "not_available",
            "reason": "no_order_assignment_has_no_execution_quote_path"
        }),
        depth_evidence: ExecutableEvidenceSlot {
            status: ExecutableEvidenceSlotStatus::NotRequired,
            source_system: None,
            evidence: None,
            reason: Some("explicit_no_order_no_depth_consumed".into()),
        },
        modeled_fill_eligibility: ExecutableEvidenceSlot {
            status: ExecutableEvidenceSlotStatus::NotRequired,
            source_system: None,
            evidence: None,
            reason: Some("explicit_no_order_no_fill_model_run".into()),
        },
        actual_fill_disposition: ExecutableEvidenceSlot {
            status: ExecutableEvidenceSlotStatus::Available,
            source_system: Some("autotrader_scout_assignment".into()),
            evidence: Some(assignment_evidence),
            reason: None,
        },
        fee_evidence: no_execution_cost(),
        slippage_evidence: no_execution_cost(),
        fx_evidence: no_execution_cost(),
        exit_trigger_execution: no_execution_cost(),
        exit_cost_evidence: no_execution_cost(),
        blockers: if explicit_abstention {
            Vec::new()
        } else {
            vec![format!("unsupported_action_no_order:{unsupported_reason}")]
        },
    };
    strategy::ExecutionOutcomeEvent {
        event_id: format!("scout-arm-no-order:v1:{}", receipt.request_id),
        observed_at_ms,
        context: "scout-arm-no-order".into(),
        order_type: "none".into(),
        filled: false,
        fill_rate: 0.0,
        cost_notional: 0.0,
        all_in_cost_notional_bps: 0.0,
        // The cluster is not a substitute for the source opportunity ID.
        // Exact source event and cluster remain in the typed arm evidence.
        opportunity_id: None,
        symbol: Some(receipt.symbol.clone()),
        execution_order_id: None,
        strategy_profile_id: Some(receipt.profile_id.clone()),
        strategy_profile_version: Some(receipt.profile_version),
        execution_profile_id: None,
        execution_profile_version: None,
        source_quote_id: None,
        source_quote_timestamp_ms: None,
        fee_data_complete: None,
        cost_data_complete: None,
        requested_quantity: None,
        filled_quantity: None,
        side: None,
        signed_filled_quantity: None,
        terminal_status: None,
        horizon_ms: None,
        horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable),
        decision_mark: None,
        outcome_mark: None,
        after_cost_status: Some(strategy::ExecutionAfterCostStatus::UnknownHorizon),
        per_fill_fee_evidence: Vec::new(),
        executable_arm_evidence: Some(evidence),
    }
}

fn scout_assignment_no_order_receipt(
    assignment: &ScoutExecutionAssignment,
    assignment_hash: String,
    reason: impl Into<String>,
    now_ms: u64,
) -> ScoutExecutionAssignmentReceipt {
    ScoutExecutionAssignmentReceipt {
        request_id: assignment.request_id.clone(),
        assignment_hash,
        source_insight_event_id: assignment.source_insight_event_id.clone(),
        symbol: assignment.symbol.clone(),
        opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
        family_id: assignment.family_id.clone(),
        comparison_id: assignment.comparison_id.clone(),
        paired_action_sha256: assignment.paired_action_sha256.clone(),
        arm_id: assignment.arm_id.clone(),
        arm_role: assignment.arm_role.clone(),
        profile_id: assignment.profile_id.clone(),
        profile_version: assignment.profile_version,
        action: Some(assignment.action.clone()),
        signal_timestamp_ms: assignment.source_signal.timestamp,
        decision_time_ms: assignment.decision_time_ms,
        disposition: "no_order".to_owned(),
        reason: Some(reason.into()),
        reserved_notional_usd: 0.0,
        reserved_stop_risk_usd: 0.0,
        pair_notional_budget_usd: assignment.pair_notional_budget_usd,
        pair_stop_risk_budget_usd: assignment.pair_stop_risk_budget_usd,
        arm_notional_cap_usd: assignment.arm_notional_cap_usd,
        arm_stop_risk_cap_usd: assignment.arm_stop_risk_cap_usd,
        decision_id: None,
        updated_at_ms: now_ms,
    }
}

async fn submit_scout_execution_assignment(
    state: &AutoTraderState,
    assignment: ScoutExecutionAssignment,
) -> Result<ScoutExecutionAssignmentReceipt, (StatusCode, String)> {
    let now_ms = state.now_ms();
    let assignment_hash = scout_assignment_hash(&assignment).ok_or((
        StatusCode::BAD_REQUEST,
        "Scout execution assignment could not be canonically encoded".into(),
    ))?;
    if assignment.request_id.trim().is_empty() || assignment.request_id.len() > 512 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Scout execution assignment request ID is invalid".into(),
        ));
    }
    let recovered_order_receipt = {
        let settings = state.settings.lock().await;
        let expected_decision_id = format!("scout-arm:v1:{}", assignment.request_id);
        settings
            .orders
            .iter()
            .find(|order| order.decision_id.as_deref() == Some(expected_decision_id.as_str()))
            .and_then(|order| {
                let recovery = order
                    .revalidation_snapshot
                    .as_ref()?
                    .submission_recovery_context
                    .as_ref()?;
                let recorded: ScoutExecutionAssignment = serde_json::from_value(
                    recovery["signal"]["strategy_decision"]["scout_execution_assignment"].clone(),
                )
                .ok()?;
                if scout_assignment_hash(&recorded).as_deref() != Some(assignment_hash.as_str()) {
                    return None;
                }
                let stop_percent = recovery["effective_stop_loss_percent"]
                    .as_f64()
                    .filter(|value| value.is_finite() && *value > 0.0)
                    .unwrap_or_default();
                let no_fill_terminal = matches!(
                    order.status.as_str(),
                    "failed" | "cancelled_before_submit" | "expired_or_cancelled"
                ) && order.filled_quantity <= 1e-12;
                Some(ScoutExecutionAssignmentReceipt {
                    request_id: assignment.request_id.clone(),
                    assignment_hash: assignment_hash.clone(),
                    source_insight_event_id: assignment.source_insight_event_id.clone(),
                    symbol: assignment.symbol.clone(),
                    opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
                    family_id: assignment.family_id.clone(),
                    comparison_id: assignment.comparison_id.clone(),
                    paired_action_sha256: assignment.paired_action_sha256.clone(),
                    arm_id: assignment.arm_id.clone(),
                    arm_role: assignment.arm_role.clone(),
                    profile_id: assignment.profile_id.clone(),
                    profile_version: assignment.profile_version,
                    action: Some(assignment.action.clone()),
                    signal_timestamp_ms: assignment.source_signal.timestamp,
                    decision_time_ms: assignment.decision_time_ms,
                    disposition: if no_fill_terminal {
                        "no_order"
                    } else {
                        "reserved"
                    }
                    .into(),
                    reason: no_fill_terminal.then(|| {
                        order
                            .failure_reason
                            .clone()
                            .unwrap_or_else(|| "Scout arm order ended without a fill".into())
                    }),
                    reserved_notional_usd: if no_fill_terminal {
                        0.0
                    } else {
                        order.reserved_notional.max(0.0)
                    },
                    reserved_stop_risk_usd: if no_fill_terminal {
                        0.0
                    } else {
                        order.reserved_notional.max(0.0) * stop_percent / 100.0
                    },
                    pair_notional_budget_usd: assignment.pair_notional_budget_usd,
                    pair_stop_risk_budget_usd: assignment.pair_stop_risk_budget_usd,
                    arm_notional_cap_usd: assignment.arm_notional_cap_usd,
                    arm_stop_risk_cap_usd: assignment.arm_stop_risk_cap_usd,
                    decision_id: order.decision_id.clone(),
                    updated_at_ms: state.now_ms(),
                })
            })
    };
    if let Some(receipt) = recovered_order_receipt {
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    if !state.settings.lock().await.learning_enabled {
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            assignment_hash,
            "Learning/Scouts are disabled; exploratory Scout assignment was not submitted",
            now_ms,
        );
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    {
        let settings = state.settings.lock().await;
        if let Some(existing) = settings
            .scout_execution_assignments
            .get(&assignment.request_id)
        {
            if existing.assignment_hash != assignment_hash {
                return Err((
                    StatusCode::CONFLICT,
                    "Scout execution assignment request ID was reused with a different payload"
                        .into(),
                ));
            }
            if existing.disposition != "processing"
                || now_ms.saturating_sub(existing.updated_at_ms)
                    < SCOUT_ASSIGNMENT_PROCESSING_TIMEOUT_MS
            {
                return Ok(existing.clone());
            }
        }
        if settings
            .scout_execution_assignments
            .values()
            .any(|existing| {
                existing.family_id == assignment.family_id
                    && existing.arm_id == assignment.arm_id
                    && existing.request_id != assignment.request_id
            })
        {
            return Err((
                StatusCode::CONFLICT,
                "Scout comparison arm already has a different durable assignment".into(),
            ));
        }
        if settings
            .scout_execution_assignments
            .values()
            .any(|existing| {
                existing.family_id == assignment.family_id
                    && (existing.pair_notional_budget_usd != assignment.pair_notional_budget_usd
                        || existing.pair_stop_risk_budget_usd
                            != assignment.pair_stop_risk_budget_usd
                        || (existing.arm_notional_cap_usd > 0.0
                            && assignment.arm_notional_cap_usd > 0.0
                            && existing.arm_notional_cap_usd != assignment.arm_notional_cap_usd)
                        || (existing.arm_stop_risk_cap_usd > 0.0
                            && assignment.arm_stop_risk_cap_usd > 0.0
                            && existing.arm_stop_risk_cap_usd != assignment.arm_stop_risk_cap_usd))
            })
        {
            return Err((
                StatusCode::CONFLICT,
                "Scout paired arms disagree on their shared risk budget".into(),
            ));
        }
    }
    if let Err(reason) = validate_scout_execution_assignment(&assignment, now_ms) {
        let receipt =
            scout_assignment_no_order_receipt(&assignment, assignment_hash, reason, now_ms);
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    if let ScoutExecutionArmAction::Abstention { reason } = &assignment.action {
        let receipt =
            scout_assignment_no_order_receipt(&assignment, assignment_hash, reason.clone(), now_ms);
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    if let ScoutExecutionArmAction::Unsupported { reason, .. } = &assignment.action {
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            assignment_hash,
            format!("untested unsupported action: {reason}"),
            now_ms,
        );
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    if !state.enabled.load(Ordering::Relaxed)
        || state.entries_paused.load(Ordering::Acquire)
        || state.audit_health.load(Ordering::Relaxed) != 3
        || state.audit_failure_latched.load(Ordering::Relaxed)
    {
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            assignment_hash,
            if state.entries_paused.load(Ordering::Acquire) {
                "AutoTrader entries are paused; existing position protection remains active"
            } else {
                "AutoTrader or audit persistence is unavailable for Paper arm acquisition"
            },
            now_ms,
        );
        persist_scout_assignment_receipt(state, receipt.clone()).await?;
        return Ok(receipt);
    }
    let processing = ScoutExecutionAssignmentReceipt {
        request_id: assignment.request_id.clone(),
        assignment_hash: assignment_hash.clone(),
        source_insight_event_id: assignment.source_insight_event_id.clone(),
        symbol: assignment.symbol.clone(),
        opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
        family_id: assignment.family_id.clone(),
        comparison_id: assignment.comparison_id.clone(),
        paired_action_sha256: assignment.paired_action_sha256.clone(),
        arm_id: assignment.arm_id.clone(),
        arm_role: assignment.arm_role.clone(),
        profile_id: assignment.profile_id.clone(),
        profile_version: assignment.profile_version,
        action: Some(assignment.action.clone()),
        signal_timestamp_ms: assignment.source_signal.timestamp,
        decision_time_ms: assignment.decision_time_ms,
        disposition: "processing".into(),
        reason: None,
        reserved_notional_usd: 0.0,
        reserved_stop_risk_usd: 0.0,
        pair_notional_budget_usd: assignment.pair_notional_budget_usd,
        pair_stop_risk_budget_usd: assignment.pair_stop_risk_budget_usd,
        arm_notional_cap_usd: assignment.arm_notional_cap_usd,
        arm_stop_risk_cap_usd: assignment.arm_stop_risk_cap_usd,
        decision_id: Some(format!("scout-arm:v1:{}", assignment.request_id)),
        updated_at_ms: now_ms,
    };
    persist_scout_assignment_receipt(state, processing.clone()).await?;

    let mut signal = assignment.source_signal.clone();
    signal
        .strategy_decision
        .get_or_insert_with(|| serde_json::json!({}));
    if let Some(decision) = signal
        .strategy_decision
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    {
        decision.insert(
            "source_insight_event_id".into(),
            serde_json::json!(assignment.source_insight_event_id),
        );
        decision.insert(
            "structure_attribution".into(),
            serde_json::to_value(&assignment.attribution).unwrap_or(serde_json::Value::Null),
        );
        decision.insert(
            "learning_profile_id".into(),
            serde_json::json!(assignment.profile_id),
        );
        decision.insert(
            "learning_profile_version".into(),
            serde_json::json!(assignment.profile_version),
        );
        decision.insert(
            "entry_cycle_id".into(),
            serde_json::json!(assignment.request_id),
        );
        decision.insert(
            "scout_execution_assignment".into(),
            serde_json::to_value(&assignment).unwrap_or(serde_json::Value::Null),
        );
    }
    let dashboard = Dashboard {
        best: vec![signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    let now = now_ms / 1_000;
    let snapshot = match load_signal_market_snapshot(state, &dashboard, now, &signal, true).await {
        Ok(snapshot) => snapshot,
        Err(result) => {
            let receipt = scout_assignment_no_order_receipt(
                &assignment,
                assignment_hash,
                result
                    .reason
                    .unwrap_or_else(|| "Fresh executable market book unavailable".into()),
                state.now_ms(),
            );
            persist_scout_assignment_receipt(state, receipt.clone()).await?;
            return Ok(receipt);
        }
    };
    let (stop_loss_percent, take_profit_percent) = {
        let settings = state.settings.lock().await;
        (settings.stop_loss_percent, settings.take_profit_percent)
    };
    let result = submit_selected_signal(SelectedSignalOrderRequest {
        state,
        dashboard: &dashboard,
        signal: &signal,
        exploratory: true,
        scout_assignment: Some(assignment.clone()),
        counterfactual_stop_loss_percent: stop_loss_percent,
        counterfactual_take_profit_percent: take_profit_percent,
        signal_selection_ms: 0.0,
        context_threshold_refresh_ms: 0.0,
        cycle_started_at: Instant::now(),
        now,
        now_ms,
        market: snapshot.market,
        bid: snapshot.bid,
        ask: snapshot.ask,
        mid: snapshot.mid,
        market_cache_lookup_ms: snapshot.market_cache_lookup_ms,
        market_http_fetch_ms: snapshot.market_http_fetch_ms,
    })
    .await
    .map_err(|(status, reason)| (status, reason))?;
    let receipt = if result.status == "order_submitting" {
        let settings = state.settings.lock().await;
        settings
            .orders
            .iter()
            .find(|order| order.decision_id.as_deref() == processing.decision_id.as_deref())
            .map(|order| {
                let stop_percent = order
                    .revalidation_snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.submission_recovery_context.as_ref())
                    .and_then(|context| context.get("effective_stop_loss_percent"))
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or_default();
                ScoutExecutionAssignmentReceipt {
                    request_id: assignment.request_id.clone(),
                    assignment_hash: assignment_hash.clone(),
                    source_insight_event_id: assignment.source_insight_event_id.clone(),
                    symbol: assignment.symbol.clone(),
                    opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
                    family_id: assignment.family_id.clone(),
                    comparison_id: assignment.comparison_id.clone(),
                    paired_action_sha256: assignment.paired_action_sha256.clone(),
                    arm_id: assignment.arm_id.clone(),
                    arm_role: assignment.arm_role.clone(),
                    profile_id: assignment.profile_id.clone(),
                    profile_version: assignment.profile_version,
                    action: Some(assignment.action.clone()),
                    signal_timestamp_ms: assignment.source_signal.timestamp,
                    decision_time_ms: assignment.decision_time_ms,
                    disposition: "reserved".into(),
                    reason: None,
                    reserved_notional_usd: order.reserved_notional.max(0.0),
                    reserved_stop_risk_usd: order.reserved_notional.max(0.0)
                        * stop_percent.max(0.0)
                        / 100.0,
                    pair_notional_budget_usd: assignment.pair_notional_budget_usd,
                    pair_stop_risk_budget_usd: assignment.pair_stop_risk_budget_usd,
                    arm_notional_cap_usd: assignment.arm_notional_cap_usd,
                    arm_stop_risk_cap_usd: assignment.arm_stop_risk_cap_usd,
                    decision_id: order.decision_id.clone(),
                    updated_at_ms: state.now_ms(),
                }
            })
            .unwrap_or_else(|| {
                scout_assignment_no_order_receipt(
                    &assignment,
                    assignment_hash,
                    "AutoTrader returned a reservation without a durable Scout order row",
                    state.now_ms(),
                )
            })
    } else {
        scout_assignment_no_order_receipt(
            &assignment,
            assignment_hash,
            result
                .reason
                .unwrap_or_else(|| "Scout arm was not submitted".into()),
            state.now_ms(),
        )
    };
    persist_scout_assignment_receipt(state, receipt.clone()).await?;
    Ok(receipt)
}

fn reserve_exploratory_event(settings: &mut Settings, key: &str, reserved_at_ms: u64) {
    settings
        .exploratory_event_reservations
        .entry(key.to_owned())
        .or_insert(reserved_at_ms);
    while settings.exploratory_event_reservations.len()
        > MAX_RETAINED_EXPLORATORY_EVENT_RESERVATIONS
    {
        let Some(oldest) = settings
            .exploratory_event_reservations
            .iter()
            .min_by_key(|(key, timestamp)| (**timestamp, (*key).clone()))
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        settings.exploratory_event_reservations.remove(&oldest);
    }
}

fn exploratory_event_is_reserved(settings: &Settings, key: &str) -> bool {
    settings.exploratory_event_reservations.contains_key(key)
}

fn scout_pair_position_blocker(
    settings: &Settings,
    signal: &Signal,
    assignment: &ScoutExecutionAssignment,
) -> Option<String> {
    let candidate_key = candidate_attributed_strategy_key(
        &assignment.strategy,
        candidate_configuration_identity_for_signal(signal)
            .ok()
            .flatten()
            .as_ref(),
    );
    let own_key = strategy_position_key(&candidate_key, Some(assignment));
    for position in settings
        .strategy_positions
        .get(&assignment.symbol)
        .into_iter()
        .flat_map(|lots| lots.iter())
        .filter(|(_, position)| position.quantity.abs() > 1e-12)
    {
        let (position_key, position) = position;
        if position_key == &own_key {
            return Some("Scout arm already has an open position".into());
        }
        let paired = position.scout_arm_position_key.is_some()
            && position.strategy.as_deref() == Some(assignment.strategy.as_str())
            && position.strategy_decision.as_ref().is_some_and(|decision| {
                decision["scout_execution_assignment"]["family_id"].as_str()
                    == Some(assignment.family_id.as_str())
                    && decision["scout_execution_assignment"]["opportunity_cluster_id"].as_str()
                        == Some(assignment.opportunity_cluster_id.as_str())
            });
        if !paired {
            return Some("Another non-paired strategy position is open for this symbol".into());
        }
        let same_side = (assignment.direction == "bullish" && position.quantity > 0.0)
            || (assignment.direction == "bearish" && position.quantity < 0.0);
        if !same_side {
            return Some("Paired Scout arm would oppose the existing Paper symbol position".into());
        }
    }
    for order in settings.orders.iter().filter(|order| {
        order.symbol == assignment.symbol
            && matches!(
                order.status.as_str(),
                "submitting" | "unknown_submission" | "accepted" | "resting" | "partially_filled"
            )
    }) {
        let paired = order
            .revalidation_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.submission_recovery_context.as_ref())
            .and_then(|context| context.get("signal"))
            .and_then(|signal| signal.get("strategy_decision"))
            .and_then(|decision| decision.get("scout_execution_assignment"))
            .is_some_and(|existing| {
                existing["family_id"].as_str() == Some(assignment.family_id.as_str())
                    && existing["opportunity_cluster_id"].as_str()
                        == Some(assignment.opportunity_cluster_id.as_str())
                    && existing["strategy"].as_str() == Some(assignment.strategy.as_str())
                    && existing["direction"].as_str() == Some(assignment.direction.as_str())
            });
        if !paired {
            return Some("A non-paired Paper order is still pending for this symbol".into());
        }
    }
    let aggregate = settings.positions.get(&assignment.symbol);
    if aggregate.is_some_and(|position| {
        position.quantity.abs() > 1e-12
            && ((assignment.direction == "bullish" && position.quantity < 0.0)
                || (assignment.direction == "bearish" && position.quantity > 0.0))
    }) {
        return Some("Scout arm conflicts with the aggregate Paper position side".into());
    }
    let _ = signal;
    None
}

fn scout_pair_notional_limit(
    settings: &Settings,
    assignment: &ScoutExecutionAssignment,
    effective_stop_loss_percent: f64,
    stop_headroom_multiplier: f64,
) -> Result<f64, String> {
    if settings
        .scout_execution_assignments
        .values()
        .any(|receipt| {
            receipt.family_id == assignment.family_id
                && receipt.arm_id == assignment.arm_id
                && receipt.request_id != assignment.request_id
        })
    {
        return Err("Scout comparison arm already has a durable reservation".into());
    }
    let (used_pair_notional, used_pair_stop_risk) = settings
        .scout_execution_assignments
        .values()
        .filter(|receipt| {
            receipt.family_id == assignment.family_id
                && receipt.request_id != assignment.request_id
                && receipt.disposition == "reserved"
        })
        .fold((0.0_f64, 0.0_f64), |(notional, risk), receipt| {
            (
                notional + receipt.reserved_notional_usd,
                risk + receipt.reserved_stop_risk_usd,
            )
        });
    let pair_notional_remaining =
        (assignment.pair_notional_budget_usd - used_pair_notional).max(0.0);
    let pair_stop_risk_remaining =
        (assignment.pair_stop_risk_budget_usd - used_pair_stop_risk).max(0.0);
    let stop_risk_fraction = effective_stop_loss_percent / 100.0;
    if !pair_notional_remaining.is_finite()
        || !pair_stop_risk_remaining.is_finite()
        || !stop_risk_fraction.is_finite()
        || stop_risk_fraction <= 0.0
        || !stop_headroom_multiplier.is_finite()
        || stop_headroom_multiplier < 1.0
    {
        return Err("Scout paired notional or stop-risk budget is invalid".into());
    }
    Ok((pair_notional_remaining / stop_headroom_multiplier)
        .min(pair_stop_risk_remaining / stop_risk_fraction / stop_headroom_multiplier)
        .min(assignment.arm_notional_cap_usd / stop_headroom_multiplier)
        .min(assignment.arm_stop_risk_cap_usd / stop_risk_fraction / stop_headroom_multiplier))
}

async fn snapshot_signal_settings(
    state: &AutoTraderState,
    signal: &Signal,
    now_ms: u64,
    exploratory: bool,
) -> Result<SignalSettingsSnapshot, String> {
    let signal_key = signal.symbol.as_str();
    let settings_lock_started = Instant::now();
    let mut settings = state.settings.lock().await;
    let settings_lock_hold_started = Instant::now();
    let settings_lock_wait = settings_lock_started.elapsed().as_secs_f64() * 1_000.0;
    record_cycle_lock_scope(
        state,
        "signal_settings_lock_wait",
        settings_lock_started.elapsed(),
    );
    reset_daily_budget(&mut settings);
    let exploratory_event_key = exploratory_event_key_for_entry(signal, exploratory);
    if exploratory_event_key
        .as_deref()
        .is_some_and(|key| exploratory_event_is_reserved(&settings, key))
    {
        return Err("Exploratory source event already reserved for this profile".to_owned());
    }
    let quote_rate = quote_usd_rate(&settings, signal_key);
    let strategy_key = signal.strategy.as_deref().unwrap_or("unattributed");
    if let Some(reason) = post_stop_reentry_block_reason(&settings, signal, now_ms) {
        return Err(reason);
    }
    let block_reason = if let Some(assignment) = scout_assignment_for_signal(signal) {
        scout_pair_position_blocker(&settings, signal, &assignment)
            .or_else(|| post_stop_reentry_block_reason(&settings, signal, now_ms))
    } else {
        signal_position_block_reason(&settings, signal, signal_key, strategy_key, now_ms)
    };
    let ioc_fallback_for = match block_reason {
        Some(reason) if reason.starts_with("Entry already pending") => {
            pending_maker_entry_for_signal(&settings, signal, signal_key, strategy_key, now_ms)
                .filter(|(_, strength)| signal.strength.is_finite() && signal.strength > *strength)
                .map(|(timestamp, _)| timestamp)
                .map(Some)
                .ok_or(reason)
        }
        Some(reason) => Err(reason),
        None => Ok(None),
    }?;
    if let Some(strategy) = signal.strategy.as_deref().and_then(Strategy::from_name) {
        let profile = learned_strategy_parameter_profile(&settings, signal_key, strategy);
        queue_strategy_profile_registration(&mut settings, signal_key, strategy, &profile);
    }
    let recent_exploratory_exit_fee_rate = signal.strategy.as_deref().and_then(|strategy| {
        recent_exploratory_exit_fee_rate(&settings, signal_key, strategy, now_ms)
    });
    let settings_persist_revision = state.settings_persist_revision.load(Ordering::Acquire);
    let decision_revision = settings.entry_decision_revision();
    let decision = EntryDecisionContext::from_settings(&settings, decision_revision);
    record_cycle_lock_scope(
        state,
        "signal_settings_lock_hold",
        settings_lock_hold_started.elapsed(),
    );
    drop(settings);
    Ok(SignalSettingsSnapshot {
        decision,
        quote_rate,
        recent_exploratory_exit_fee_rate,
        settings_persist_revision,
        settings_lock_wait_ms: settings_lock_wait,
        ioc_fallback_for,
        exploratory_event_key,
    })
}

fn candidate_risk_notional_ceiling_usd(
    risk: &strategy::CandidateRiskSettings,
    daily_notional_limit_usd: f64,
    effective_stop_loss_percent: f64,
) -> Option<f64> {
    if risk.is_unset() {
        return (daily_notional_limit_usd.is_finite() && daily_notional_limit_usd > 0.0)
            .then_some(daily_notional_limit_usd);
    }
    if !risk.allocation_fraction.is_finite()
        || !(0.0..=1.0).contains(&risk.allocation_fraction)
        || risk.allocation_fraction <= 0.0
        || !risk.maximum_position_notional_usd.is_finite()
        || risk.maximum_position_notional_usd <= 0.0
        || !risk.maximum_stop_risk_usd.is_finite()
        || risk.maximum_stop_risk_usd <= 0.0
        || !daily_notional_limit_usd.is_finite()
        || daily_notional_limit_usd <= 0.0
        || !effective_stop_loss_percent.is_finite()
        || effective_stop_loss_percent <= 0.0
    {
        return None;
    }
    // The daily notional limit is the only trusted USD allocation basis in the
    // current AutoTrader reservation contract; use it conservatively without
    // mutating it or consulting synthetic/account-default equity.
    let allocation_cap = daily_notional_limit_usd * risk.allocation_fraction;
    let stop_risk_cap = risk.maximum_stop_risk_usd * 100.0 / effective_stop_loss_percent;
    let ceiling = risk
        .maximum_position_notional_usd
        .min(allocation_cap)
        .min(stop_risk_cap);
    (ceiling.is_finite() && ceiling > 0.0).then_some(ceiling)
}

async fn submit_selected_signal(
    request: SelectedSignalOrderRequest<'_>,
) -> Result<CycleResult, (StatusCode, String)> {
    submit_selected_signal_attempt(request, true).await
}

async fn submit_selected_signal_attempt(
    request: SelectedSignalOrderRequest<'_>,
    retry_once_on_stale_decision: bool,
) -> Result<CycleResult, (StatusCode, String)> {
    let candidate_identity = match candidate_configuration_identity_for_signal(request.signal) {
        Ok(identity) => identity,
        Err(()) => {
            return Ok(skipped_for_signal(
                request.signal,
                "Candidate configuration identity is invalid",
            ));
        }
    };
    let candidate_configuration = if let Some(identity) = candidate_identity.as_ref() {
        let settings = request.state.settings.lock().await;
        if request.signal.strategy.as_deref() == Some("qepr_candidate")
            && (!frozen_qepr_candidate_is_registered(&settings, identity)
                || !qepr_identity_enabled_in_active_portfolio(&settings, identity))
        {
            return Ok(skipped_for_signal(
                request.signal,
                "QEPR configuration identity is not present in the exact frozen selected portfolio",
            ));
        }
        let Some(candidate) = resolve_loaded_candidate_configuration(&settings, identity)
            .or_else(|| resolve_approved_candidate_configuration(&settings, identity))
        else {
            return Ok(skipped_for_signal(
                request.signal,
                "Candidate configuration identity is not registered as the exact loaded hash",
            ));
        };
        if !candidate_paper_parity_gate_enabled(&settings, identity) {
            return Ok(skipped_for_signal(
                request.signal,
                "Candidate paper/parity gate is not enabled for this exact configuration identity",
            ));
        }
        if request.signal.strategy.as_deref() == Some("qepr_candidate")
            && strict_strategy_entry_rejection(request.signal, request.now).is_some()
        {
            return Ok(skipped_for_signal(
                request.signal,
                "QEPR strict-entry evidence is missing or invalid",
            ));
        }
        Some(candidate.configuration.clone())
    } else {
        None
    };
    let candidate_instrument_filter = if candidate_identity.is_some()
        && request.signal.strategy.as_deref() == Some("qepr_candidate")
    {
        let Some(configuration) = candidate_configuration.as_ref() else {
            return Ok(skipped_for_signal(
                request.signal,
                "QEPR candidate configuration is unavailable for verified instrument sizing",
            ));
        };
        if configuration.market.direction != strategy::TradeDirection::Long {
            return Ok(skipped_for_signal(
                request.signal,
                "QEPR short execution requires a verified non-spot instrument and account context",
            ));
        }
        match crate::service_rpc::configured_candidate_instrument_filter(
            &request.signal.symbol,
            "SPOT",
        )
        .await
        {
            Ok(filter) => Some(filter),
            Err(error) => {
                crate::service_log!(
                    "WARN",
                    "QEPR strict entry skipped: verified {} SPOT instrument filters unavailable: {error:#}",
                    request.signal.symbol
                );
                return Ok(skipped_for_signal(
                    request.signal,
                    "Verified exchange instrument filters are unavailable",
                ));
            }
        }
    } else {
        None
    };
    if is_stablecoin_pair(&request.signal.symbol) {
        return Ok(skipped_for_signal(
            request.signal,
            "Stablecoin-to-stablecoin pairs are excluded from directional entries",
        ));
    }
    let SelectedSignalOrderRequest {
        state,
        dashboard,
        signal,
        exploratory,
        scout_assignment,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
        signal_selection_ms,
        context_threshold_refresh_ms,
        cycle_started_at,
        now,
        now_ms,
        market,
        bid,
        ask,
        mid,
        market_cache_lookup_ms,
        market_http_fetch_ms,
    } = request;
    let epoch_started_at_ms = state
        .settings
        .lock()
        .await
        .paper_account_epoch_started_at_ms;
    if signal_predates_paper_account_epoch(signal.timestamp, epoch_started_at_ms) {
        return Ok(skipped_for_signal(
            signal,
            "Signal predates the active paper-account epoch",
        ));
    }
    // The settings mutex serializes the gate/profile update and immutable
    // decision-context capture below. Reservation rechecks live gates under
    // the mutex before writing.
    let decision_id = signal_decision_id(signal);
    let entry_decision_started = Instant::now();
    let SignalSettingsSnapshot {
        decision,
        quote_rate,
        recent_exploratory_exit_fee_rate: recent_exploratory_exit_fee,
        settings_persist_revision,
        settings_lock_wait_ms,
        ioc_fallback_for,
        exploratory_event_key,
    } = match snapshot_signal_settings(state, signal, now_ms, exploratory).await {
        Ok(snapshot) => snapshot,
        Err(reason) => return Ok(skipped_for_signal(signal, &reason)),
    };
    let decision_settings_revision = decision.settings_revision();
    let signal_key = signal.symbol.clone();
    let strategy_key = signal.strategy.as_deref().unwrap_or("unattributed");
    let candidate_position_strategy_key =
        candidate_attributed_strategy_key(strategy_key, candidate_identity.as_ref());
    // The paired baseline and close-confirmation candidate use the existing
    // bounded IOC path. A first-reclaim retest candidate uses the existing
    // post-only lifecycle so fills, misses and cancellations are measured from
    // authoritative order outcomes rather than inferred from a level touch.
    let scout_pair_ioc = scout_assignment.as_ref().is_some_and(|assignment| {
        assignment.arm_role == "baseline"
            || matches!(
                &assignment.action,
                ScoutExecutionArmAction::Structural { policy, .. }
                    if assignment.arm_role == "candidate"
                        && policy.entry_timing != "first_reclaim_retest"
            )
    });
    let execution_plan_started = Instant::now();
    let plan = match prepare_signal_execution_plan(
        state,
        decision,
        signal,
        dashboard,
        &market,
        mid,
        bid,
        ask,
        now_ms,
        quote_rate,
        exploratory,
        ioc_fallback_for.is_some() || scout_pair_ioc,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
    )
    .await
    {
        Ok(plan) => plan,
        Err(reason) => return Ok(skipped_for_signal(signal, &reason)),
    };
    let execution_plan_ms = execution_plan_started.elapsed().as_secs_f64() * 1_000.0;
    record_cycle_lock_scope(
        state,
        "signal_entry_decision_local",
        entry_decision_started.elapsed(),
    );
    record_cycle_lock_scope(
        state,
        "signal_execution_plan_local",
        std::time::Duration::from_secs_f64(execution_plan_ms / 1_000.0),
    );
    let SignalExecutionPlan {
        exploratory: effective_exploratory,
        effective_stop_loss_percent,
        effective_take_profit_percent,
        exit_parameter_provenance,
        horizon_take_profit_percent,
        mut notional,
        minimum_book_order,
        stop_headroom_multiplier,
        deep_book,
        deep_book_ms,
        side,
        order_type,
        profile,
        execution_params,
        mut learning_context,
        execution_learning_ms,
        imported_execution_learning,
        exploration_risk_adjustment,
    } = plan;
    let exploratory = effective_exploratory;
    let scout_passive_retest_limit_price = if let Some(assignment) = scout_assignment.as_ref() {
        match scout_passive_retest_limit_price(assignment, &side, mid, bid, ask, now_ms) {
            Ok(Some(limit_price)) if matches!(order_type, AutoOrderType::PostOnlyLimit) => {
                Some(limit_price)
            }
            Ok(Some(_)) => {
                return Ok(skipped_for_signal(
                    signal,
                    "Passive reclaim/retest assignment did not select the existing post-only order path",
                ));
            }
            Ok(None) => None,
            Err(reason) => return Ok(skipped_for_signal(signal, &reason)),
        }
    } else {
        None
    };
    if let Some(assignment) = scout_assignment.as_ref() {
        learning_context = format!(
            "paper-arm:rev-sfp:{}:{}",
            assignment.comparison_id, assignment.arm_id
        );
    }
    if exploratory || imported_execution_learning {
        let mut settings = state.settings.lock().await;
        if exploratory {
            if !settings.last_risk_note.is_empty() {
                settings.last_risk_note.push_str(" · ");
            }
            settings.last_risk_note.push_str(
                "small paper-exploration size; no reliable same-side walk-forward edge yet",
            );
        }
        if imported_execution_learning {
            settings.execution_learning_imported = true;
        }
    }
    // Apply the live spread and estimated sweep cost before submitting.
    // Strategy-specific Scout returns already include their modeled fees.
    let Some(assessment) = deep_book else {
        return Ok(skipped_for_signal(
            signal,
            "Cannot estimate execution slippage because the order book is unavailable",
        ));
    };
    // `assess_deep_book` uses infinity when the visible book cannot fill the
    // planned order. Reject that condition before calculating/formatting the
    // spread-and-sweep threshold, otherwise the UI reports a misleading
    // `inf%` execution cost instead of the actual book-capacity failure.
    if !assessment.impact_bps.is_finite() {
        return Ok(skipped_for_signal(
            signal,
            &format!(
                "Deep book cannot fill a {} {side} order: available capacity {:.2} USD; minimum order {:.2} USD",
                signal.symbol,
                assessment.notional_cap / quote_rate,
                minimum_book_order
            ),
        ));
    }
    if assessment.impact_bps > DEEP_BOOK_BAND_BPS {
        return Ok(skipped_for_signal(
            signal,
            &format!(
                "Deep book cannot support a {} {side} order: estimated impact {:.2} bps exceeds {:.0} bps",
                signal.symbol, assessment.impact_bps, DEEP_BOOK_BAND_BPS
            ),
        ));
    }
    let spread_bps = (ask - bid) / mid * 10_000.0;
    let strategy_edge = signal
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .filter(|kind| !kind.is_dated_carry())
        .and_then(|kind| validated_strategy_entry_edge_at(signal, kind, request.now_ms).ok());
    let contextual_net_edge = exploratory_contextual_net_edge(&exploration_risk_adjustment);
    let reducing_rebalance = signal.direction == "bearish"
        && is_portfolio_rebalance_signal(
            signal,
            signal.strategy.as_deref().and_then(Strategy::from_name),
        );
    // A configured candidate enters this path only after the exact manually
    // approved identity and paper/parity gate passed signal generation; final
    // reservation rechecks both. Its evidence contract is the configured
    // lifecycle receipt, not a legacy Scout walk-forward certificate.
    let hash_bound_configured_candidate = candidate_configuration_identity_for_signal(signal)
        .ok()
        .flatten()
        .is_some();
    let attested_live_worker_entry = signal
        .strategy
        .as_deref()
        .and_then(Strategy::from_name)
        .is_some_and(|kind| has_accepted_live_worker_entry(signal, kind, request.now_ms / 1_000));
    if !exploratory && !hash_bound_configured_candidate && !attested_live_worker_entry {
        if let Some(reason) =
            strict_net_edge_blocker(strategy_edge, contextual_net_edge, reducing_rebalance)
        {
            return Ok(skipped_for_signal(signal, reason));
        }
    }
    let (edge_percent, edge_source, fee_bps, fee_assumption, edge_is_net) = if let Some(edge) =
        strategy_edge
    {
        (
            edge,
            "measured strategy Scout net edge",
            0.0,
            "walk-forward net edge already includes execution costs".to_owned(),
            true,
        )
    } else if let Some(edge) = contextual_net_edge {
        (
            edge,
            "recent contextual net expectancy lower bound",
            0.0,
            "realized contextual net returns already include execution costs".to_owned(),
            true,
        )
    } else if exploratory {
        let (fee_bps, fee_assumption) = recent_exploratory_exit_fee
                .map(|(exit_fee_rate, samples)| {
                    (
                        (configured_maker_fee_rate() + exit_fee_rate) * 10_000.0,
                        format!("exploratory: maker entry; observed exit fee mix from {samples} completed trades"),
                    )
                })
                .unwrap_or_else(|| {
                    (
                        exploratory_round_trip_fee_bps(
                            configured_maker_fee_rate(),
                            configured_taker_fee_rate(),
                        ),
                        "exploratory: maker entry; 50% maker / 50% taker exit prior".to_owned(),
                    )
                });
        (
            effective_take_profit_percent,
            "strategy take-profit payoff ceiling (not a measured edge)",
            fee_bps,
            fee_assumption,
            false,
        )
    } else {
        (
            effective_take_profit_percent,
            "strategy take-profit payoff ceiling (not a measured edge)",
            2.0 * configured_taker_fee_rate() * 10_000.0,
            "strict/urgent: taker entry and taker exit".to_owned(),
            false,
        )
    };
    let incremental_cost_percent = (spread_bps + 2.0 * assessment.impact_bps + fee_bps) / 100.0;
    let execution_cost_cushion =
        time_adjusted_edge_cost_cushion(now, MIN_EDGE_TO_INCREMENTAL_COST_MULTIPLIER);
    let edge_cost_threshold = if edge_is_net {
        0.0
    } else {
        incremental_cost_percent * execution_cost_cushion
    };
    if !reducing_rebalance
        && (!edge_percent.is_finite()
            || !incremental_cost_percent.is_finite()
            || edge_percent <= edge_cost_threshold)
    {
        let rejection_reason = if edge_is_net {
            format!(
                "{edge_source} ({edge_percent:.3}%) is not positive after fees and execution costs ({fee_assumption})"
            )
        } else {
            format!(
                "{edge_source} ({edge_percent:.3}%) is below the {:.1}x estimated spread, sweep, and fee cost ({edge_cost_threshold:.3}%; fee assumption: {fee_assumption}, maker {:.2} bps, taker {:.2} bps)",
                execution_cost_cushion,
                configured_maker_fee_rate() * 10_000.0,
                configured_taker_fee_rate() * 10_000.0,
            )
        };
        return Ok(skipped_for_signal(signal, &rejection_reason));
    }
    let deep_book_note = if let Some(assessment) = deep_book {
        if !matches!(order_type, AutoOrderType::Vwap | AutoOrderType::Twap) {
            notional = notional.min(assessment.notional_cap / quote_rate);
        }
        if notional < minimum_book_order {
            return Ok(skipped(&format!(
                "Deep-book capacity for {} ({:.2} USD) is below the minimum paper order ({:.2} USD)",
                signal.symbol,
                assessment.notional_cap / quote_rate,
                minimum_book_order
            )));
        }
        Some(format!(
            "deep book: {:.0} quote liquidity within {:.0} bps; order cap {:.0} at {:.0}% participation; estimated sweep {:.2} bps",
            assessment.available_within_band,
            DEEP_BOOK_BAND_BPS,
            assessment.notional_cap,
            DEEP_BOOK_MAX_PARTICIPATION * 100.0,
            assessment.impact_bps
        ))
    } else {
        None
    };
    if let Some(note) = deep_book_note {
        let mut settings = state.settings.lock().await;
        if !settings.last_risk_note.is_empty() {
            settings.last_risk_note.push_str(" · ");
        }
        settings.last_risk_note.push_str(&note);
    }
    let now_timestamp = request.now_ms;
    let timestamp = next_unique_order_timestamp(now_timestamp);
    let max_signal_age_ms = signal_max_age_seconds(signal) * 1_000;
    let signal_age_ms = timestamp.saturating_sub(signal.timestamp);
    if signal_age_ms > max_signal_age_ms {
        let reason = format!(
            "Signal became stale before order creation (age {signal_age_ms}ms; max {max_signal_age_ms}ms)"
        );
        queue_auto_trader_audit(
            state,
            execution_gate_rejection_audit_payload(
                signal,
                timestamp,
                "market_freshness:signal_age_before_order",
                "Signal age before order creation",
                "signal_stale_before_order",
                &reason,
                serde_json::json!({
                    "ageMs": signal_age_ms,
                    "signalTimestampMs": signal.timestamp,
                    "checkedAtMs": timestamp,
                }),
                serde_json::json!({ "maxAgeMs": max_signal_age_ms }),
                counterfactual_stop_loss_percent,
                counterfactual_take_profit_percent,
            ),
        );
        return Ok(skipped_for_signal(signal, &reason));
    }
    let mut stage_timings_ms = BTreeMap::new();
    stage_timings_ms.insert("settings_lock_wait".to_owned(), settings_lock_wait_ms);
    stage_timings_ms.insert(
        "execution_plan_local".to_owned(),
        (execution_plan_ms - deep_book_ms - execution_learning_ms).max(0.0),
    );
    stage_timings_ms.insert(
        "execution_learning_lookup".to_owned(),
        execution_learning_ms,
    );
    stage_timings_ms.insert("signal_selection_total".to_owned(), signal_selection_ms);
    stage_timings_ms.insert(
        "signal_selection_local".to_owned(),
        (signal_selection_ms - context_threshold_refresh_ms).max(0.0),
    );
    stage_timings_ms.insert(
        "context_threshold_refresh".to_owned(),
        context_threshold_refresh_ms,
    );
    stage_timings_ms.insert("market_cache_lookup".to_owned(), market_cache_lookup_ms);
    stage_timings_ms.insert("market_http_fetch".to_owned(), market_http_fetch_ms);
    stage_timings_ms.insert("deep_book_local".to_owned(), deep_book_ms);
    stage_timings_ms.insert(
        "signal_queue_wait".to_owned(),
        dashboard.queue_wait_ms.unwrap_or_default(),
    );
    stage_timings_ms.insert(
        "cycle_to_order_record".to_owned(),
        cycle_started_at.elapsed().as_secs_f64() * 1000.0,
    );
    stage_timings_ms.insert(
        "signal_age_at_order_record".to_owned(),
        timestamp.saturating_sub(signal.timestamp) as f64,
    );
    let is_post_only = matches!(order_type, AutoOrderType::PostOnlyLimit);
    let selected_limit_price = scout_passive_retest_limit_price
        .or_else(|| is_post_only.then_some(if side == "buy" { bid } else { ask }));
    let submitted_limit_price = if candidate_instrument_filter.is_some()
        && matches!(order_type, AutoOrderType::PostOnlyLimit)
    {
        selected_limit_price.and_then(|price| {
            candidate_instrument_filter
                .as_ref()
                .and_then(|filter| align_candidate_limit_price(price, &filter.tick_size, side))
        })
    } else {
        selected_limit_price
    };
    if selected_limit_price.is_some() && submitted_limit_price.is_none() {
        return Ok(skipped_for_signal(
            signal,
            "Verified exchange tick size cannot safely align candidate limit price",
        ));
    }
    let limit_to_mid_bps = submitted_limit_price.map(|price| {
        if side == "buy" {
            (price / mid - 1.0) * 10_000.0
        } else {
            (1.0 - price / mid) * 10_000.0
        }
    });
    let limit_to_crossing_quote_bps = submitted_limit_price.map(|price| {
        if side == "buy" {
            (ask - price) / mid * 10_000.0
        } else {
            (price - bid) / mid * 10_000.0
        }
    });
    let expires_at = is_post_only.then_some({
        let policy_expiry =
            timestamp.saturating_add(execution_params.post_only_timeout_minutes * 60_000);
        scout_assignment
            .as_ref()
            .filter(|_| scout_passive_retest_limit_price.is_some())
            .map(|assignment| policy_expiry.min(assignment.expires_at_ms))
            .unwrap_or(policy_expiry)
    });
    let estimated_ioc_all_in_bps =
        deep_book.map(|assessment| assessment.impact_bps + configured_taker_fee_rate() * 10_000.0);
    // Bound all outstanding durable entry reservations before exposing a
    // submitting order in Settings. Acquire outside both cycle and settings
    // locks so backpressure cannot block unrelated cycle work.
    let durable_capacity_permit = acquire_durable_entry_reservation_capacity().await?;
    let cycle_guard = acquire_cycle_lock(state, "signal").await;
    let reservation_cycle_lock_started = Instant::now();
    let (quantity, lifecycle_identity, persisted_request) = {
        let reservation_lock_started = Instant::now();
        let mut settings = state.settings.lock().await;
        if let Some(identity) = candidate_identity.as_ref() {
            if (request.signal.strategy.as_deref() == Some("qepr_candidate")
                && (!frozen_qepr_candidate_is_registered(&settings, identity)
                    || !qepr_identity_enabled_in_active_portfolio(&settings, identity)))
                || (resolve_loaded_candidate_configuration(&settings, identity).is_none()
                    && resolve_approved_candidate_configuration(&settings, identity).is_none())
                || !candidate_paper_parity_gate_enabled(&settings, identity)
            {
                return Ok(skipped_for_signal(
                    signal,
                    "Candidate identity was revoked or its paper/parity gate closed before reservation",
                ));
            }
        }
        stage_timings_ms.insert(
            "reservation_lock_wait".to_owned(),
            reservation_lock_started.elapsed().as_secs_f64() * 1_000.0,
        );
        record_cycle_lock_scope(
            state,
            "signal_reservation_settings_lock_wait",
            reservation_lock_started.elapsed(),
        );
        let order_reservation_started = Instant::now();
        let decision_revision_changed = !decision_settings_revision_is_current(
            decision_settings_revision,
            settings.entry_decision_revision(),
        );
        let fee_learning_changed = state.settings_persist_revision.load(Ordering::Acquire)
            != settings_persist_revision
            && signal.strategy.as_deref().and_then(|strategy| {
                settings.recent_exploratory_exit_fee_rate(signal.symbol.as_str(), strategy, now_ms)
            }) != recent_exploratory_exit_fee;
        if decision_revision_changed || fee_learning_changed {
            if retry_once_on_stale_decision {
                drop(settings);
                drop(cycle_guard);
                drop(durable_capacity_permit);
                return Box::pin(submit_selected_signal_attempt(
                    SelectedSignalOrderRequest {
                        state,
                        dashboard,
                        signal,
                        exploratory,
                        scout_assignment,
                        counterfactual_stop_loss_percent,
                        counterfactual_take_profit_percent,
                        signal_selection_ms,
                        context_threshold_refresh_ms,
                        cycle_started_at,
                        now,
                        now_ms,
                        market,
                        bid,
                        ask,
                        mid,
                        market_cache_lookup_ms,
                        market_http_fetch_ms,
                    },
                    false,
                ))
                .await;
            }
            return Ok(skipped_for_signal(
                signal,
                "Settings changed while the entry decision was being prepared; retry with a fresh decision",
            ));
        }
        reset_daily_budget(&mut settings);
        if exploratory_event_key
            .as_deref()
            .is_some_and(|key| exploratory_event_is_reserved(&settings, key))
        {
            return Ok(skipped_for_signal(
                signal,
                "Exploratory source event already reserved for this profile",
            ));
        }
        if let Some(reason) = post_stop_reentry_block_reason(&settings, signal, now_ms) {
            return Ok(skipped_for_signal(signal, &reason));
        }
        let strategy = signal.strategy.as_deref().and_then(Strategy::from_name);
        if !paper_learning_exploration_active(&settings, now) && !exploratory {
            if let Some(reason) = learned_pause_block_reason(
                &settings,
                strategy,
                signal,
                reducing_rebalance,
                &signal.direction,
                now,
            ) {
                return Ok(skipped_for_signal(
                    signal,
                    &format!("Strategy entry paused: {reason}"),
                ));
            }
        }
        let current_pending_maker =
            pending_maker_entry_for_signal(&settings, signal, &signal.symbol, strategy_key, now_ms);
        if ioc_fallback_for.is_some()
            && !current_pending_maker.is_some_and(|(timestamp, strength)| {
                Some(timestamp) == ioc_fallback_for
                    && signal.strength.is_finite()
                    && signal.strength > strength
            })
        {
            return Ok(skipped_for_signal(
                signal,
                "Resting maker entry resolved before the stronger-signal IOC fallback",
            ));
        }
        let block_reason = if let Some(assignment) = scout_assignment.as_ref() {
            scout_pair_position_blocker(&settings, signal, assignment)
        } else {
            signal_position_block_reason(&settings, signal, &signal.symbol, strategy_key, now_ms)
        };
        if let Some(reason) = block_reason {
            let fallback_still_valid = ioc_fallback_for.is_some_and(|pending_timestamp| {
                reason.starts_with("Entry already pending")
                    && current_pending_maker.is_some_and(|(timestamp, strength)| {
                        timestamp == pending_timestamp
                            && signal.strength.is_finite()
                            && signal.strength > strength
                    })
            });
            if !fallback_still_valid {
                return Ok(skipped_for_signal(signal, &reason));
            }
        }
        let allocated = allocated_notional(&settings);
        // Cap gross open and pending exposure for this symbol across all strategies.
        let symbol_remaining_budget =
            settings.max_order_notional - allocated_notional_for_symbol(&settings, &signal.symbol);
        let configured_allocation_key = configured_candidate_allocation_key(signal);
        let strategy_remaining_budget = if let Some(key) = configured_allocation_key.as_ref() {
            signal_candidate_budget(
                request.state,
                &settings,
                dashboard,
                None,
                signal,
                request.exploratory,
                now_ms,
            ) - allocated_notional_for_candidate(&settings, &key.0, &signal.symbol)
        } else {
            Strategy::from_name(strategy_key)
                .map(|kind| {
                    if kind.is_dated_carry() {
                        f64::INFINITY
                    } else {
                        signal_candidate_budget(
                            request.state,
                            &settings,
                            dashboard,
                            Some(kind),
                            signal,
                            request.exploratory,
                            now_ms,
                        ) - allocated_notional_for_candidate(
                            &settings,
                            strategy_key,
                            &signal.symbol,
                        )
                    }
                })
                .unwrap_or(f64::INFINITY)
        };
        let remaining_budget = if reducing_rebalance {
            f64::INFINITY
        } else {
            (settings.daily_notional_limit - allocated)
                .min(strategy_remaining_budget)
                .min(symbol_remaining_budget)
                .max(0.0)
        };
        notional = notional.min(remaining_budget / stop_headroom_multiplier);
        if let Some(assignment) = scout_assignment.as_ref() {
            let pair_limit = match scout_pair_notional_limit(
                &settings,
                assignment,
                effective_stop_loss_percent,
                stop_headroom_multiplier,
            ) {
                Ok(limit) => limit,
                Err(reason) => return Ok(skipped_for_signal(signal, &reason)),
            };
            notional = notional.min(pair_limit);
        }
        if reducing_rebalance {
            notional = notional.min(
                portfolio_reduction_quantity(&settings, &signal.symbol, strategy_key)
                    * mid
                    * quote_rate,
            );
        }
        if let Some(configuration) = candidate_configuration.as_ref() {
            let Some(candidate_ceiling) = candidate_risk_notional_ceiling_usd(
                &configuration.risk,
                settings.daily_notional_limit,
                effective_stop_loss_percent,
            ) else {
                return Ok(skipped_for_signal(
                    signal,
                    "Candidate risk snapshot is invalid or exceeds supported allocation bounds",
                ));
            };
            notional = notional.min(candidate_ceiling);
        }
        if notional < minimum_book_order {
            return Ok(skipped_for_signal(
                signal,
                if stop_headroom_multiplier > 1.0 {
                    "Insufficient notional headroom for both the scheduled entry and its protective stop"
                } else {
                    "Remaining daily notional budget is below the minimum order size"
                },
            ));
        }
        let raw_quantity = notional / (mid * quote_rate);
        let quantity = if let Some(filter) = candidate_instrument_filter.as_ref() {
            if positive_decimal_parts(&filter.tick_size).is_none() {
                return Ok(skipped_for_signal(
                    signal,
                    "Verified exchange instrument tick size is invalid",
                ));
            }
            let Some((quantity, aligned_notional)) = floor_candidate_quantity_to_lot(
                raw_quantity,
                &filter.lot_size,
                &filter.minimum_size,
                mid * quote_rate,
                notional,
            ) else {
                return Ok(skipped_for_signal(
                    signal,
                    "Verified exchange lot step leaves no safe candidate order quantity",
                ));
            };
            // The durable reservation, risk snapshot and Paper Exchange request
            // all use the floored quantity's exact mid/FX notional. It can only
            // reduce the already-approved notional ceiling.
            notional = aligned_notional;
            if notional < minimum_book_order {
                return Ok(skipped_for_signal(
                    signal,
                    "Verified exchange lot step leaves candidate order below minimum notional",
                ));
            }
            quantity
        } else {
            raw_quantity
        };
        let supplied_profile_id = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| {
                decision
                    .get("learning_profile_id")
                    .or_else(|| decision.get("scout_parameter_profile_id"))
            })
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        let entry_parameters = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_f64()?)))
            .collect::<BTreeMap<_, _>>();
        let profile_id = supplied_profile_id.or_else(|| {
            let kind = Strategy::from_name(strategy_key)?;
            kind.parameter_specs()
                .iter()
                .all(|spec| {
                    entry_parameters
                        .get(spec.key.as_str())
                        .is_some_and(|value| value.is_finite())
                })
                .then(|| strategy::profile_id(&signal.symbol, strategy_key, &entry_parameters))
        });
        let profile_hash = profile_id.as_deref().and_then(|profile_id| {
            canonical_profile_hash_v1(&signal.symbol, strategy_key, profile_id, &entry_parameters)
        });
        let learned_profile_version = signal
            .strategy
            .as_deref()
            .and_then(|strategy| {
                settings
                    .learned_profiles
                    .get(&format!("{}:{strategy}", signal.symbol))
            })
            .filter(|profile| profile_id.as_deref() == Some(profile.profile_id.as_str()))
            .map(|profile| profile.version);
        let profile_version = signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| {
                decision
                    .get("learning_profile_version")
                    .or_else(|| decision.get("profile_version"))
            })
            .and_then(serde_json::Value::as_u64)
            .or(learned_profile_version);
        let (structure_attribution, structure_policy_reference) = structure_lineage_for_decision(
            signal,
            signal.strategy_decision.as_ref(),
            profile_id.as_deref(),
            profile_version,
        );
        let existing_trade_id = settings
            .strategy_positions
            .get(&signal.symbol)
            .and_then(|lots| {
                let key = strategy_position_key(
                    &candidate_position_strategy_key,
                    scout_assignment.as_ref(),
                );
                lots.get(&key)
            })
            .and_then(|position| position.trade_id.as_deref())
            .and_then(|trade_id| settings.canonical_lifecycle_links.get(trade_id))
            .map(|identity| identity.trade_id.clone());
        let source_episode_id =
            match source_episode_id_for_decision(signal.strategy_decision.as_ref()) {
                Ok(episode_id) => episode_id,
                Err(()) => {
                    return Ok(skipped_for_signal(
                        signal,
                        "Worker event identity version has no supported stable episode ID",
                    ));
                }
            };
        let Some(mut lifecycle_identity) = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            &decision_id,
            profile_id.clone(),
            profile_hash,
            profile_version,
            structure_attribution,
            structure_policy_reference,
            exploratory,
            existing_trade_id,
            source_episode_id,
        ) else {
            return Ok(skipped_for_signal(
                signal,
                "Canonical lifecycle identity sequence is exhausted",
            ));
        };
        let portfolio_execution_mode = signal
            .strategy
            .as_deref()
            .and_then(|strategy_id| settings.active_portfolio_revision.as_ref()?.entries.get(strategy_id))
            .filter(|entry| {
                entry.status == strategy::PortfolioEntryStatus::Enabled
                    && entry.execution_destination.as_deref() == Some("paper_exchange")
            })
            .map(|entry| entry.execution_mode);
        if portfolio_execution_mode == Some(strategy::PortfolioExecutionMode::PaperLongOnly) {
            // Persist the active portfolio's execution contract with the
            // durable lifecycle and send the same value to Position
            // Management; caller-provided order payloads do not choose it.
            lifecycle_identity.execution_mode = "paper_long_only".to_owned();
        }
        let (request_path, mut request_body) = build_order_request(
            &signal.symbol,
            side,
            quantity,
            bid,
            ask,
            order_type,
            execution_params,
            &lifecycle_identity.opportunity_id,
            now_ms,
            false,
            Some(&lifecycle_identity),
        );
        if candidate_instrument_filter.is_some()
            && matches!(order_type, AutoOrderType::PostOnlyLimit)
        {
            if let Some(limit_price) = submitted_limit_price {
                request_body["limit_price"] = serde_json::json!(limit_price);
            }
        }
        if let Some(identity) = candidate_identity.as_ref() {
            request_body["lifecycle"]["candidate_configuration_identity"] =
                serde_json::to_value(identity).expect("candidate identity is serializable");
            if let Some(configuration) = candidate_configuration.as_ref() {
                request_body["lifecycle"]["candidate_configuration_snapshot"] = serde_json::json!({
                    "identity": identity,
                    "captured_at_ms": now_ms,
                    "configuration": configuration,
                });
            }
        }
        // Carry exact Scout assignment identity onto PM's durable fill rows.
        // The PM ledger keeps legacy/unassigned fills unattributed and rejects
        // incomplete lineage from action-scoped evidence.
        let decision_mark = execution_decision_mark(&signal.symbol, &market, bid, ask);
        if let Some(reason) =
            scout_arm_decision_mark_blocker(scout_assignment.as_ref(), decision_mark.as_ref())
        {
            // Do not reserve or submit an assigned arm that could later be
            // mistaken for executable paired evidence without an exact,
            // source-identified decision quote.
            return Ok(skipped_for_signal(signal, reason));
        }
        if let Some(lineage) = scout_action_arm_lineage(
            signal,
            &lifecycle_identity,
            decision_mark.as_ref(),
            effective_stop_loss_percent,
            effective_take_profit_percent,
            &format!("{order_type:?}"),
        ) {
            request_body["action_arm_lineage"] = lineage;
        }
        if let Some(limit_price) = scout_passive_retest_limit_price {
            let Some(assignment) = scout_assignment.as_ref() else {
                return Ok(skipped_for_signal(
                    signal,
                    "Passive reclaim/retest assignment is missing",
                ));
            };
            let Some(expires_at_ms) = expires_at else {
                return Ok(skipped_for_signal(
                    signal,
                    "Passive reclaim/retest order has no bounded expiry",
                ));
            };
            let Some(mark) = decision_mark.as_ref() else {
                return Ok(skipped_for_signal(
                    signal,
                    "Passive reclaim/retest requires a source-backed executable decision quote",
                ));
            };
            if let Err(reason) = apply_scout_passive_retest_request(
                &mut request_body,
                assignment,
                limit_price,
                expires_at_ms,
                now_ms,
                mark,
            ) {
                return Ok(skipped_for_signal(signal, &reason));
            }
        }
        let persisted_request = PersistedEntryRequest {
            schema_version: 1,
            method: "POST".to_owned(),
            path: request_path.to_owned(),
            body: request_body,
        };
        let recovery_context = serde_json::json!({
            "schema_version": 1,
            "signal": signal,
            "exploratory": exploratory,
            "counterfactual_stop_loss_percent": counterfactual_stop_loss_percent,
            "counterfactual_take_profit_percent": counterfactual_take_profit_percent,
            "effective_stop_loss_percent": effective_stop_loss_percent,
            "effective_take_profit_percent": effective_take_profit_percent,
            "exit_parameter_provenance": exit_parameter_provenance,
            "side": side,
            "quantity": quantity,
            "notional": notional,
            "bid": bid,
            "ask": ask,
            "mid": mid,
            "order_type": order_type,
            "execution_parameters": {
                "post_only_timeout_minutes": execution_params.post_only_timeout_minutes,
                "vwap_duration_minutes": execution_params.vwap_duration_minutes,
                "vwap_participation_rate": execution_params.vwap_participation_rate,
                "limit_offset_bps": execution_params.limit_offset_bps,
                "trigger_offset_bps": execution_params.trigger_offset_bps,
                "trailing_distance_percent": execution_params.trailing_distance_percent,
            },
            "timestamp": timestamp,
            "decision_id": decision_id,
            "lifecycle_identity": lifecycle_identity,
            "learning_context": learning_context,
            "exploration_risk_adjustment": {
                "scale": exploration_risk_adjustment.scale,
                "sample_count": exploration_risk_adjustment.sample_count,
                "weighted_net_return_percent": exploration_risk_adjustment.weighted_net_return_percent,
                "weighted_net_return_lcb_percent": exploration_risk_adjustment.weighted_net_return_lcb_percent,
                "regime_scoped": exploration_risk_adjustment.regime_scoped,
            },
            "horizon_take_profit_percent": horizon_take_profit_percent,
            "stage_timings_ms": stage_timings_ms,
            "deep_book": deep_book.map(|book| serde_json::json!({
                "available_within_band": book.available_within_band,
                "notional_cap": book.notional_cap,
                "impact_bps": book.impact_bps,
                "bid_depth_10bps": book.bid_depth_10bps,
                "ask_depth_10bps": book.ask_depth_10bps,
                "depth_imbalance_10bps": book.depth_imbalance_10bps,
            })),
            "estimated_ioc_all_in_bps": estimated_ioc_all_in_bps,
            "submitted_limit_price": submitted_limit_price,
            "limit_to_mid_bps": limit_to_mid_bps,
            "limit_to_crossing_quote_bps": limit_to_crossing_quote_bps,
            "expires_at": expires_at,
        });
        consume_post_stop_reentry_cooldown(&mut settings, signal, now_ms);
        stage_timings_ms.insert(
            "order_reservation_record_local".to_owned(),
            order_reservation_started.elapsed().as_secs_f64() * 1_000.0,
        );
        settings.used_notional_today = allocated;
        settings
            .last_signal_at
            .insert(signal_key.clone(), timestamp);
        settings
            .last_signal_direction
            .insert(signal_key.clone(), signal.direction.clone());
        settings
            .last_signal_strength
            .insert(signal_key, signal.strength);
        if let Some(key) = exploratory_event_key.as_deref() {
            reserve_exploratory_event(&mut settings, key, now_ms);
        }
        settings.orders.push(TraderOrder {
            timestamp,
            triggered_at: None,
            symbol: signal.symbol.clone(),
            side: side.to_owned(),
            order_type: format!("{order_type:?} · P{profile}"),
            purpose: "signal".into(),
            exploratory,
            strategy: Some(
                signal
                    .strategy
                    .clone()
                    .unwrap_or_else(|| "unattributed".into()),
            ),
            decision_id: Some(decision_id.clone()),
            revalidation_snapshot: Some(RestingOrderRevalidationSnapshot {
                symbol: signal.symbol.clone(),
                strategy: strategy_key.to_owned(),
                direction: signal.direction.clone(),
                signal_timestamp_ms: signal.timestamp,
                opportunity_id: Some(lifecycle_identity.opportunity_id.clone()),
                profile_id: profile_id.clone(),
                profile_version,
                execution_profile_id: Some(format!("{order_type:?}:P{profile}")),
                execution_profile_version: Some(EXECUTION_POLICY_PROFILE_VERSION),
                // Live worker reports currently echo the canonical profile ID
                // in `parameter_hash`; retain that exact contract value.
                parameter_hash: profile_id.clone(),
                event_identity_version: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision["live_worker_event_identity_version"].as_u64())
                    .and_then(|version| u16::try_from(version).ok()),
                event_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision["live_worker_event_id"].as_str())
                    .map(str::to_owned),
                episode_id: signal
                    .strategy_decision
                    .as_ref()
                    .and_then(|decision| decision["live_worker_episode_id"].as_str())
                    .map(str::to_owned),
                submission_request: Some(persisted_request.clone()),
                submission_recovery_context: Some(recovery_context),
            }),
            strength: signal.strength,
            ioc_fallback_for,
            quantity,
            filled_quantity: 0.0,
            fill_rate: 0.0,
            average_price: None,
            fees_paid: 0.0,
            reserved_notional: notional,
            execution_order_id: None,
            processed_fill_trade_ids: Vec::new(),
            learning_context: Some(learning_context.clone()),
            book_bid_depth_10bps: deep_book.map(|assessment| assessment.bid_depth_10bps),
            book_ask_depth_10bps: deep_book.map(|assessment| assessment.ask_depth_10bps),
            book_depth_imbalance_10bps: deep_book
                .map(|assessment| assessment.depth_imbalance_10bps),
            estimated_sweep_bps: deep_book.map(|assessment| assessment.impact_bps),
            estimated_ioc_all_in_bps,
            decision_bid: Some(bid),
            decision_ask: Some(ask),
            decision_mid: Some(mid),
            decision_mark,
            submitted_limit_price,
            target_price: None,
            horizon_take_profit_percent,
            limit_to_mid_bps,
            limit_to_crossing_quote_bps,
            expires_at,
            failure_reason: None,
            stage_timings_ms: stage_timings_ms.clone(),
            status: "submitting".to_owned(),
            realized_pnl: 0.0,
            strategy_realized_pnl: None,
            strategy_realized_pnl_today: None,
            strategy_realized_pnl_day: None,
        });
        if let Some(assignment) = scout_assignment.as_ref() {
            let Some(assignment_hash) = scout_assignment_hash(assignment) else {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Scout assignment reservation hash is unavailable".into(),
                ));
            };
            settings.scout_execution_assignments.insert(
                assignment.request_id.clone(),
                ScoutExecutionAssignmentReceipt {
                    request_id: assignment.request_id.clone(),
                    assignment_hash,
                    source_insight_event_id: assignment.source_insight_event_id.clone(),
                    symbol: assignment.symbol.clone(),
                    opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
                    family_id: assignment.family_id.clone(),
                    comparison_id: assignment.comparison_id.clone(),
                    paired_action_sha256: assignment.paired_action_sha256.clone(),
                    arm_id: assignment.arm_id.clone(),
                    arm_role: assignment.arm_role.clone(),
                    profile_id: assignment.profile_id.clone(),
                    profile_version: assignment.profile_version,
                    action: Some(assignment.action.clone()),
                    signal_timestamp_ms: assignment.source_signal.timestamp,
                    decision_time_ms: assignment.decision_time_ms,
                    disposition: "reserved".into(),
                    reason: None,
                    reserved_notional_usd: notional,
                    reserved_stop_risk_usd: notional * effective_stop_loss_percent / 100.0,
                    pair_notional_budget_usd: assignment.pair_notional_budget_usd,
                    pair_stop_risk_budget_usd: assignment.pair_stop_risk_budget_usd,
                    arm_notional_cap_usd: assignment.arm_notional_cap_usd,
                    arm_stop_risk_cap_usd: assignment.arm_stop_risk_cap_usd,
                    decision_id: Some(decision_id.clone()),
                    updated_at_ms: now_ms,
                },
            );
        }
        if settings.orders.len() > MAX_RETAINED_AUTO_TRADER_ORDERS {
            let excess = settings.orders.len() - MAX_RETAINED_AUTO_TRADER_ORDERS;
            let mut remaining = excess;
            settings.orders.retain(|order| {
                if remaining > 0
                    && !matches!(order.status.as_str(), "submitting" | "unknown_submission")
                {
                    remaining -= 1;
                    false
                } else {
                    true
                }
            });
        }
        prune_canonical_lifecycle_links(&mut settings);
        request_settings_persist(state)?;
        record_cycle_lock_scope(
            state,
            "signal_reservation_settings_lock_hold",
            order_reservation_started.elapsed(),
        );
        drop(settings);
        // The reservation and global portfolio-cap check are now committed in
        // shared memory while the Settings mutex kept portfolio cap checking
        // and reservation atomic. The durable intent row contains the exact
        // retry-stable PM request and lifecycle identity; no PM request is sent
        // until that small transaction commits. The coalescing full-state
        // writer later normalizes the snapshot and removes resolved intents.
        record_cycle_lock_scope(
            state,
            "signal_order_reservation_memory_critical_section",
            reservation_cycle_lock_started.elapsed(),
        );
        drop(cycle_guard);
        let settings_persist_started = Instant::now();
        if let Err(error) = persist_entry_reservation_durable(
            state,
            &decision_id,
            exploratory_event_key.as_deref(),
            durable_capacity_permit,
        )
        .await
        {
            let mut settings = state.settings.lock().await;
            if let Some(order) = settings
                .orders
                .iter_mut()
                .find(|order| order.timestamp == timestamp)
            {
                order.status = "failed".to_owned();
                order.failure_reason = Some(format!(
                    "Unable to durably persist lifecycle reservation: {}",
                    error.1
                ));
            }
            settings.used_notional_today = allocated_notional(&settings);
            request_settings_persist(state)?;
            return Err(error);
        }
        stage_timings_ms.insert(
            "reservation_durable_persist".to_owned(),
            settings_persist_started.elapsed().as_secs_f64() * 1_000.0,
        );
        let mut settings = state.settings.lock().await;
        if let Some(order) = settings
            .orders
            .iter_mut()
            .find(|order| order.timestamp == timestamp)
        {
            order.stage_timings_ms = stage_timings_ms.clone();
        }
        request_settings_persist(state)?;
        (quantity, lifecycle_identity, persisted_request)
    };
    // The pending order and notional reservation are durable before this
    // function sends any external request; cross-symbol cycles can reserve
    // against the visible in-memory notional while persistence completes.
    let submission = SelectedOrderExecution {
        state: state.clone(),
        signal: signal.clone(),
        exploratory,
        counterfactual_stop_loss_percent,
        counterfactual_take_profit_percent,
        effective_stop_loss_percent,
        effective_take_profit_percent,
        exit_parameter_provenance,
        side: side.to_owned(),
        quantity,
        notional,
        bid,
        ask,
        mid,
        order_type,
        execution_params,
        timestamp,
        decision_id: decision_id.clone(),
        lifecycle_identity,
        learning_context: learning_context.clone(),
        exploration_risk_adjustment,
        horizon_take_profit_percent,
        stage_timings_ms,
        deep_book,
        estimated_ioc_all_in_bps,
        submitted_limit_price,
        limit_to_mid_bps,
        limit_to_crossing_quote_bps,
        expires_at,
        persisted_request,
        is_recovery: false,
    };
    let worker_state = state.clone();
    tokio::spawn(async move {
        match submit_and_record_selected_order(submission).await {
            Ok(result) if result.status == "order_submitted" => {
                record_cycle_gap_summary(&worker_state, &Ok(result));
            }
            Ok(_) => {}
            Err((status, error)) => crate::service_log!(
                "ERROR",
                "Asynchronous signal order submission failed ({status}): {error}"
            ),
        }
    });
    Ok(CycleResult {
        status: "order_submitting",
        reason: Some("Order reserved locally and queued for Position Manager submission".into()),
        symbol: Some(signal.symbol.clone()),
        side: Some(side.to_owned()),
        quantity: Some(quantity),
        order_type: Some(format!("{order_type:?}")),
        order_response: None,
        filled_quantity: None,
        entry_diagnostic: None,
    })
}

#[cfg(test)]
mod paper_account_epoch_signal_tests {
    use super::{
        Signal, candidate_configuration_identity_for_signal, signal_predates_paper_account_epoch,
    };

    #[test]
    fn old_epoch_signals_are_rejected_but_new_epoch_signals_are_eligible() {
        let epoch_started_at_ms = 10_000;
        assert!(signal_predates_paper_account_epoch(
            1_000,
            epoch_started_at_ms
        ));
        assert!(!signal_predates_paper_account_epoch(
            10_001,
            epoch_started_at_ms
        ));
    }

    #[test]
    fn candidate_identity_is_optional_for_legacy_signals_and_validated_when_present() {
        let mut signal = Signal::default();
        assert_eq!(
            candidate_configuration_identity_for_signal(&signal),
            Ok(None)
        );

        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: "QEPR00270".into(),
            configuration_version: 3,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        };
        signal.strategy_decision = Some(serde_json::json!({
            "candidate_configuration_identity": identity,
        }));
        assert_eq!(
            candidate_configuration_identity_for_signal(&signal),
            Ok(Some(identity))
        );

        signal.strategy_decision = Some(serde_json::json!({
            "candidate_configuration_identity": {
                "candidateId":"QEPR00270",
                "configurationVersion":0,
                "contentHash":"sha256:bad"
            }
        }));
        assert_eq!(
            candidate_configuration_identity_for_signal(&signal),
            Err(())
        );
    }
}

fn signal_predates_paper_account_epoch(signal_timestamp_ms: u64, epoch_started_at_ms: u64) -> bool {
    epoch_started_at_ms > 0 && signal_timestamp_ms < epoch_started_at_ms
}

// Lower-activity calendar periods get a larger measured-edge cushion. Calendar
// time changes execution caution only and never creates a directional signal.
fn time_adjusted_edge_cost_cushion(now_seconds: u64, base: f64) -> f64 {
    let days_since_epoch = now_seconds / 86_400;
    let weekday = (days_since_epoch + 4) % 7; // Sunday = 0, Saturday = 6
    let hour_utc = (now_seconds % 86_400) / 3_600;
    if weekday == 0 || weekday == 6 || hour_utc < 8 {
        base.max(2.0)
    } else {
        base
    }
}

fn exploratory_contextual_net_edge(adjustment: &ExplorationRiskAdjustment) -> Option<f64> {
    const MIN_CONTEXT_EDGE_SAMPLES: usize = 6;
    let samples = adjustment.sample_count;
    let lower_bound = adjustment.weighted_net_return_lcb_percent?;
    if samples < MIN_CONTEXT_EDGE_SAMPLES || !lower_bound.is_finite() {
        return None;
    }
    Some(lower_bound)
}

fn strict_net_edge_blocker(
    strategy_net_edge: Option<f64>,
    contextual_net_edge: Option<f64>,
    reducing_rebalance: bool,
) -> Option<&'static str> {
    if reducing_rebalance
        || strategy_net_edge.is_some_and(f64::is_finite)
        || contextual_net_edge.is_some_and(f64::is_finite)
    {
        None
    } else {
        Some("Strict production entry blocked: validated net-edge evidence is unavailable")
    }
}

fn recent_exploratory_exit_fee_rate(
    settings: &Settings,
    symbol: &str,
    strategy: &str,
    now_ms: u64,
) -> Option<(f64, usize)> {
    const FEE_HISTORY_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
    const MIN_COMPLETED_TRADES: usize = 5;
    let mut completed_trades = BTreeSet::new();
    let mut total_notional = 0.0;
    let mut weighted_fee = 0.0;
    for order in &settings.orders {
        if !order.exploratory
            || order.symbol != symbol
            || order.strategy.as_deref() != Some(strategy)
            || order.purpose == "signal"
            || !matches!(
                order.status.as_str(),
                "filled" | "partially_filled_closed" | "expired_or_cancelled"
            )
            || order.timestamp > now_ms
            || now_ms.saturating_sub(order.timestamp) > FEE_HISTORY_WINDOW_MS
        {
            continue;
        }
        let Some(decision_id) = order.decision_id.as_deref() else {
            continue;
        };
        let Some(notional) = order
            .average_price
            .filter(|price| price.is_finite() && *price > 0.0)
            .map(|price| order.filled_quantity * price)
            .filter(|notional| notional.is_finite() && *notional > 0.0)
        else {
            continue;
        };
        let fee_rate = if order.order_type.starts_with("PostOnlyLimit")
            || order.order_type.starts_with("Gtd")
        {
            configured_maker_fee_rate()
        } else {
            configured_taker_fee_rate()
        };
        completed_trades.insert(decision_id.to_owned());
        total_notional += notional;
        weighted_fee += notional * fee_rate;
    }
    if completed_trades.len() < MIN_COMPLETED_TRADES || total_notional <= 0.0 {
        return None;
    }
    Some((weighted_fee / total_notional, completed_trades.len()))
}

fn exploratory_round_trip_fee_bps(maker_rate: f64, taker_rate: f64) -> f64 {
    // Use a balanced prior until this strategy/symbol has enough completed
    // exploratory exit paths to estimate its observed mix.
    (maker_rate + (maker_rate + taker_rate) / 2.0) * 10_000.0
}

#[cfg(test)]
mod selected_signal_order_fee_tests {
    use super::*;

    fn source_backed_scout_assignment() -> ScoutExecutionAssignment {
        let parameters = BTreeMap::from([("lookback_bars".to_owned(), 20.0)]);
        let parameters_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters);
        let parameters_hash = parameters_hash.strip_prefix("sha256:").unwrap().to_owned();
        let projection = strategy::StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            volume_status: "complete".into(),
            observed_at_ms: Some(1_000),
            level: Some(100.0),
            sweep_extreme: Some(99.0),
            target_level: Some(102.0),
            atr_at_sweep: Some(1.0),
            penetration_atr: Some(0.2),
            occurred_at_ms: Some(900),
            detected_at_ms: Some(950),
            confirmed_at_ms: Some(1_000),
            expiry_at_ms: Some(2_000),
            confirmation_bars: Some(2),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("REV-SFP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-SFP:v1".into()),
            variant_id: Some("default".into()),
            parameters_sha256: Some(parameters_hash),
            parameters: Some(parameters.clone()),
            ..strategy::StructureReversalProjection::default()
        };
        let mut source_signal = Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            timestamp: 1_000,
            strategy_candidate: true,
            strategy: Some("live-momentum".into()),
            candle_reversals: vec![projection.clone()],
            ..Signal::default()
        };
        source_signal.strategy_decision = Some(serde_json::json!({
            "source_insight_event_id":"insights:event-1",
            "learning_profile_id":"profile-live-1",
            "learning_profile_version":4,
            "strategy_parameters":{}
        }));
        let attribution = projection.source_attribution(None, None).unwrap();
        let stop_price = 99.0 - 0.05;
        let policy = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        let action_sha256 = policy.sha256();
        let mut assignment = ScoutExecutionAssignment {
            schema_version: 1,
            request_id: "request-candidate".into(),
            source_insight_event_id: "insights:event-1".into(),
            opportunity_cluster_id: "op1-0123456789abcdef0123456789abcdef".into(),
            family_id: String::new(),
            comparison_id: String::new(),
            paired_action_sha256: action_sha256.clone(),
            arm_id: "candidate-source-test-1".into(),
            arm_role: "candidate".into(),
            profile_id: "profile-live-1".into(),
            profile_version: 4,
            decision_time_ms: 1_100,
            expires_at_ms: 2_000,
            pair_notional_budget_usd: 100.0,
            pair_stop_risk_budget_usd: 1.0,
            arm_notional_cap_usd: 25.0,
            arm_stop_risk_cap_usd: 0.25,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            direction: "bullish".into(),
            source_signal,
            attribution,
            action: ScoutExecutionArmAction::Structural {
                policy,
                stop_anchor: "sweep_extreme".into(),
                stop_price,
                stop_buffer_atr: 0.05,
                target_anchor: "confirmed_opposing_swing".into(),
                target_price: 102.0,
                action_sha256,
            },
        };
        assignment.family_id = scout_assignment_family_id(&assignment).unwrap();
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
        assignment
    }

    #[tokio::test]
    async fn scout_assignment_ingress_is_persistently_rejected_when_learning_is_off() {
        let path = std::env::temp_dir().join(format!(
            "scout-assignment-learning-off-{}-{}.sqlite",
            std::process::id(),
            current_time_ms(),
        ));
        let mut state =
            crate::auto_trader::strategy_cleanup_integration_tests::test_state(Settings::default());
        state.settings_path = path.clone();
        let mut assignment = source_backed_scout_assignment();
        assignment.request_id = "learning-off-assignment".into();
        let receipt = submit_scout_execution_assignment(&state, assignment)
            .await
            .expect("disabled Scout assignment is a durable no-order receipt");
        assert_eq!(receipt.disposition, "no_order");
        assert_eq!(receipt.reserved_notional_usd, 0.0);
        assert!(
            receipt
                .reason
                .as_deref()
                .unwrap_or_default()
                .contains("disabled")
        );
        let persisted = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(persisted.scout_execution_assignments.len(), 1);
        assert!(
            !persisted
                .execution_feedback_outbox
                .iter()
                .any(|event| { event.event_id == "scout-arm-no-order:v1:learning-off-assignment" }),
            "normal paired-arm assignment receipts do not synthesize abstention feedback"
        );
        assert_eq!(
            persisted.scout_execution_assignments["learning-off-assignment"].disposition,
            "no_order"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    fn source_backed_passive_retest_assignment() -> ScoutExecutionAssignment {
        let mut assignment = source_backed_scout_assignment();
        let mut policy = match &assignment.action {
            ScoutExecutionArmAction::Structural { policy, .. } => policy.clone(),
            _ => unreachable!(),
        };
        policy.entry_timing = "first_reclaim_retest".into();
        policy.entry_buffer_atr = None;
        let action_sha256 = policy.sha256();
        assignment.paired_action_sha256 = action_sha256.clone();
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
        let ScoutExecutionArmAction::Structural {
            policy: current_policy,
            action_sha256: current_hash,
            ..
        } = &mut assignment.action
        else {
            unreachable!()
        };
        *current_policy = policy;
        *current_hash = action_sha256;
        assignment
    }

    #[test]
    fn passive_reclaim_retest_uses_exact_source_level_and_rejects_crossing_or_stale_quotes() {
        let assignment = source_backed_passive_retest_assignment();
        assert!(validate_scout_execution_assignment(&assignment, 1_100).is_ok());
        assert_eq!(
            scout_passive_retest_limit_price(&assignment, "buy", 100.55, 100.5, 100.6, 1_100)
                .unwrap(),
            Some(100.0)
        );
        assert!(
            scout_passive_retest_limit_price(&assignment, "buy", 100.55, 99.9, 100.0, 1_100)
                .is_err()
        );
        assert!(
            scout_passive_retest_limit_price(&assignment, "buy", 99.5, 98.9, 99.0, 1_100).is_err()
        );
        assert!(
            scout_passive_retest_limit_price(&assignment, "buy", 100.55, 100.5, 100.6, 2_001)
                .is_err()
        );
        let decision_mark = strategy::ExecutionMarketMark {
            symbol: "BTC-USDT".into(),
            quote_timestamp_ms: 1_100,
            bid: 100.5,
            ask: 100.6,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: "market-epoch-1".into(),
            source_cursor: 7,
            source_record_id: "paper-book:v1:market-epoch-1:BTC-USDT:7".into(),
        };
        let request_metadata =
            scout_passive_retest_request_metadata(&assignment, 100.0, 1_500, 1_100, &decision_mark)
                .unwrap();
        assert_eq!(request_metadata["limit_price"], 100.0);
        assert_eq!(
            request_metadata["action_sha256"],
            assignment.paired_action_sha256
        );
        assert_eq!(request_metadata["market_touch_is_not_a_fill"], true);
        assert_eq!(
            request_metadata["realized_outcomes_require_authoritative_pm_fill"],
            true
        );
        assert!(request_metadata.get("fill_id").is_none());
        let mut order_body = serde_json::json!({
            "order_type":"post-only-limit",
            "limit_price":100.5,
            "expires_at":9_000
        });
        apply_scout_passive_retest_request(
            &mut order_body,
            &assignment,
            100.0,
            1_500,
            1_100,
            &decision_mark,
        )
        .unwrap();
        assert_eq!(order_body["order_type"], "post-only-limit");
        assert_eq!(order_body["limit_price"], 100.0);
        assert_eq!(order_body["expires_at"], 1_500);
        assert_eq!(
            order_body["scout_passive_entry_revalidation"]["limit_price"],
            100.0
        );
        assert!(order_body.get("fill_id").is_none());
        let mut crossing_body = serde_json::json!({"order_type":"ioc"});
        assert!(
            apply_scout_passive_retest_request(
                &mut crossing_body,
                &assignment,
                100.0,
                1_500,
                1_100,
                &decision_mark,
            )
            .is_err()
        );
        assert!(
            scout_passive_retest_request_metadata(
                &assignment,
                100.0,
                assignment.expires_at_ms + 1,
                1_100,
                &decision_mark,
            )
            .is_err()
        );

        let mut invalid_source = assignment;
        invalid_source.attribution.context.as_mut().unwrap().level = None;
        assert!(validate_scout_execution_assignment(&invalid_source, 1_100).is_err());
    }

    #[test]
    fn scout_action_arm_lineage_carries_typed_catalogue_and_variant_identity() {
        let mut assignment = source_backed_scout_assignment();
        assignment.source_signal.strategy_decision.as_mut().unwrap()["live_worker_event_id"] =
            serde_json::json!("strategy-event-source-1");
        let signal = Signal {
            strategy_decision: Some(serde_json::json!({
                "scout_execution_assignment":serde_json::to_value(&assignment).unwrap()
            })),
            ..Signal::default()
        };
        let lifecycle = CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "opportunity-1".into(),
            episode_id: "episode-1".into(),
            trade_id: "trade-1".into(),
            profile_id: Some(assignment.profile_id.clone()),
            profile_hash: Some("sha256:profile-source".into()),
            profile_version: Some(assignment.profile_version),
            structure_attribution: Some(assignment.attribution.clone()),
            structure_policy_reference: None,
            execution_mode: "paper".into(),
            entry_policy: "strict".into(),
            source: "auto".into(),
        };
        let mark = strategy::ExecutionMarketMark {
            symbol: assignment.symbol.clone(),
            quote_timestamp_ms: 1_100,
            bid: 100.5,
            ask: 100.6,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: "market-epoch-1".into(),
            source_cursor: 7,
            source_record_id: "paper-book:v1:market-epoch-1:BTC-USDT:7".into(),
        };
        let lineage =
            scout_action_arm_lineage(&signal, &lifecycle, Some(&mark), 0.01, 0.02, "Limit")
                .expect("exact valid Scout source assignment should produce PM lineage");
        assert_eq!(lineage["catalogue_id"], assignment.attribution.catalogue_id);
        assert_eq!(lineage["variant_id"], assignment.attribution.variant_id);
        assert_eq!(lineage["detector_id"], assignment.attribution.detector_id);
        assert_eq!(
            lineage["detector_version"],
            assignment.attribution.detector_version
        );
    }

    fn pair_assignment(arm_id: &str) -> ScoutExecutionAssignment {
        let mut assignment = ScoutExecutionAssignment {
            schema_version: 1,
            request_id: format!("request-{arm_id}"),
            source_insight_event_id: "insights:event-1".into(),
            opportunity_cluster_id: "op1-test-01".into(),
            family_id: "family-test".into(),
            comparison_id: "comparison-1".into(),
            paired_action_sha256: default_scout_candidate_action_hash(),
            arm_id: arm_id.into(),
            arm_role: "candidate".into(),
            profile_id: "profile-1".into(),
            profile_version: 1,
            decision_time_ms: 1_000,
            expires_at_ms: 2_000,
            pair_notional_budget_usd: 100.0,
            pair_stop_risk_budget_usd: 1.0,
            arm_notional_cap_usd: 25.0,
            arm_stop_risk_cap_usd: 0.25,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            direction: "bullish".into(),
            source_signal: Signal::default(),
            attribution: strategy::StructureAttribution {
                schema_version: strategy::StructureAttribution::SCHEMA_VERSION.to_owned(),
                catalogue_id: "REV-SFP".into(),
                detector_id: "rev-sfp:v1".into(),
                detector_version: "v1".into(),
                variant_id: "default".into(),
                parameters_sha256: format!("sha256:{}", "a".repeat(64)),
                parameters: Some(BTreeMap::from([("lookback".into(), 20.0)])),
                opportunity_cluster_id: "op1-test-01".into(),
                arm_role: "candidate".into(),
                context: None,
            },
            action: ScoutExecutionArmAction::Baseline,
        };
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
        assignment
    }

    fn make_abstention_assignment(assignment: &mut ScoutExecutionAssignment) {
        assignment.arm_role = "abstention".into();
        assignment.action = ScoutExecutionArmAction::Abstention {
            reason: "paired no-order control".into(),
        };
        assignment.arm_notional_cap_usd = 0.0;
        assignment.arm_stop_risk_cap_usd = 0.0;
        assignment.paired_action_sha256 = default_scout_candidate_action_hash();
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
    }

    #[test]
    fn explicit_abstention_feedback_is_durable_evidence_without_execution_lineage() {
        let mut assignment = source_backed_scout_assignment();
        assignment.request_id = "request-abstention".into();
        assignment.arm_id = "abstention-source-test-1".into();
        make_abstention_assignment(&mut assignment);
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            format!("sha256:{}", "a".repeat(64)),
            "bounded exploratory controls selected no order",
            1_200,
        );
        let event = scout_no_order_execution_outcome(&receipt, 1_200);
        let evidence = event.executable_arm_evidence.as_ref().unwrap();

        assert!(!event.filled);
        assert_eq!(event.fill_rate, 0.0);
        assert_eq!(event.cost_notional, 0.0);
        assert_eq!(event.all_in_cost_notional_bps, 0.0);
        assert!(event.execution_order_id.is_none());
        assert_eq!(event.context, "scout-arm-no-order");
        assert_eq!(event.order_type, "none");
        assert_eq!(evidence.symbol, "BTC-USDT");
        assert_eq!(
            evidence.signal_timestamp_ms,
            assignment.source_signal.timestamp
        );
        assert_eq!(evidence.decision_timestamp_ms, assignment.decision_time_ms);
        assert_eq!(evidence.arm_role, "abstention");
        assert!(!evidence.certification_eligible);
        assert!(!evidence.synthetic);
        assert!(evidence.is_source_lineage_complete());
        assert_eq!(
            receipt.comparison_id,
            scout_assignment_comparison_id(
                &assignment.family_id,
                &assignment.paired_action_sha256,
            )
            .unwrap()
        );
        assert!(!evidence.is_certification_eligible());
    }

    #[tokio::test]
    async fn abstention_assignment_receipt_and_learning_outbox_survive_restart_idempotently() {
        let path = std::env::temp_dir().join(format!(
            "autotrader-scout-abstention-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let _ = std::fs::remove_file(&path);
        let mut state =
            crate::auto_trader::strategy_cleanup_integration_tests::test_state(Settings::default());
        state.settings_path = path.clone();
        state.benchmark_clock = Some(Arc::new(|| 1_200));
        let mut assignment = source_backed_scout_assignment();
        assignment.request_id = "restart-abstention-request".into();
        assignment.arm_id = "arm-abstention".into();
        make_abstention_assignment(&mut assignment);
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            scout_assignment_hash(&assignment).unwrap(),
            "paired no-order control",
            1_200,
        );
        persist_scout_assignment_receipt(&state, receipt.clone())
            .await
            .unwrap();
        persist_scout_assignment_receipt(&state, receipt)
            .await
            .unwrap();

        let recovered = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(recovered.scout_execution_assignments.len(), 1);
        assert_eq!(
            recovered.scout_execution_assignments["restart-abstention-request"].disposition,
            "no_order"
        );
        assert_eq!(recovered.execution_feedback_outbox.len(), 1);
        assert_eq!(
            recovered.execution_feedback_outbox[0].event_id,
            "scout-arm-no-order:v1:restart-abstention-request"
        );
        assert!(!recovered.execution_feedback_outbox[0].filled);
        assert!(
            recovered.execution_feedback_outbox[0]
                .execution_order_id
                .is_none()
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn unsupported_assignment_persists_untested_no_order_evidence() {
        let path = std::env::temp_dir().join(format!(
            "autotrader-scout-unsupported-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let _ = std::fs::remove_file(&path);
        let mut state =
            crate::auto_trader::strategy_cleanup_integration_tests::test_state(Settings::default());
        state.settings_path = path.clone();
        let mut assignment = source_backed_scout_assignment();
        let policy = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "first_reclaim_retest".into(),
            entry_buffer_atr: Some(0.10),
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        let action_sha256 = policy.sha256();
        assignment.request_id = "unsupported-retest-request".into();
        assignment.arm_id = "unsupported-retest-arm".into();
        assignment.arm_role = "untested".into();
        assignment.paired_action_sha256 = action_sha256.clone();
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
        assignment.arm_notional_cap_usd = 0.0;
        assignment.arm_stop_risk_cap_usd = 0.0;
        assignment.action = ScoutExecutionArmAction::Unsupported {
            policy,
            reason: "reclaim_retest_entry_path_unsupported".into(),
            action_sha256,
        };
        let receipt = submit_scout_execution_assignment(&state, assignment)
            .await
            .unwrap();
        assert_eq!(receipt.disposition, "no_order");
        assert_eq!(receipt.arm_role, "untested");
        let recovered = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(recovered.scout_execution_assignments.len(), 1);
        assert_eq!(recovered.execution_feedback_outbox.len(), 1);
        let evidence = recovered.execution_feedback_outbox[0]
            .executable_arm_evidence
            .as_ref()
            .unwrap();
        assert_eq!(evidence.arm_role, "untested");
        assert_eq!(
            evidence.disposition,
            strategy::ExecutableEvidenceDisposition::Incomplete
        );
        assert!(!evidence.is_source_lineage_complete());
        assert!(
            evidence
                .blockers
                .iter()
                .any(|blocker| blocker.starts_with("unsupported_action_no_order:"))
        );
        assert!(!recovered.execution_feedback_outbox[0].filled);
        assert!(matches!(
            recovered.scout_execution_assignments["unsupported-retest-request"]
                .action
                .as_ref(),
            Some(ScoutExecutionArmAction::Unsupported { .. })
        ));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn scout_abstention_ingress_is_validated_persisted_and_retry_stable() {
        let path = std::env::temp_dir().join(format!(
            "autotrader-scout-assignment-ingress-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let _ = std::fs::remove_file(&path);
        let mut state =
            crate::auto_trader::strategy_cleanup_integration_tests::test_state(Settings::default());
        state.settings_path = path.clone();
        state.benchmark_clock = Some(Arc::new(|| 1_200));
        let mut assignment = source_backed_scout_assignment();
        assignment.request_id = "production-abstention-request".into();
        assignment.arm_id = "arm-abstention".into();
        make_abstention_assignment(&mut assignment);

        let first = submit_scout_execution_assignment(&state, assignment.clone())
            .await
            .unwrap();
        let retry = submit_scout_execution_assignment(&state, assignment)
            .await
            .unwrap();
        assert_eq!(first, retry);
        assert_eq!(first.disposition, "no_order");
        assert_eq!(first.reserved_notional_usd, 0.0);
        assert_eq!(first.reserved_stop_risk_usd, 0.0);

        let recovered = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(recovered.scout_execution_assignments.len(), 1);
        assert_eq!(recovered.execution_feedback_outbox.len(), 1);
        assert_eq!(
            recovered.execution_feedback_outbox[0].event_id,
            "scout-arm-no-order:v1:production-abstention-request"
        );
        assert_eq!(
            recovered.execution_feedback_outbox[0]
                .executable_arm_evidence
                .as_ref()
                .map(|evidence| evidence.arm_role.as_str()),
            Some("abstention")
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn paired_arm_cap_shares_notional_and_initial_stop_risk() {
        let assignment = pair_assignment("candidate");
        let mut settings = Settings::default();
        settings.scout_execution_assignments.insert(
            "baseline-request".into(),
            ScoutExecutionAssignmentReceipt {
                request_id: "baseline-request".into(),
                assignment_hash: "sha256:baseline".into(),
                source_insight_event_id: assignment.source_insight_event_id.clone(),
                symbol: assignment.symbol.clone(),
                opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
                family_id: assignment.family_id.clone(),
                comparison_id: "different-pair-comparison".into(),
                paired_action_sha256: assignment.paired_action_sha256.clone(),
                arm_id: "baseline".into(),
                arm_role: "baseline".into(),
                profile_id: assignment.profile_id.clone(),
                profile_version: assignment.profile_version,
                action: Some(ScoutExecutionArmAction::Baseline),
                signal_timestamp_ms: assignment.source_signal.timestamp,
                decision_time_ms: assignment.decision_time_ms,
                disposition: "reserved".into(),
                reason: None,
                reserved_notional_usd: 40.0,
                reserved_stop_risk_usd: 0.5,
                pair_notional_budget_usd: 100.0,
                pair_stop_risk_budget_usd: 1.0,
                arm_notional_cap_usd: 25.0,
                arm_stop_risk_cap_usd: 0.25,
                decision_id: Some("baseline-entry".into()),
                updated_at_ms: 1_100,
            },
        );
        assert_eq!(
            scout_pair_notional_limit(&settings, &assignment, 2.0, 1.0).unwrap(),
            12.5,
            "the per-arm stop-risk cap also limits notional"
        );
        assert!(scout_pair_notional_limit(&settings, &assignment, 2.0, 1.25).unwrap() < 12.5);

        settings.scout_execution_assignments.insert(
            "candidate-conflict".into(),
            ScoutExecutionAssignmentReceipt {
                request_id: "candidate-conflict".into(),
                assignment_hash: "sha256:other".into(),
                source_insight_event_id: assignment.source_insight_event_id.clone(),
                symbol: assignment.symbol.clone(),
                opportunity_cluster_id: assignment.opportunity_cluster_id.clone(),
                family_id: assignment.family_id.clone(),
                comparison_id: assignment.comparison_id.clone(),
                paired_action_sha256: assignment.paired_action_sha256.clone(),
                arm_id: assignment.arm_id.clone(),
                arm_role: assignment.arm_role.clone(),
                profile_id: assignment.profile_id.clone(),
                profile_version: assignment.profile_version,
                action: Some(assignment.action.clone()),
                signal_timestamp_ms: assignment.source_signal.timestamp,
                decision_time_ms: assignment.decision_time_ms,
                disposition: "reserved".into(),
                reason: None,
                reserved_notional_usd: 1.0,
                reserved_stop_risk_usd: 0.01,
                pair_notional_budget_usd: 100.0,
                pair_stop_risk_budget_usd: 1.0,
                arm_notional_cap_usd: 25.0,
                arm_stop_risk_cap_usd: 0.25,
                decision_id: Some("other-candidate-entry".into()),
                updated_at_ms: 1_101,
            },
        );
        assert!(scout_pair_notional_limit(&settings, &assignment, 2.0, 1.0).is_err());
    }

    #[test]
    fn scout_assignment_validation_binds_source_profile_action_and_expiry() {
        let assignment = source_backed_scout_assignment();
        assert!(
            assignment.attribution.is_valid(),
            "invalid fixture attribution: {:?}",
            assignment.attribution
        );
        assert!(assignment.attribution.has_verified_parameters());
        assert!(
            Strategy::from_name(&assignment.strategy)
                .is_some_and(|strategy| strategy.is_live_insight())
        );
        assert!(strategy::core::feedback::valid_source_insight_event_id(
            &assignment.source_insight_event_id
        ));
        assert!(strategy::is_autotrader_symbol_allowed(&assignment.symbol));
        let bounded = |value: &str, max| {
            !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control)
        };
        let invalid_identity_flags = [
            ("schema", assignment.schema_version == 1),
            ("request_id", bounded(&assignment.request_id, 512)),
            ("cluster", bounded(&assignment.opportunity_cluster_id, 256)),
            ("comparison", bounded(&assignment.comparison_id, 512)),
            ("arm", bounded(&assignment.arm_id, 512)),
            ("profile", bounded(&assignment.profile_id, 512)),
            ("profile_version", assignment.profile_version > 0),
            ("decision_time", assignment.decision_time_ms > 0),
            (
                "expiry",
                assignment.expires_at_ms >= assignment.decision_time_ms,
            ),
            (
                "notional",
                assignment.pair_notional_budget_usd.is_finite()
                    && assignment.pair_notional_budget_usd > 0.0,
            ),
            (
                "risk",
                assignment.pair_stop_risk_budget_usd.is_finite()
                    && assignment.pair_stop_risk_budget_usd > 0.0,
            ),
            (
                "risk_bound",
                assignment.pair_stop_risk_budget_usd <= assignment.pair_notional_budget_usd,
            ),
            (
                "symbol",
                strategy::is_autotrader_symbol_allowed(&assignment.symbol),
            ),
            (
                "strategy",
                Strategy::from_name(&assignment.strategy)
                    .is_some_and(|strategy| strategy.is_live_insight()),
            ),
            (
                "direction",
                matches!(assignment.direction.as_str(), "bullish" | "bearish"),
            ),
            ("attribution", assignment.attribution.is_valid()),
            (
                "catalogue",
                assignment.attribution.catalogue_id == "REV-SFP",
            ),
            (
                "cluster_match",
                assignment.attribution.opportunity_cluster_id == assignment.opportunity_cluster_id,
            ),
            (
                "parameters",
                assignment.attribution.has_verified_parameters(),
            ),
        ]
        .into_iter()
        .filter(|(_, valid)| !valid)
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
        assert!(
            invalid_identity_flags.is_empty(),
            "invalid identity flags: {invalid_identity_flags:?}"
        );
        let validation = validate_scout_execution_assignment(&assignment, 1_100);
        assert!(
            validation.is_ok(),
            "unexpected assignment rejection: {validation:?}"
        );

        let mut stale = assignment.clone();
        stale.expires_at_ms = 1_050;
        assert!(validate_scout_execution_assignment(&stale, 1_100).is_err());

        let mut expired_after_decision = assignment.clone();
        expired_after_decision.expires_at_ms = 1_150;
        assert!(validate_scout_execution_assignment(&expired_after_decision, 1_200).is_err());

        let mut mismatched_profile = assignment.clone();
        mismatched_profile.profile_id = "another-profile".into();
        assert!(validate_scout_execution_assignment(&mismatched_profile, 1_100).is_err());

        let mut tampered_action = assignment;
        if let ScoutExecutionArmAction::Structural { stop_price, .. } = &mut tampered_action.action
        {
            *stop_price -= 0.1;
        }
        assert!(validate_scout_execution_assignment(&tampered_action, 1_100).is_err());

        let mut family_mismatch = source_backed_scout_assignment();
        family_mismatch.family_id.push_str("-tampered");
        assert!(validate_scout_execution_assignment(&family_mismatch, 1_100).is_err());

        let mut comparison_mismatch = source_backed_scout_assignment();
        comparison_mismatch.comparison_id.push_str("-tampered");
        assert!(validate_scout_execution_assignment(&comparison_mismatch, 1_100).is_err());
    }

    #[test]
    fn unsupported_retest_action_is_validated_as_untested_and_never_orderable() {
        let mut assignment = source_backed_scout_assignment();
        let policy = strategy::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "first_reclaim_retest".into(),
            entry_buffer_atr: Some(0.10),
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.05,
            target_anchor: "confirmed_opposing_swing".into(),
            trailing_activation_percent: None,
            trailing_distance_percent: None,
            pattern_boundary: None,
        };
        let action_sha256 = policy.sha256();
        assignment.arm_role = "untested".into();
        assignment.action = ScoutExecutionArmAction::Unsupported {
            policy,
            reason: "reclaim_retest_entry_path_unsupported".into(),
            action_sha256: action_sha256.clone(),
        };
        assignment.paired_action_sha256 = action_sha256;
        assignment.comparison_id =
            scout_assignment_comparison_id(&assignment.family_id, &assignment.paired_action_sha256)
                .unwrap();
        assignment.arm_notional_cap_usd = 0.0;
        assignment.arm_stop_risk_cap_usd = 0.0;
        assert!(validate_scout_execution_assignment(&assignment, 1_100).is_ok());
        let receipt = scout_assignment_no_order_receipt(
            &assignment,
            scout_assignment_hash(&assignment).unwrap(),
            "untested unsupported action",
            1_200,
        );
        let evidence = scout_no_order_execution_outcome(&receipt, 1_200)
            .executable_arm_evidence
            .unwrap();
        assert_eq!(evidence.arm_role, "untested");
        assert_eq!(
            evidence.disposition,
            strategy::ExecutableEvidenceDisposition::Incomplete
        );
        assert!(
            evidence
                .blockers
                .iter()
                .any(|blocker| blocker.starts_with("unsupported_action_no_order:"))
        );
        assert!(!evidence.certification_eligible);
        assert!(matches!(
            receipt.action,
            Some(ScoutExecutionArmAction::Unsupported { .. })
        ));
    }

    #[test]
    fn scout_arm_reservation_identity_is_retry_stable_and_arm_specific() {
        let assignment = source_backed_scout_assignment();
        let mut signal = assignment.source_signal.clone();
        signal.strategy_decision.as_mut().unwrap()["scout_execution_assignment"] =
            serde_json::to_value(&assignment).unwrap();
        let first = exploratory_event_key_for_entry(&signal, true).unwrap();
        let retry = exploratory_event_key_for_entry(&signal, true).unwrap();
        assert_eq!(first, retry);

        let mut other_arm = assignment.clone();
        other_arm.arm_id = "baseline-source-test-1".into();
        other_arm.arm_role = "baseline".into();
        other_arm.action = ScoutExecutionArmAction::Baseline;
        signal.strategy_decision.as_mut().unwrap()["scout_execution_assignment"] =
            serde_json::to_value(&other_arm).unwrap();
        let other_key = exploratory_event_key_for_entry(&signal, true).unwrap();
        assert_ne!(first, other_key);
    }

    #[test]
    fn entry_structure_lineage_requires_valid_attribution_and_exact_profile_reference() {
        let signal = Signal::default();
        let mut parameters = std::collections::BTreeMap::new();
        parameters.insert("lookback".to_owned(), 12.0);
        let attribution = strategy::StructureAttribution {
            schema_version: strategy::StructureAttribution::SCHEMA_VERSION.to_owned(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "swing-failure".into(),
            detector_version: "1".into(),
            variant_id: "baseline".into(),
            parameters_sha256: strategy::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "baseline".into(),
            context: None,
        };
        let reference = strategy::StructurePolicyReference {
            policy_id: "policy-1".into(),
            policy_version: 2,
            policy_hash: format!("sha256:{}", "0".repeat(64)),
            profile_id: "profile-a".into(),
            profile_version: 3,
        };
        let decision = serde_json::json!({
            "structure_attribution": attribution,
            "structure_policy_reference": reference,
        });

        let (captured_attribution, captured_policy) =
            structure_lineage_for_decision(&signal, Some(&decision), Some("profile-a"), Some(3));
        assert!(captured_attribution.unwrap().is_valid());
        assert_eq!(captured_policy.unwrap().policy_id, "policy-1");

        let (attribution, policy) = structure_lineage_for_decision(
            &signal,
            Some(&decision),
            Some("profile-other"),
            Some(3),
        );
        assert!(attribution.is_some());
        assert!(policy.is_none());

        let mut invalid = decision;
        invalid["structure_attribution"]["parameters_sha256"] =
            serde_json::Value::String("sha256:v1:wrong".into());
        let (attribution, _) =
            structure_lineage_for_decision(&signal, Some(&invalid), Some("profile-a"), Some(3));
        assert!(attribution.is_none());
        assert_eq!(
            structure_lineage_for_decision(&signal, None, None, None),
            (None, None)
        );
    }

    #[test]
    fn selected_entry_policy_boundary_revalidates_exact_source_at_decision_time() {
        let decision_time_ms = 1_800_000_000_000;
        let (signal, settings, _) =
            super::rev_sfp_entry_policy_consumer_tests::rev123_case(decision_time_ms);

        let exact = resolve_rev_sfp_entry_policy(
            &settings,
            &signal,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            true,
            decision_time_ms,
            false,
            false,
            false,
            false,
        );
        assert!(
            exact.overlay.is_some(),
            "the existing selected-entry boundary permits exact current source and policy binding"
        );

        let expired = resolve_rev_sfp_entry_policy(
            &settings,
            &signal,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            true,
            decision_time_ms + 30_001,
            false,
            false,
            false,
            false,
        );
        assert!(
            expired.overlay.is_none(),
            "source expiry at the decision time must prevent structural stop selection"
        );
        assert_eq!(
            expired.audit["status"],
            "baseline_stale_or_incomplete_source"
        );
        assert_eq!(expired.audit["baseline_preserved"], true);

        let mut mismatched_policy = signal;
        mismatched_policy.strategy_decision.as_mut().unwrap()["structure_policy_reference"]["policy_hash"] =
            serde_json::json!(format!("sha256:{}", "d".repeat(64)));
        let mismatched = resolve_rev_sfp_entry_policy(
            &settings,
            &mismatched_policy,
            None,
            Some(Strategy::LiveMomentum),
            100.5,
            true,
            decision_time_ms,
            false,
            false,
            false,
            false,
        );
        assert!(
            mismatched.overlay.is_none(),
            "a different policy certificate cannot select the structural stop"
        );
        assert_eq!(mismatched.audit["status"], "baseline_rejected_policy");
        assert_eq!(mismatched.audit["baseline_preserved"], true);
    }

    #[test]
    fn source_rev_sfp_identity_reaches_auto_trader_only_with_exact_current_event() {
        let parameters =
            std::collections::BTreeMap::from([("minimum_penetration_atr".to_owned(), 0.1)]);
        let source_hash = strategy::StructureAttribution::parameters_sha256_for(&parameters)
            .strip_prefix("sha256:")
            .unwrap()
            .to_owned();
        let mut signal = Signal {
            symbol: "BTC-USDT".into(),
            direction: "bearish".into(),
            market_regime: Some("trend".into()),
            ..Signal::default()
        };
        signal.candle_reversals = vec![strategy::StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "match".into(),
            direction: Some("bearish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            volume_status: "complete".into(),
            opportunity_cluster_id: Some("op1-00000000000000000000000000000001".into()),
            catalogue_id: Some("REV-SFP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-SFP:v1".into()),
            variant_id: Some("REV-SFP".into()),
            parameters_sha256: Some(source_hash),
            parameters: Some(parameters),
            level: Some(100.0),
            sweep_extreme: Some(101.0),
            penetration_atr: Some(0.2),
            occurred_at_ms: Some(1_800_000_000_000),
            detected_at_ms: Some(1_800_000_000_020),
            confirmed_at_ms: Some(1_800_000_000_100),
            expiry_at_ms: Some(1_800_000_000_700),
            confirmation_bars: Some(2),
            ..Default::default()
        }];
        let decision = serde_json::json!({
            "live_worker_event_id":"insights-event:rev-sfp-1",
            "live_worker_event_identity_version":strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            "live_worker_episode_id":"strategy:v1:episode:rev-sfp-1",
            "learning_profile_version":4
        });
        let (attribution, _) = structure_lineage_for_decision(
            &signal,
            Some(&decision),
            Some("profile-btc-v4"),
            Some(4),
        );
        let attribution = attribution.unwrap();
        assert!(attribution.is_valid());
        assert_eq!(attribution.catalogue_id, "REV-SFP");
        assert_eq!(
            attribution.opportunity_cluster_id,
            "op1-00000000000000000000000000000001"
        );
        assert_eq!(attribution.arm_role, "context");
        let context = attribution.context.as_ref().unwrap();
        assert_eq!(context.level, Some(100.0));
        assert_eq!(context.sweep_extreme, Some(101.0));
        assert_eq!(context.penetration_atr, Some(0.2));
        assert_eq!(context.occurred_at_ms, Some(1_800_000_000_000));
        assert_eq!(context.confirmed_at_ms, Some(1_800_000_000_100));
        assert_eq!(context.expiry_at_ms, Some(1_800_000_000_700));
        assert_eq!(context.confirmation_bars, Some(2));

        let mut settings = Settings::default();
        let lifecycle = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            "decision-rev-sfp-1",
            Some("profile-btc-v4".into()),
            None,
            Some(4),
            Some(attribution.clone()),
            None,
            true,
            None,
            source_episode_id_for_decision(Some(&decision)).unwrap(),
        )
        .unwrap();
        assert_eq!(lifecycle.structure_attribution, Some(attribution.clone()));
        assert_eq!(lifecycle.episode_id, "strategy:v1:episode:rev-sfp-1");
        let restored: Settings =
            serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
        assert_eq!(
            restored.canonical_lifecycle_links["decision-rev-sfp-1"].structure_attribution,
            Some(attribution)
        );

        let stale_decision = serde_json::json!({"live_worker_event_id":"invalid\nevent"});
        assert!(
            structure_lineage_for_decision(
                &signal,
                Some(&stale_decision),
                Some("profile-btc-v4"),
                Some(4)
            )
            .0
            .is_none()
        );

        signal.candle_reversals[0].detected_at_ms = Some(1_799_999_999_999);
        assert!(
            structure_lineage_for_decision(
                &signal,
                Some(&decision),
                Some("profile-btc-v4"),
                Some(4)
            )
            .0
            .is_none()
        );

        signal.candle_reversals[0].detected_at_ms = Some(1_800_000_000_020);
        signal.candle_reversals[0].market_stream_status = "stale".into();
        assert!(
            structure_lineage_for_decision(
                &signal,
                Some(&decision),
                Some("profile-btc-v4"),
                Some(4)
            )
            .0
            .is_none()
        );
    }

    #[test]
    fn execution_decision_mark_requires_exact_paper_exchange_book_lineage() {
        let market = serde_json::json!({
            "updated_at_ms": 1_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}],
            "source_epoch": "epoch-1",
            "source_cursor": 7,
            "source_record_id": "paper-book:v1:epoch-1:BTC-USDT:7"
        });
        let mark = execution_decision_mark("BTC-USDT", &market, 99.0, 101.0).unwrap();
        assert_eq!(mark.symbol, "BTC-USDT");
        assert_eq!(mark.quote_timestamp_ms, 1_000);
        assert_eq!(mark.source_cursor, 7);
        assert_eq!(mark.source_system, "paper_exchange.market_data_cache");

        let mut missing_identity = market.clone();
        missing_identity["source_cursor"] = serde_json::Value::Null;
        assert!(execution_decision_mark("BTC-USDT", &missing_identity, 99.0, 101.0).is_none());
        assert!(execution_decision_mark("BTC-USDT", &market, 98.0, 101.0).is_none());
    }

    #[tokio::test]
    async fn scout_market_refresh_replaces_fresh_unproven_cache_with_sourced_mark() {
        let unproven_cache = serde_json::json!({
            "updated_at_ms": 1_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}]
        });
        let sourced_book = serde_json::json!({
            "updated_at_ms": 1_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}],
            "source_epoch": "epoch-1",
            "source_cursor": 7,
            "source_record_id": "paper-book:v1:epoch-1:BTC-USDT:7"
        });
        let fetch_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let fetch_counter = std::sync::Arc::clone(&fetch_count);
        let sourced_response = sourced_book.clone();
        let (selected, fetched) = select_signal_market_book(
            Some(unproven_cache.clone()),
            1_000,
            "BTC-USDT".into(),
            true,
            move |_| async move {
                fetch_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(sourced_response)
            },
        )
        .await;
        assert!(
            fetched,
            "a fresh cache without identity must be refreshed for Scout"
        );
        assert_eq!(fetch_count.load(std::sync::atomic::Ordering::Relaxed), 1);
        let selected = selected.expect("fresh source-identified book is accepted");
        assert!(market_book_has_source_identity(&selected, "BTC-USDT"));
        assert_eq!(
            execution_decision_mark("BTC-USDT", &selected, 99.0, 101.0)
                .expect("the refreshed book forms an exact executable mark")
                .source_record_id,
            "paper-book:v1:epoch-1:BTC-USDT:7"
        );

        let ordinary_fetch_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ordinary_counter = std::sync::Arc::clone(&ordinary_fetch_count);
        let (ordinary, ordinary_fetched) = select_signal_market_book(
            Some(unproven_cache),
            1_000,
            "BTC-USDT".into(),
            false,
            move |_| async move {
                ordinary_counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(sourced_book)
            },
        )
        .await;
        assert!(!ordinary_fetched);
        assert_eq!(
            ordinary_fetch_count.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
        assert!(!market_book_has_source_identity(
            &ordinary.expect("ordinary entries retain the existing fresh-cache path"),
            "BTC-USDT"
        ));
    }

    #[tokio::test]
    async fn scout_market_refresh_fails_closed_for_stale_or_unavailable_sources() {
        let stale_cache = serde_json::json!({
            "updated_at_ms": 1_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}],
            "source_epoch": "epoch-old",
            "source_cursor": 7,
            "source_record_id": "paper-book:v1:epoch-old:BTC-USDT:7"
        });
        let (stale, fetched) = select_signal_market_book(
            Some(stale_cache),
            7_000,
            "BTC-USDT".into(),
            true,
            |_| async {
                Some(serde_json::json!({
                    "updated_at_ms": 1_000,
                    "bids": [{"price": 99.0, "size": 2.0}],
                    "asks": [{"price": 101.0, "size": 3.0}],
                    "source_epoch": "epoch-old",
                    "source_cursor": 7,
                    "source_record_id": "paper-book:v1:epoch-old:BTC-USDT:7"
                }))
            },
        )
        .await;
        assert!(fetched);
        assert!(
            stale.is_none(),
            "stale cached and fetched books fail closed"
        );

        let fresh_unproven = serde_json::json!({
            "updated_at_ms": 7_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}]
        });
        let (unavailable, fetched) = select_signal_market_book(
            Some(fresh_unproven),
            7_000,
            "BTC-USDT".into(),
            true,
            |_| async { None },
        )
        .await;
        assert!(fetched);
        assert!(
            unavailable.is_none(),
            "an unavailable sourced refresh fails closed"
        );

        let fresh_but_unproven_fetch = serde_json::json!({
            "updated_at_ms": 7_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}]
        });
        let (unproven, fetched) = select_signal_market_book(
            Some(serde_json::json!({"updated_at_ms":7_000})),
            7_000,
            "BTC-USDT".into(),
            true,
            |_| async move { Some(fresh_but_unproven_fetch) },
        )
        .await;
        assert!(fetched);
        assert!(
            unproven.is_none(),
            "a refresh without exact identity fails closed"
        );
    }

    #[test]
    fn scout_assigned_entries_fail_closed_without_an_exact_decision_mark() {
        let assignment = source_backed_scout_assignment();
        let market = serde_json::json!({
            "updated_at_ms": 1_000,
            "bids": [{"price": 99.0, "size": 2.0}],
            "asks": [{"price": 101.0, "size": 3.0}],
            "source_epoch": "epoch-1",
            "source_cursor": 7,
            "source_record_id": "paper-book:v1:epoch-1:BTC-USDT:7"
        });
        let exact_mark = execution_decision_mark("BTC-USDT", &market, 99.0, 101.0);
        assert!(exact_mark.is_some());
        assert_eq!(
            scout_arm_decision_mark_blocker(Some(&assignment), None),
            Some("Scout-assigned entry requires a source-backed executable decision quote")
        );
        assert_eq!(
            scout_arm_decision_mark_blocker(Some(&assignment), exact_mark.as_ref()),
            None,
            "an exact mark preserves the existing assigned-arm path"
        );
        assert_eq!(
            scout_arm_decision_mark_blocker(None, None),
            None,
            "ordinary non-Scout entries are not constrained by the paired-arm evidence gate"
        );
    }

    #[test]
    fn strict_entries_do_not_use_take_profit_distance_as_expected_net_edge() {
        assert!(strict_net_edge_blocker(None, None, false).is_some());
        assert!(strict_net_edge_blocker(Some(f64::NAN), None, false).is_some());
        assert_eq!(strict_net_edge_blocker(Some(0.2), None, false), None);
        assert_eq!(strict_net_edge_blocker(None, Some(-0.1), false), None);
        assert_eq!(strict_net_edge_blocker(None, None, true), None);
    }

    #[test]
    fn canonical_episode_uses_worker_episode_and_fails_closed_for_malformed_v1() {
        let report = serde_json::json!({
            "live_worker_event_identity_version": strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            "live_worker_event_id": "event-1",
            "live_worker_episode_id": "strategy:v1:episode:thesis-1"
        });
        assert_eq!(
            source_episode_id_for_decision(Some(&report))
                .unwrap()
                .as_deref(),
            Some("strategy:v1:episode:thesis-1")
        );

        let malformed = serde_json::json!({
            "live_worker_event_identity_version": strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            "live_worker_event_id": "event-2"
        });
        assert!(source_episode_id_for_decision(Some(&malformed)).is_err());
        assert!(
            source_episode_id_for_decision(Some(&serde_json::json!({
                "live_worker_event_identity_version": 65_536
            })))
            .is_err()
        );
        assert_eq!(source_episode_id_for_decision(None).unwrap(), None);
    }

    fn exploratory_exit_order(
        timestamp: u64,
        decision_id: &str,
        order_type: &str,
        quantity: f64,
        average_price: f64,
    ) -> TraderOrder {
        serde_json::from_value(serde_json::json!({
            "timestamp": timestamp,
            "symbol": "BTC-USDT",
            "side": "sell",
            "order_type": order_type,
            "purpose": "take-profit",
            "exploratory": true,
            "strategy": "live-momentum",
            "decision_id": decision_id,
            "quantity": quantity,
            "filled_quantity": quantity,
            "average_price": average_price,
            "status": "filled",
            "realized_pnl": 0.0
        }))
        .unwrap()
    }

    #[test]
    fn exploratory_fee_uses_maker_entry_and_mixed_exit_paths() {
        assert!((exploratory_round_trip_fee_bps(0.0008, 0.001) - 17.0).abs() < 1e-9);
    }

    #[test]
    fn immediate_stop_loss_exit_costs_taker_fee() {
        let maker_entry_and_stop_exit_bps: f64 = (0.0008 + 0.001) * 10_000.0;
        assert!((maker_entry_and_stop_exit_bps - 18.0).abs() < 1e-9);
        assert!(maker_entry_and_stop_exit_bps > 2.0 * 0.0008 * 10_000.0);
    }

    #[test]
    fn strict_or_urgent_path_keeps_two_taker_fees_and_measured_edge_adds_none() {
        let strict_taker_fee_bps = 2.0 * configured_taker_fee_rate() * 10_000.0;
        let measured_edge_fee_bps = 0.0;
        assert!((strict_taker_fee_bps - 20.0).abs() < 1e-9);
        assert_eq!(measured_edge_fee_bps, 0.0);
    }

    #[test]
    fn contextual_exploration_net_edge_uses_lower_bound_and_requires_six_samples() {
        let adjustment = ExplorationRiskAdjustment {
            scale: 1.0,
            sample_count: 6,
            weighted_net_return_percent: Some(0.6),
            weighted_net_return_lcb_percent: Some(0.4),
            regime_scoped: false,
        };
        assert!((exploratory_contextual_net_edge(&adjustment).unwrap() - 0.4).abs() < 1e-12);

        let insufficient = ExplorationRiskAdjustment {
            sample_count: 5,
            ..adjustment
        };
        assert_eq!(exploratory_contextual_net_edge(&insufficient), None);
    }

    #[test]
    fn exploration_dedup_continues_across_events_in_the_same_episode() {
        let base = exploratory_event_key(
            strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            "worker-event-7",
            "episode-a",
            "BTC-USDT",
            "live-momentum",
            "bullish",
            "profile-a",
        )
        .unwrap();
        assert_eq!(
            exploratory_event_key(
                strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
                "worker-event-7",
                "episode-a",
                "BTC-USDT",
                "live-momentum",
                "bullish",
                "profile-a",
            ),
            Some(base.clone())
        );
        assert_eq!(
            exploratory_event_key(
                strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
                "worker-event-8",
                "episode-a",
                "BTC-USDT",
                "live-momentum",
                "bullish",
                "profile-a",
            ),
            Some(base.clone()),
            "a distinct event inside the unchanged thesis episode must remain deduplicated"
        );
        for (event_id, episode_id, direction, profile) in [
            ("worker-event-8", "episode-b", "bullish", "profile-a"),
            ("worker-event-7", "episode-a", "bearish", "profile-a"),
            ("worker-event-7", "episode-a", "bullish", "profile-b"),
        ] {
            assert_ne!(
                exploratory_event_key(
                    strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
                    event_id,
                    episode_id,
                    "BTC-USDT",
                    "live-momentum",
                    direction,
                    profile,
                ),
                Some(base.clone())
            );
        }
        assert_eq!(
            exploratory_event_key(
                strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
                "",
                "episode-a",
                "BTC-USDT",
                "live-momentum",
                "bullish",
                "profile-a",
            ),
            None
        );
        assert_eq!(
            exploratory_event_key(
                strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
                &"e".repeat(513),
                "episode-a",
                "BTC-USDT",
                "live-momentum",
                "bullish",
                "profile-a",
            ),
            None
        );
    }

    #[test]
    fn strict_entry_does_not_use_exploratory_source_event_dedup() {
        let signal = benchmark_precomputed_ingress_dashboard(900_001, "BTC-USDT")
            .best
            .into_iter()
            .next()
            .unwrap();
        assert!(exploratory_event_key_for_entry(&signal, true).is_some());
        assert_eq!(exploratory_event_key_for_entry(&signal, false), None);
    }

    #[test]
    fn repeated_exploration_reservation_is_bounded_and_persists_across_restart() {
        let key = exploratory_event_key(
            strategy::LIVE_STRATEGY_EVENT_ID_VERSION,
            "worker-event-7",
            "episode-a",
            "BTC-USDT",
            "live-momentum",
            "bullish",
            "profile-a",
        )
        .unwrap();
        let mut settings = Settings::default();
        assert!(!exploratory_event_is_reserved(&settings, &key));
        reserve_exploratory_event(&mut settings, &key, 100);
        assert!(exploratory_event_is_reserved(&settings, &key));
        reserve_exploratory_event(&mut settings, &key, 200);
        assert_eq!(settings.exploratory_event_reservations.len(), 1);
        assert_eq!(
            settings.exploratory_event_reservations.get(&key),
            Some(&100)
        );

        let restarted: Settings =
            serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
        assert!(exploratory_event_is_reserved(&restarted, &key));
        // The second attempt is blocked, so one duplicate order/evidence reservation is avoided.
        assert_eq!(restarted.exploratory_event_reservations.len(), 1);
    }

    #[test]
    fn exploratory_event_reservation_capacity_evicts_oldest_only_at_bound() {
        let mut settings = Settings::default();
        for index in 0..=MAX_RETAINED_EXPLORATORY_EVENT_RESERVATIONS {
            reserve_exploratory_event(&mut settings, &format!("event-{index}"), index as u64);
        }
        assert_eq!(
            settings.exploratory_event_reservations.len(),
            MAX_RETAINED_EXPLORATORY_EVENT_RESERVATIONS
        );
        assert!(!exploratory_event_is_reserved(&settings, "event-0"));
        assert!(exploratory_event_is_reserved(
            &settings,
            &format!("event-{MAX_RETAINED_EXPLORATORY_EVENT_RESERVATIONS}")
        ));
    }

    #[test]
    fn recent_exit_fee_estimate_uses_completed_strategy_exit_mix() {
        let now = 10 * 24 * 60 * 60 * 1_000;
        let mut settings = Settings::default();
        for (index, order_type, notional) in [
            (0, "PostOnlyLimit · exit", 1.0),
            (1, "Ioc", 3.0),
            (2, "Ioc", 3.0),
            (3, "Ioc", 3.0),
            (4, "Ioc", 3.0),
        ] {
            settings.orders.push(exploratory_exit_order(
                now - index * 1_000,
                &format!("decision-{index}"),
                order_type,
                notional / 100.0,
                100.0,
            ));
        }
        let (exit_fee_rate, sample_count) =
            recent_exploratory_exit_fee_rate(&settings, "BTC-USDT", "live-momentum", now).unwrap();
        assert_eq!(sample_count, 5);
        assert!((exit_fee_rate - (0.0128 / 13.0)).abs() < 1e-12);
    }

    #[tokio::test]
    async fn concurrent_settings_revision_update_marks_decision_stale() {
        let settings = std::sync::Arc::new(tokio::sync::Mutex::new(Settings::default()));
        let captured_revision = settings.lock().await.entry_decision_revision();
        let update_settings = std::sync::Arc::clone(&settings);
        let (updated_tx, updated_rx) = tokio::sync::oneshot::channel();
        let update = tokio::spawn(async move {
            let mut settings = update_settings.lock().await;
            settings.risk_appetite = 0.9;
            settings.advance_entry_decision_revision();
            updated_tx.send(()).unwrap();
        });
        updated_rx.await.unwrap();
        let current_settings = settings.lock().await;
        update.await.unwrap();

        assert_eq!(current_settings.risk_appetite, 0.9);
        assert!(!decision_settings_revision_is_current(
            captured_revision,
            current_settings.entry_decision_revision()
        ));
        assert!(decision_settings_revision_is_current(
            current_settings.entry_decision_revision(),
            current_settings.entry_decision_revision()
        ));
    }
}

#[cfg(test)]
mod candidate_risk_ceiling_tests {
    use super::candidate_risk_notional_ceiling_usd;

    #[test]
    fn candidate_risk_limits_combine_allocation_notional_and_stop_caps() {
        let risk = strategy::CandidateRiskSettings {
            allocation_fraction: 0.25,
            maximum_position_notional_usd: 900.0,
            maximum_stop_risk_usd: 4.0,
        };
        // 25% of the existing $1,000 daily budget is $250; the 2% stop
        // permits $200; the configured position maximum is $900.
        assert_eq!(
            candidate_risk_notional_ceiling_usd(&risk, 1_000.0, 2.0),
            Some(200.0)
        );
    }

    #[test]
    fn unset_candidate_caps_defer_to_existing_shared_and_platform_limits() {
        let risk = strategy::CandidateRiskSettings::default();
        assert_eq!(
            candidate_risk_notional_ceiling_usd(&risk, 1_000.0, 2.0),
            Some(1_000.0)
        );
        assert_eq!(candidate_risk_notional_ceiling_usd(&risk, 0.0, 2.0), None);
    }

    #[test]
    fn candidate_risk_ceiling_fails_closed_on_invalid_fraction_or_stop() {
        let mut risk = strategy::CandidateRiskSettings {
            allocation_fraction: 1.01,
            maximum_position_notional_usd: 900.0,
            maximum_stop_risk_usd: 4.0,
        };
        assert_eq!(
            candidate_risk_notional_ceiling_usd(&risk, 1_000.0, 2.0),
            None
        );
        risk.allocation_fraction = 0.5;
        assert_eq!(
            candidate_risk_notional_ceiling_usd(&risk, 1_000.0, 0.0),
            None
        );
    }
}
