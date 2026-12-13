const LEARNING_HALF_LIFE_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn utc_day_start_ms() -> u64 {
    current_time_ms() / 86_400_000 * 86_400_000
}

#[cfg(test)]
fn decay_learning_stats(stats: &mut LearningStats, now_ms: u64) {
    if stats.updated_at_ms == 0 {
        // Legacy persisted profiles have no timestamp; begin their decay clock
        // when first read after this version is deployed.
        stats.updated_at_ms = now_ms;
        return;
    }
    let elapsed_ms = now_ms.saturating_sub(stats.updated_at_ms);
    if elapsed_ms == 0 {
        return;
    }
    let weight = 0.5_f64.powf(elapsed_ms as f64 / LEARNING_HALF_LIFE_MS as f64);
    stats.samples = (stats.samples as f64 * weight).round() as usize;
    stats.positive = ((stats.positive as f64 * weight).round() as usize).min(stats.samples);
    stats.realized_pnl *= weight;
    stats.updated_at_ms = now_ms;
}

fn record_closed_trade_outcome(
    settings: &mut Settings,
    return_percent: f64,
    realized_usd: f64,
    fees_usd: f64,
    audit: ClosedTradeAuditRecord,
) {
    // Closed spot trades cannot lose more than their entry notional. Reject
    // malformed returns before they enter the persisted rolling statistics.
    if !return_percent.is_finite() || !realized_usd.is_finite() || !fees_usd.is_finite() {
        return;
    }
    let audit = if return_percent < -100.0 {
        ClosedTradeAuditRecord {
            status: ClosedTradeAuditStatus::NeedsAudit,
            reason: Some("closed_spot_return_below_minus_100_percent".into()),
            ..audit
        }
    } else {
        audit
    };
    // These parallel arrays are a persisted legacy format. Discard an already
    // misaligned window rather than attaching new money values to old returns.
    let count = settings.closed_trade_returns_percent.len();
    if settings.closed_trade_timestamps_ms.len() != count
        || settings.closed_trade_realized_usd.len() != count
        || settings.closed_trade_fees_usd.len() != count
    {
        settings.closed_trade_returns_percent.clear();
        settings.closed_trade_timestamps_ms.clear();
        settings.closed_trade_realized_usd.clear();
        settings.closed_trade_fees_usd.clear();
        settings.closed_trade_audit.clear();
    }
    settings
        .closed_trade_audit
        .resize(count, ClosedTradeAuditRecord::default());
    settings.closed_trade_audit.truncate(count);
    settings.closed_trade_returns_percent.push(return_percent);
    settings.closed_trade_timestamps_ms.push(current_time_ms());
    settings.closed_trade_realized_usd.push(realized_usd);
    settings.closed_trade_fees_usd.push(fees_usd);
    settings.closed_trade_audit.push(audit);
    let excess = settings
        .closed_trade_returns_percent
        .len()
        .saturating_sub(settings.closed_trade_window);
    if excess > 0 {
        settings.closed_trade_returns_percent.drain(0..excess);
        settings.closed_trade_timestamps_ms.drain(0..excess);
        settings.closed_trade_realized_usd.drain(0..excess);
        settings.closed_trade_fees_usd.drain(0..excess);
        settings.closed_trade_audit.drain(0..excess);
    }
    settings.advance_entry_decision_revision();
}

fn closed_trade_audit_for_position(
    position: &TraderPosition,
    symbol: &str,
    replay_context: Option<&strategy::TradeReplayContext>,
) -> ClosedTradeAuditRecord {
    let identity = position.lifecycle_identity.as_ref();
    let lineage_required = position.exploratory
        || position.scout_entry
        || identity.is_some_and(|identity| identity.entry_policy == "exploratory");
    let lineage_complete = identity.is_some_and(|identity| {
        replay_context.is_some()
            && authoritative_outcome_lineage_is_complete(
                identity,
                replay_context,
                &format!("trade:{}", position.trade_id.as_deref().unwrap_or_default()),
            )
    });
    let reason = if position.entry_context == UNATTRIBUTED_POSITION_MANAGER_CONTEXT {
        Some("unattributed_position_manager_reconciliation")
    } else if position.trade_id.as_deref().is_none_or(str::is_empty) {
        Some("missing_stable_trade_identity")
    } else if lineage_required && !lineage_complete {
        Some("exploratory_outcome_lineage_incomplete")
    } else {
        None
    };
    let needs_audit = reason.is_some();
    ClosedTradeAuditRecord {
        status: if needs_audit {
            ClosedTradeAuditStatus::NeedsAudit
        } else {
            ClosedTradeAuditStatus::Eligible
        },
        reason: reason.map(str::to_owned),
        symbol: Some(symbol.to_owned()),
        trade_id: position.trade_id.clone(),
    }
}

fn authoritative_outcome_lineage_is_complete(
    identity: &CanonicalLifecycleIdentity,
    replay_context: Option<&strategy::TradeReplayContext>,
    event_id: &str,
) -> bool {
    authoritative_outcome_lineage_blockers(identity, replay_context, event_id).is_empty()
}

pub(super) fn authoritative_outcome_lineage_blockers(
    identity: &CanonicalLifecycleIdentity,
    replay_context: Option<&strategy::TradeReplayContext>,
    event_id: &str,
) -> Vec<&'static str> {
    let mut blockers = Vec::new();
    if identity.schema_version < 1 {
        blockers.push("lifecycle_schema_version");
    }
    let Some(lineage) = replay_context.and_then(|context| context.lineage.as_ref()) else {
        blockers.push("trade_outcome_lineage");
        return blockers;
    };
    let nonempty = |value: &Option<String>| {
        value
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    };
    let mut check = |valid: bool, name| {
        if !valid {
            blockers.push(name)
        }
    };
    check(lineage.outcome_event_id == event_id, "outcome_event_id");
    check(
        nonempty(&lineage.source_event_id),
        "source_event_id_missing",
    );
    check(
        lineage.source_event_id != lineage.episode_id,
        "source_event_id_equals_episode_id",
    );
    check(nonempty(&lineage.episode_id), "episode_id_missing");
    check(
        lineage.episode_id.as_deref() == Some(identity.episode_id.as_str()),
        "episode_id_mismatch",
    );
    check(nonempty(&lineage.opportunity_id), "opportunity_id_missing");
    check(
        lineage.opportunity_id.as_deref() == Some(identity.opportunity_id.as_str()),
        "opportunity_id_mismatch",
    );
    check(nonempty(&lineage.trade_id), "trade_id_missing");
    check(
        lineage.trade_id.as_deref() == Some(identity.trade_id.as_str()),
        "trade_id_mismatch",
    );
    check(nonempty(&lineage.profile_hash), "profile_hash_missing");
    check(
        lineage.profile_hash == identity.profile_hash,
        "profile_hash_mismatch",
    );
    check(
        lineage.profile_version == identity.profile_version && lineage.profile_version.is_some(),
        "profile_version_mismatch_or_missing",
    );
    check(nonempty(&lineage.execution_mode), "execution_mode_missing");
    check(
        lineage.execution_mode.as_deref() == Some(identity.execution_mode.as_str()),
        "execution_mode_mismatch",
    );
    check(nonempty(&lineage.entry_policy), "entry_policy_missing");
    check(
        lineage.entry_policy.as_deref() == Some(identity.entry_policy.as_str()),
        "entry_policy_mismatch",
    );
    check(nonempty(&lineage.source), "lifecycle_source_missing");
    check(
        lineage.source.as_deref() == Some(identity.source.as_str()),
        "lifecycle_source_mismatch",
    );
    check(!lineage.entry_fill_ids.is_empty(), "entry_fill_ids_missing");
    check(!lineage.exit_fill_ids.is_empty(), "exit_fill_ids_missing");
    check(
        lineage
            .entry_fill_ids
            .iter()
            .chain(&lineage.exit_fill_ids)
            .all(|id| !id.trim().is_empty()),
        "fill_id_empty",
    );
    check(
        lineage
            .entry_fill_ids
            .iter()
            .all(|id| !lineage.exit_fill_ids.contains(id)),
        "entry_exit_fill_id_overlap",
    );
    check(nonempty(&lineage.fee_currency), "fee_currency_missing");
    check(lineage.fees_complete, "fee_lineage_incomplete");
    blockers
}

#[cfg(test)]
fn strategy_scout_learning_key(symbol: &str, strategy: &str, scenario: &str) -> String {
    format!("scout:{symbol}:{strategy}:{scenario}")
}

#[cfg(test)]
fn strategy_parameter_probe_learning_key(
    symbol: &str,
    strategy: &str,
    parameter: &str,
    value: f64,
) -> String {
    format!("probe:{symbol}:{strategy}:{parameter}:{value:.8}")
}

#[cfg(test)]
fn strategy_parameter_scout_combination_learning_key(
    symbol: &str,
    strategy: &str,
    combination: &str,
) -> String {
    format!("probe_combo_scout:{symbol}:{strategy}:{combination}")
}

#[cfg(test)]
fn strategy_parameter_scout_probe_learning_key(
    symbol: &str,
    strategy: &str,
    parameter: &str,
    value: f64,
) -> String {
    format!("probe_scout:{symbol}:{strategy}:{parameter}:{value:.8}")
}

fn record_strategy_trade_outcome(
    settings: &mut Settings,
    symbol: &str,
    strategy: Option<&str>,
    learning_context: Option<&str>,
    _scout: bool,
    realized_pnl_usd: f64,
    net_return_percent: Option<f64>,
    entry_decision: Option<&serde_json::Value>,
    trade_id: Option<&str>,
    replay_context: Option<strategy::TradeReplayContext>,
) -> bool {
    if strategy == Some("unattributed")
        || learning_context == Some(UNATTRIBUTED_POSITION_MANAGER_CONTEXT)
    {
        return false;
    }
    // A context or symbol is not a per-trade identity. Using either as an
    // event ID causes unrelated legacy closes to collide in Learning's
    // durable feedback dedupe set, so only stable trade IDs may be ingested.
    let Some(trade_id) = trade_id.filter(|value| !value.is_empty()) else {
        return false;
    };
    let event_id = format!("trade:{trade_id}");
    // Reservations are keyed by their decision ID, while close callbacks carry
    // the stable trade ID. Keep both lookup forms because older persisted
    // positions can retain a trade-keyed link, but the canonical reservation
    // path stores the decision-keyed link.
    let lifecycle_identity = settings
        .canonical_lifecycle_links
        .get(trade_id)
        .or_else(|| {
            settings
                .canonical_lifecycle_links
                .values()
                .find(|identity| identity.trade_id == trade_id)
        });
    if _scout || lifecycle_identity.is_some_and(|identity| identity.entry_policy == "exploratory") {
        if !lifecycle_identity.is_some_and(|identity| {
            authoritative_outcome_lineage_is_complete(identity, replay_context.as_ref(), &event_id)
        }) {
            return false;
        }
    }
    if settings.closed_trade_audit.iter().rev().any(|audit| {
        audit.trade_id.as_deref() == Some(trade_id)
            && audit.status == ClosedTradeAuditStatus::NeedsAudit
    }) {
        return false;
    }
    // Closed spot trades cannot lose more than their entry notional. Keep
    // strategy-specific feedback aligned with the legacy closed-trade window
    // and activity metrics, which already reject returns below -100%.
    let Some(net_return_percent) =
        net_return_percent.filter(|value| value.is_finite() && *value >= -100.0)
    else {
        return false;
    };
    if !realized_pnl_usd.is_finite() {
        return false;
    }
    // Scout fills are deliberately small, but still provide strategy-specific
    // evidence for tuning the profile that produced them.
    if let Some(strategy) = strategy {
        let mut added = false;
        let profile_symbol = entry_decision
            .and_then(|decision| decision.get("scout_parameter_profile_symbol"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(symbol);
        let mut parameters = entry_decision
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| Some((key.clone(), value.as_f64()?)))
            .collect::<BTreeMap<_, _>>();
        if let Some(kind) = Strategy::from_name(strategy) {
            let specs = kind.parameter_specs();
            if specs
                .iter()
                .any(|spec| !parameters.contains_key(spec.key.as_str()))
            {
                let signal_parameters = parameters.clone();
                parameters = learned_strategy_parameter_profile(settings, profile_symbol, kind)
                    .parameters
                    .into_iter()
                    .map(|parameter| (parameter.key, parameter.value))
                    .collect();
                parameters.extend(signal_parameters);
                if let Some(decision) = entry_decision {
                    if let (Some(key), Some(value)) = (
                        decision
                            .get("scout_parameter_key")
                            .and_then(serde_json::Value::as_str),
                        decision
                            .get("scout_parameter_value")
                            .and_then(serde_json::Value::as_f64),
                    ) {
                        if !key.starts_with("combo:") {
                            parameters.insert(key.to_owned(), value);
                        } else if let Some(variant) = parse_scout_combination(key, kind) {
                            parameters.extend(variant);
                        }
                    }
                }
            }
        }
        let profile_id = strategy::profile_id(profile_symbol, strategy, &parameters);
        let threshold_observations = entry_decision
            .and_then(|decision| threshold_observation(strategy, decision))
            .map(|(parameter_key, threshold, feature_value)| {
                vec![strategy::StrategyThresholdObservation {
                    parameter_key: parameter_key.as_str().to_owned(),
                    threshold,
                    feature_value,
                }]
            })
            .unwrap_or_default();
        if !settings.feedback_outbox.iter().any(|event| matches!(event,
            strategy::FeedbackEvent::TradeOutcome { event_id: pending, .. } if pending == &event_id
        )) {
            settings.feedback_outbox.push(strategy::FeedbackEvent::TradeOutcome {
                event_id,
                schema_version: lifecycle_identity.map(|identity| identity.schema_version),
                trade_id: lifecycle_identity.map(|identity| identity.trade_id.clone()),
                opportunity_id: lifecycle_identity.map(|identity| identity.opportunity_id.clone()),
                episode_id: lifecycle_identity.map(|identity| identity.episode_id.clone()),
                profile_hash: lifecycle_identity.and_then(|identity| identity.profile_hash.clone()),
                profile_version: lifecycle_identity.and_then(|identity| identity.profile_version),
                execution_mode: lifecycle_identity.map(|identity| identity.execution_mode.clone()),
                entry_policy: lifecycle_identity.map(|identity| identity.entry_policy.clone()),
                source: lifecycle_identity.map(|identity| identity.source.clone()),
                observed_at_ms: current_time_ms(),
                learning_context: learning_context.map(str::to_owned),
                symbol: profile_symbol.to_owned(),
                strategy: strategy.to_owned(),
                profile_id,
                entry_profile_id: lifecycle_identity.and_then(|identity| identity.profile_id.clone()),
                parameters,
                // Real trade outcomes update profile statistics, while
                // parameter changes require a successful parameter-specific
                // scout comparison.
                specs: Vec::new(),
                scout: _scout,
                realized_pnl_usd,
                net_return_percent,
                threshold_observations,
                replay_context,
            });
            added = true;
        }
        added
    } else {
        false
    }
}

fn replay_context_from_close_audit(
    audit: &serde_json::Value,
) -> Option<strategy::TradeReplayContext> {
    let entry_timestamp_ms = audit["entry_timestamp_ms"]
        .as_u64()
        .or_else(|| audit["entry_context"]["timestamp_ms"].as_u64())?;
    let fills = audit["exit_fills"].as_array()?;
    let (mut quantity, mut notional, mut exit_fees, mut exit_timestamp_ms) = (0.0, 0.0, 0.0, 0);
    for fill in fills {
        let fill_quantity = fill["quantity"].as_f64()?;
        let fill_price = fill["execution_price"]
            .as_f64()
            .or_else(|| fill["price"].as_f64())?;
        let fill_timestamp = fill["timestamp"].as_u64()?;
        let fee = fill["fee"].as_f64().unwrap_or_default();
        if !fill_quantity.is_finite()
            || fill_quantity <= 0.0
            || !fill_price.is_finite()
            || fill_price <= 0.0
            || !fee.is_finite()
            || fee < 0.0
        {
            return None;
        }
        quantity += fill_quantity;
        notional += fill_quantity * fill_price;
        exit_fees += fee;
        exit_timestamp_ms = exit_timestamp_ms.max(fill_timestamp);
    }
    let entry_price = audit["entry_average_price"]
        .as_f64()
        .or_else(|| audit["entry_context"]["average_price"].as_f64())?;
    let entry_quantity = audit["entry_quantity"]
        .as_f64()
        .or_else(|| audit["entry_context"]["quantity"].as_f64())?;
    let entry_fees = audit["entry_fees_paid"]
        .as_f64()
        .or_else(|| audit["entry_context"]["total_entry_fees_paid"].as_f64())?;
    let exit_price = (quantity > 0.0).then_some(notional / quantity)?;
    let side = audit["entry_position_side"].as_str()?.to_owned();
    if entry_timestamp_ms == 0
        || exit_timestamp_ms <= entry_timestamp_ms
        || !entry_price.is_finite()
        || entry_price <= 0.0
        || !entry_quantity.is_finite()
        || entry_quantity <= 0.0
        || quantity + 1e-12 < entry_quantity
        || !entry_fees.is_finite()
        || entry_fees < 0.0
    {
        return None;
    }
    let mut context = strategy::TradeReplayContext {
        market_symbol: audit["symbol"].as_str()?.to_owned(),
        entry_timestamp_ms,
        exit_timestamp_ms,
        side,
        entry_price,
        exit_price,
        quantity: entry_quantity,
        entry_fees,
        exit_fees,
        entry_walk_forward_evidence: serde_json::from_value(
            audit["strategy_decision"]["strategy_walk_forward"].clone(),
        )
        .ok(),
        // The fill prices and fees are known; historical executable quotes
        // needed to compare alternate exit costs are not present here.
        execution_costs_complete: false,
        lineage: None,
    };
    if let (Some(trade_key), Ok(identity)) = (
        audit["trade_id"].as_str(),
        serde_json::from_value::<CanonicalLifecycleIdentity>(
            audit["entry_context"]["lifecycle_identity"].clone(),
        ),
    ) {
        let entry_fill_ids = audit["entry_context"]["entry_fill_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let exit_fill_ids = fills
            .iter()
            .filter_map(|fill| fill["fill_id"].as_str())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut fee_currencies = audit["entry_context"]["entry_fee_currencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let mut fees_complete = audit["entry_context"]["entry_fill_costs_complete"].as_bool()
            == Some(true)
            && !entry_fill_ids.is_empty()
            && !exit_fill_ids.is_empty();
        for fill in fills {
            if fill["fee_known"].as_bool() != Some(true) {
                fees_complete = false;
            }
            if let Some(currency) = fill["fee_currency"]
                .as_str()
                .filter(|value| !value.trim().is_empty())
            {
                fee_currencies.insert(currency.to_owned());
            } else {
                fees_complete = false;
            }
        }
        let fee_currency =
            (fee_currencies.len() == 1).then(|| fee_currencies.into_iter().next().unwrap());
        fees_complete &= fee_currency.is_some();
        context.lineage = Some(strategy::TradeOutcomeLineage {
            outcome_event_id: format!("trade:{trade_key}"),
            source_event_id: audit["strategy_decision"]["live_worker_event_id"]
                .as_str()
                .map(str::to_owned),
            episode_id: Some(identity.episode_id.clone()),
            opportunity_id: Some(identity.opportunity_id.clone()),
            trade_id: Some(identity.trade_id.clone()),
            profile_hash: identity.profile_hash,
            profile_version: identity.profile_version,
            execution_mode: Some(identity.execution_mode),
            entry_policy: Some(identity.entry_policy),
            source: Some(identity.source),
            entry_fill_ids,
            exit_fill_ids,
            fee_currency,
            fees_complete,
            evidence_gain_correlation: audit["strategy_decision"]["evidence_gain_correlation_id"]
                .as_str()
                .map(str::to_owned),
            structure_attribution: identity.structure_attribution,
            structure_policy_reference: identity.structure_policy_reference,
            executable_arm_evidence: None,
            independent_reconciliation: audit
                .get("independent_reconciliation")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok()),
        });
    }
    Some(context)
}

fn build_trade_replay_context(
    market_symbol: &str,
    entry_timestamp_ms: u64,
    exit_timestamp_ms: u64,
    side: &str,
    entry_price: f64,
    exit_price: f64,
    quantity: f64,
    entry_fees: f64,
    exit_fees: f64,
    entry_walk_forward_evidence: Option<strategy::StrategyWalkForwardEvidence>,
) -> Option<strategy::TradeReplayContext> {
    if market_symbol.is_empty()
        || entry_timestamp_ms == 0
        || exit_timestamp_ms <= entry_timestamp_ms
        || ![entry_price, exit_price, quantity, entry_fees, exit_fees]
            .iter()
            .all(|v| v.is_finite())
        || entry_price <= 0.0
        || exit_price <= 0.0
        || quantity <= 0.0
        || entry_fees < 0.0
        || exit_fees < 0.0
    {
        return None;
    }
    Some(strategy::TradeReplayContext {
        market_symbol: market_symbol.to_owned(),
        entry_timestamp_ms,
        exit_timestamp_ms,
        side: side.to_owned(),
        entry_price,
        exit_price,
        quantity,
        entry_fees,
        exit_fees,
        entry_walk_forward_evidence,
        execution_costs_complete: false,
        lineage: None,
    })
}

fn entry_walk_forward_evidence(
    decision: Option<&serde_json::Value>,
) -> Option<strategy::StrategyWalkForwardEvidence> {
    let value = decision?.get("strategy_walk_forward")?.clone();
    serde_json::from_value(value).ok()
}

#[cfg(test)]
mod feedback_outbox_tests {
    use super::*;

    fn exploratory_identity() -> CanonicalLifecycleIdentity {
        CanonicalLifecycleIdentity {
            schema_version: 1,
            opportunity_id: "autotrader:v1:opportunity:explore".into(),
            episode_id: "autotrader:v1:episode:explore".into(),
            trade_id: "autotrader:v1:trade:explore".into(),
            profile_id: Some("profile-explore".into()),
            profile_hash: Some("sha256:v1:profile-explore".into()),
            profile_version: Some(3),
            structure_attribution: None,
            structure_policy_reference: None,
            execution_mode: "paper".into(),
            entry_policy: "exploratory".into(),
            source: "auto_trader_entry_reservation".into(),
        }
    }

    fn attributed_exploratory_context(
        trade_key: &str,
        identity: &CanonicalLifecycleIdentity,
    ) -> strategy::TradeReplayContext {
        strategy::TradeReplayContext {
            market_symbol: "BTC-USDT".into(),
            entry_timestamp_ms: 1_000,
            exit_timestamp_ms: 2_000,
            side: "long".into(),
            entry_price: 100.0,
            exit_price: 101.0,
            quantity: 1.0,
            entry_fees: 0.1,
            exit_fees: 0.1,
            entry_walk_forward_evidence: None,
            execution_costs_complete: false,
            lineage: Some(strategy::TradeOutcomeLineage {
                outcome_event_id: format!("trade:{trade_key}"),
                source_event_id: Some("worker-event-9".into()),
                episode_id: Some(identity.episode_id.clone()),
                opportunity_id: Some(identity.opportunity_id.clone()),
                trade_id: Some(identity.trade_id.clone()),
                profile_hash: identity.profile_hash.clone(),
                profile_version: identity.profile_version,
                execution_mode: Some(identity.execution_mode.clone()),
                entry_policy: Some(identity.entry_policy.clone()),
                source: Some(identity.source.clone()),
                entry_fill_ids: vec!["pm-fill-entry-1".into()],
                exit_fill_ids: vec!["pm-fill-exit-1".into()],
                fee_currency: Some("USDT".into()),
                fees_complete: true,
                evidence_gain_correlation: Some("evidence-9".into()),
                structure_attribution: None,
                structure_policy_reference: None,
                executable_arm_evidence: None,
                independent_reconciliation: None,
            }),
        }
    }

    #[test]
    fn closed_audit_contributes_filled_trade_replay_context() {
        let context = replay_context_from_close_audit(&serde_json::json!({
            "symbol":"BTC-USDT", "entry_timestamp_ms":1_000,
            "strategy_decision":{"strategy_walk_forward":{"sampleCount":8,"positiveNetRate":0.75,"averageNetReturnPercent":0.2,"lastSampleTimestampMs":900}},
            "entry_position_side":"long", "entry_average_price":100.0,
            "entry_quantity":2.0, "entry_fees_paid":0.1,
            "exit_fills":[{"timestamp":2_000,"quantity":1.0,"execution_price":101.0,"fee":0.05},
                           {"timestamp":3_000,"quantity":1.0,"execution_price":102.0,"fee":0.05}]
        })).unwrap();
        assert_eq!(context.market_symbol, "BTC-USDT");
        assert_eq!(context.entry_timestamp_ms, 1_000);
        assert_eq!(context.exit_timestamp_ms, 3_000);
        assert_eq!(context.exit_price, 101.5);
        assert_eq!(context.quantity, 2.0);
        assert!(!context.execution_costs_complete);
        assert_eq!(context.entry_walk_forward_evidence.unwrap().sample_count, 8);
    }

    #[test]
    fn external_close_fill_price_alias_builds_replay_context() {
        let context = replay_context_from_close_audit(&serde_json::json!({
            "symbol":"ETH-USDT", "entry_timestamp_ms":1_000,
            "entry_position_side":"long", "entry_average_price":100.0,
            "entry_quantity":1.0, "entry_fees_paid":0.1,
            "exit_fills":[{"timestamp":2_000,"quantity":1.0,"price":101.0,"fee":0.05}]
        }))
        .expect("external audit uses the legacy price field");
        assert_eq!(context.exit_price, 101.0);
        assert_eq!(context.exit_timestamp_ms, 2_000);
    }

    #[test]
    fn completed_trade_is_queued_for_external_learning_with_its_exact_profile() {
        let mut settings = Settings::default();
        settings.canonical_lifecycle_links.insert(
            "trade-42".into(),
            CanonicalLifecycleIdentity {
                schema_version: 1,
                opportunity_id: "autotrader:v1:opportunity:17".into(),
                episode_id: "autotrader:v1:episode:17".into(),
                trade_id: "autotrader:v1:trade:17".into(),
                profile_id: Some("profile-v1".into()),
                profile_hash: None,
                profile_version: Some(4),
                structure_attribution: None,
                structure_policy_reference: None,
                execution_mode: "paper".into(),
                entry_policy: "strict".into(),
                source: "auto_trader_entry_reservation".into(),
            },
        );
        let decision = serde_json::json!({
            "strategy_parameters": { "minimum_momentum": 0.003 },
            "learning_profile_id": "ignored-stale-id"
        });
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("scout:btc"),
            false,
            1.25,
            Some(0.8),
            Some(&decision),
            Some("trade-42"),
            None,
        );
        assert!(
            settings.learning.is_empty(),
            "the trader must not update learner state inline"
        );
        let Some(FeedbackEvent::TradeOutcome {
            event_id,
            schema_version,
            trade_id,
            opportunity_id,
            episode_id,
            profile_hash,
            profile_version,
            execution_mode,
            entry_policy,
            source,
            entry_profile_id,
            profile_id,
            parameters,
            realized_pnl_usd,
            net_return_percent,
            ..
        }) = settings.feedback_outbox.first()
        else {
            panic!("trade outcome was not queued")
        };
        assert_eq!(event_id, "trade:trade-42");
        assert_eq!(*schema_version, Some(1));
        assert_eq!(trade_id.as_deref(), Some("autotrader:v1:trade:17"));
        assert_eq!(
            opportunity_id.as_deref(),
            Some("autotrader:v1:opportunity:17")
        );
        assert_eq!(episode_id.as_deref(), Some("autotrader:v1:episode:17"));
        assert_eq!(profile_hash.as_deref(), None);
        assert_eq!(*profile_version, Some(4));
        assert_eq!(execution_mode.as_deref(), Some("paper"));
        assert_eq!(entry_policy.as_deref(), Some("strict"));
        assert_eq!(source.as_deref(), Some("auto_trader_entry_reservation"));
        assert_eq!(entry_profile_id.as_deref(), Some("profile-v1"));
        assert_eq!(parameters["minimum_momentum"], 0.003);
        assert_eq!(
            profile_id,
            &strategy::profile_id("BTC-USDT", "live-momentum", parameters)
        );
        assert_eq!(*realized_pnl_usd, 1.25);
        assert_eq!(*net_return_percent, 0.8);
    }

    #[test]
    fn legacy_trade_outcome_does_not_receive_synthetic_lifecycle_identity() {
        let mut settings = Settings::default();
        let decision = serde_json::json!({"strategy_parameters": {"minimum_momentum": 0.003}});
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("legacy-context"),
            false,
            1.25,
            Some(0.8),
            Some(&decision),
            Some("legacy-trade"),
            None,
        );
        let Some(FeedbackEvent::TradeOutcome {
            schema_version,
            opportunity_id,
            episode_id,
            ..
        }) = settings.feedback_outbox.first()
        else {
            panic!("legacy trade outcome was not queued")
        };
        assert_eq!(*schema_version, None);
        assert_eq!(opportunity_id, &None);
        assert_eq!(episode_id, &None);
        let serialized = serde_json::to_value(settings.feedback_outbox.first().unwrap()).unwrap();
        for field in [
            "schema_version",
            "trade_id",
            "opportunity_id",
            "episode_id",
            "profile_hash",
            "profile_version",
            "execution_mode",
            "entry_policy",
            "source",
            "entry_profile_id",
        ] {
            assert!(
                serialized.get(field).is_none(),
                "legacy wire payload added {field}"
            );
        }
    }

    #[test]
    fn attributed_exploratory_close_is_queued_with_canonical_fill_lineage() {
        let mut settings = Settings::default();
        let identity = exploratory_identity();
        settings
            .canonical_lifecycle_links
            .insert("explore-key".into(), identity.clone());
        let context = attributed_exploratory_context("explore-key", &identity);
        let position = TraderPosition {
            trade_id: Some("explore-key".into()),
            lifecycle_identity: Some(identity),
            exploratory: true,
            scout_entry: true,
            ..TraderPosition::default()
        };
        let audit = closed_trade_audit_for_position(&position, "BTC-USDT", Some(&context));
        assert_eq!(audit.status, ClosedTradeAuditStatus::Eligible);
        record_closed_trade_outcome(&mut settings, 1.0, 1.0, 0.2, audit);

        assert!(record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("exploratory"),
            true,
            1.0,
            Some(1.0),
            Some(&serde_json::json!({
                "live_worker_event_id": "worker-event-9",
                "strategy_parameters": {"minimum_momentum": 0.003}
            })),
            Some("explore-key"),
            Some(context),
        ));
        let Some(FeedbackEvent::TradeOutcome {
            event_id,
            episode_id,
            opportunity_id,
            trade_id,
            replay_context: Some(context),
            ..
        }) = settings.feedback_outbox.first()
        else {
            panic!("authoritatively attributed exploratory outcome was not queued")
        };
        let lineage = context.lineage.as_ref().expect("lineage persisted");
        assert_eq!(event_id, "trade:explore-key");
        assert_eq!(lineage.outcome_event_id, *event_id);
        assert_eq!(lineage.episode_id, *episode_id);
        assert_eq!(lineage.opportunity_id, *opportunity_id);
        assert_eq!(lineage.trade_id, *trade_id);
        assert_eq!(lineage.entry_fill_ids, ["pm-fill-entry-1"]);
        assert_eq!(lineage.exit_fill_ids, ["pm-fill-exit-1"]);
        assert_eq!(lineage.fee_currency.as_deref(), Some("USDT"));
        assert!(lineage.fees_complete);
    }

    #[test]
    fn exploratory_close_resolves_decision_keyed_lifecycle_by_trade_id() {
        let mut settings = Settings::default();
        let mut identity = exploratory_identity();
        identity.trade_id = "trade-42".into();
        settings
            .canonical_lifecycle_links
            .insert("decision-42".into(), identity.clone());
        let context = attributed_exploratory_context("trade-42", &identity);
        let position = TraderPosition {
            trade_id: Some("trade-42".into()),
            lifecycle_identity: Some(identity),
            exploratory: true,
            scout_entry: true,
            ..TraderPosition::default()
        };
        let audit = closed_trade_audit_for_position(&position, "BTC-USDT", Some(&context));
        assert_eq!(audit.status, ClosedTradeAuditStatus::Eligible);
        record_closed_trade_outcome(&mut settings, 1.0, 1.0, 0.2, audit);

        assert!(record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("exploratory"),
            true,
            1.0,
            Some(1.0),
            Some(&serde_json::json!({
                "live_worker_event_id": "worker-event-42",
                "strategy_parameters": {"minimum_momentum": 0.003}
            })),
            Some("trade-42"),
            Some(context),
        ));
        assert!(matches!(
            settings.feedback_outbox.first(),
            Some(FeedbackEvent::TradeOutcome { event_id, .. }) if event_id == "trade:trade-42"
        ));
    }

    #[test]
    fn exploratory_close_with_unknown_or_incomplete_lineage_stays_quarantined() {
        let mut settings = Settings::default();
        let position = TraderPosition {
            trade_id: Some("explore-unknown".into()),
            exploratory: true,
            scout_entry: true,
            ..TraderPosition::default()
        };
        let audit = closed_trade_audit_for_position(&position, "BTC-USDT", None);
        assert_eq!(audit.status, ClosedTradeAuditStatus::NeedsAudit);
        assert_eq!(
            audit.reason.as_deref(),
            Some("exploratory_outcome_lineage_incomplete")
        );
        record_closed_trade_outcome(&mut settings, 0.5, 0.5, 0.1, audit);
        assert!(!record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("exploratory"),
            true,
            0.5,
            Some(0.5),
            Some(&serde_json::json!({"strategy_parameters":{"minimum_momentum":0.003}})),
            Some("explore-unknown"),
            None,
        ));
        assert!(settings.feedback_outbox.is_empty());
        let metrics = calculate_activity_learning_metrics(&settings, 0);
        assert_eq!(metrics.closed_trade_needs_audit_count, 1);
        assert_eq!(metrics.exit_learning_samples, 0);
    }

    #[test]
    fn missing_trade_identity_is_quarantined_instead_of_deduped_by_context() {
        let mut settings = Settings::default();
        let position = TraderPosition {
            entry_context: "btc:momentum".into(),
            strategy: Some("live-momentum".into()),
            trade_id: None,
            ..TraderPosition::default()
        };
        let audit = closed_trade_audit_for_position(&position, "BTC-USDT", None);
        assert_eq!(audit.status, ClosedTradeAuditStatus::NeedsAudit);
        assert_eq!(
            audit.reason.as_deref(),
            Some("missing_stable_trade_identity")
        );
        record_closed_trade_outcome(&mut settings, 0.5, 1.0, 0.1, audit);

        for realized_pnl in [1.0, -0.5] {
            assert!(!record_strategy_trade_outcome(
                &mut settings,
                "BTC-USDT",
                Some("live-momentum"),
                Some("btc:momentum"),
                false,
                realized_pnl,
                Some(realized_pnl),
                Some(&serde_json::json!({"strategy_parameters":{"minimum_momentum":0.003}})),
                None,
                None,
            ));
        }
        assert!(settings.feedback_outbox.is_empty());
        let metrics = calculate_activity_learning_metrics(&settings, 0);
        assert_eq!(metrics.exit_learning_samples, 0);
        assert_eq!(metrics.closed_trade_needs_audit_count, 1);
        assert_eq!(metrics.closed_trade_realized_usd, None);
    }

    #[test]
    fn completed_live_trade_includes_the_observed_threshold_feature() {
        let mut settings = Settings::default();
        let decision = serde_json::json!({
            "strategy_parameters": { "minimum_momentum": 0.003 },
            "direction": "bullish",
            "observed_insight": {
                "momentum_10s_percent": 0.01,
                "trend_5m_volatility_units": 0.02
            }
        });
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("btc:momentum"),
            false,
            1.25,
            Some(1.25),
            Some(&decision),
            Some("trade-threshold-1"),
            None,
        );
        let Some(FeedbackEvent::TradeOutcome {
            threshold_observations,
            ..
        }) = settings.feedback_outbox.first()
        else {
            panic!("trade outcome was not queued")
        };
        assert_eq!(threshold_observations.len(), 1);
        assert_eq!(threshold_observations[0].parameter_key, "minimum_momentum");
        assert_eq!(threshold_observations[0].threshold, 0.003);
        assert_eq!(threshold_observations[0].feature_value, 0.02);
    }

    #[test]
    fn unattributable_reconciliation_deltas_do_not_create_zero_return_trades() {
        let mut settings = Settings::default();
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("btc:momentum"),
            false,
            -1.25,
            None,
            Some(&serde_json::json!({})),
            Some("reconciliation-delta"),
            None,
        );
        assert!(settings.feedback_outbox.is_empty());
    }

    #[test]
    fn impossible_spot_loss_is_not_queued_for_strategy_learning() {
        let mut settings = Settings::default();
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("btc:momentum"),
            false,
            -101.0,
            Some(-100.01),
            Some(&serde_json::json!({"strategy_parameters":{"minimum_momentum":0.003}})),
            Some("impossible-loss"),
            None,
        );
        assert!(settings.feedback_outbox.is_empty());
    }

    #[test]
    fn total_loss_boundary_remains_eligible_for_strategy_learning() {
        let mut settings = Settings::default();
        record_strategy_trade_outcome(
            &mut settings,
            "BTC-USDT",
            Some("live-momentum"),
            Some("btc:momentum"),
            false,
            -100.0,
            Some(-100.0),
            Some(&serde_json::json!({"strategy_parameters":{"minimum_momentum":0.003}})),
            Some("total-loss"),
            None,
        );
        assert!(matches!(
            settings.feedback_outbox.first(),
            Some(FeedbackEvent::TradeOutcome { .. })
        ));
    }

    #[test]
    fn recovered_unattributed_close_is_persisted_for_audit_and_excluded_from_learning() {
        let mut settings = Settings::default();
        let position = TraderPosition {
            entry_context: UNATTRIBUTED_POSITION_MANAGER_CONTEXT.into(),
            trade_id: Some("recovered-trade-7".into()),
            strategy: Some("unattributed".into()),
            ..TraderPosition::default()
        };
        record_closed_trade_outcome(
            &mut settings,
            -0.5,
            -0.005,
            0.002,
            closed_trade_audit_for_position(&position, "BNB-USDT", None),
        );
        record_strategy_trade_outcome(
            &mut settings,
            "BNB-USDT",
            Some("unattributed"),
            Some(UNATTRIBUTED_POSITION_MANAGER_CONTEXT),
            false,
            -0.005,
            Some(-0.5),
            None,
            Some("recovered-trade-7"),
            None,
        );

        assert_eq!(settings.closed_trade_returns_percent, vec![-0.5]);
        assert_eq!(settings.closed_trade_realized_usd, vec![-0.005]);
        assert_eq!(settings.closed_trade_audit.len(), 1);
        assert_eq!(
            settings.closed_trade_audit[0].status,
            ClosedTradeAuditStatus::NeedsAudit
        );
        assert_eq!(
            settings.closed_trade_audit[0].reason.as_deref(),
            Some("unattributed_position_manager_reconciliation")
        );
        assert_eq!(
            settings.closed_trade_audit[0].trade_id.as_deref(),
            Some("recovered-trade-7")
        );
        assert!(settings.feedback_outbox.is_empty());
        let metrics = calculate_activity_learning_metrics(&settings, 0);
        assert_eq!(metrics.exit_learning_samples, 0);
        assert_eq!(metrics.closed_trade_realized_usd, None);
        assert_eq!(metrics.closed_trade_needs_audit_count, 1);
    }

    #[test]
    fn newly_recorded_return_below_minus_100_percent_is_retained_for_audit_only() {
        let mut settings = Settings::default();
        record_closed_trade_outcome(
            &mut settings,
            -100.01,
            -1.01,
            0.01,
            ClosedTradeAuditRecord::default(),
        );

        assert_eq!(settings.closed_trade_returns_percent, vec![-100.01]);
        assert_eq!(
            settings.closed_trade_audit[0].status,
            ClosedTradeAuditStatus::NeedsAudit
        );
        assert_eq!(
            settings.closed_trade_audit[0].reason.as_deref(),
            Some("closed_spot_return_below_minus_100_percent")
        );
        let metrics = calculate_activity_learning_metrics(&settings, 0);
        assert_eq!(metrics.exit_learning_samples, 0);
        assert_eq!(metrics.closed_trade_needs_audit_count, 1);
    }
}

fn realized_usd(settings: &Settings, symbol: &str, quote_amount: f64) -> f64 {
    quote_amount * quote_usd_rate(settings, symbol)
}

#[cfg(test)]
fn record_learning_outcome(stats: &mut LearningStats, realized_pnl: f64) {
    let now_ms = current_time_ms();
    decay_learning_stats(stats, now_ms);
    let day = utc_day();
    if stats.daily_utc_day != day {
        stats.daily_utc_day = day;
        stats.daily_samples = 0;
        stats.daily_positive = 0;
        stats.daily_realized_pnl = 0.0;
    }
    stats.daily_samples += 1;
    stats.daily_realized_pnl += realized_pnl;
    stats.samples += 1;
    stats.recent_trade_pnls.push((now_ms, realized_pnl));
    if stats.recent_trade_pnls.len() > STRATEGY_SIZING_RECENT_TRADES {
        let excess = stats.recent_trade_pnls.len() - STRATEGY_SIZING_RECENT_TRADES;
        stats.recent_trade_pnls.drain(0..excess);
    }
    if realized_pnl > 0.0 {
        stats.positive += 1;
        stats.daily_positive += 1;
    }
    stats.realized_pnl += realized_pnl;
    stats.updated_at_ms = now_ms;
}
