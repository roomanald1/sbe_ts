fn validate_active_live_strategy_profiles(
    configured: &BTreeMap<String, Vec<strategy::LiveStrategyProfile>>,
) -> Result<(), String> {
    let mut total = 0usize;
    for (strategy_name, profiles) in configured {
        let strategy = Strategy::from_name(strategy_name)
            .ok_or_else(|| format!("Unknown strategy profile set {strategy_name}"))?;
        if strategy.is_legacy_composite() {
            return Err(format!(
                "Legacy strategy {strategy_name} cannot have live profiles"
            ));
        }
        total = total.saturating_add(profiles.len());
        if total > 512 {
            return Err("At most 512 active live strategy profiles may be configured".into());
        }
        let specs = strategy.parameter_specs();
        let mut seen = BTreeSet::new();
        for profile in profiles {
            if profile.profile_symbol.trim().is_empty()
                || !seen.insert(profile.profile_id.clone())
                || profile.parameters.len() != specs.len()
                || profile
                    .parameters
                    .keys()
                    .any(|key| !specs.iter().any(|spec| spec.key.as_str() == key))
                || strategy::profile_id(&profile.profile_symbol, strategy_name, &profile.parameters)
                    != profile.profile_id
            {
                return Err(format!("Invalid or duplicate profile for {strategy_name}"));
            }
            let overrides = profile
                .parameters
                .iter()
                .map(|(key, value)| {
                    (
                        strategy::strategy_parameter_key(&profile.profile_symbol, strategy, key),
                        *value,
                    )
                })
                .collect::<BTreeMap<_, _>>();
            strategy::validate_strategy_parameter_overrides(&overrides)?;
        }
    }
    Ok(())
}

async fn get_learning_control(
    State(_state): State<AutoTraderState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let response = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/runtime-control",
        None,
    )
    .await
    .map_err(|error| (StatusCode::BAD_GATEWAY, format!("Learning control read failed: {error}")))?;
    if !(200..300).contains(&response.status) {
        return Err((StatusCode::BAD_GATEWAY, format!("Learning control read returned {}", response.status)));
    }
    Ok(Json(response.body))
}

async fn set_learning_control(
    State(state): State<AutoTraderState>,
    Json(request): Json<LearningControlRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if !matches!(request.promotion_approval_mode.as_str(), "manual" | "automatic") {
        return Err((StatusCode::BAD_REQUEST, "promotion_approval_mode must be manual or automatic".into()));
    }
    let timestamp = state.now_ms();
    let before = {
        let mut settings = state.settings.lock().await;
        let before = serde_json::json!({
            "learning_enabled": settings.learning_enabled,
            "observation_only": settings.learning_observation_only,
            "promotion_approval_mode": settings.promotion_approval_mode,
        });
        // Gate local exploratory routes before attempting cross-service
        // propagation. A failed Learning call therefore fails closed.
        settings.learning_enabled = false;
        request_settings_persist(&state)?;
        before
    };
    persist_settings_snapshot_durable(&state).await?;
    let response = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Put,
        "/runtime-control",
        Some(serde_json::json!({
            "learning_enabled": request.learning_enabled,
            "observation_only": request.observation_only,
            "promotion_approval_mode": request.promotion_approval_mode,
        })),
    )
    .await
    .map_err(|error| (StatusCode::BAD_GATEWAY, format!("Learning control propagation failed; AutoTrader remains fail-closed: {error}")))?;
    if !(200..300).contains(&response.status) {
        return Err((StatusCode::BAD_GATEWAY, format!("Learning control propagation returned {}; AutoTrader remains fail-closed", response.status)));
    }
    let timestamp = timestamp.max(response.body["updated_at_ms"].as_u64().unwrap_or_default());
    {
        let mut settings = state.settings.lock().await;
        settings.learning_enabled = request.learning_enabled;
        settings.learning_observation_only = request.observation_only;
        settings.promotion_approval_mode = request.promotion_approval_mode.clone();
        settings.learning_control_audit.push(serde_json::json!({
            "updated_at_ms": timestamp,
            "before": before,
            "learning_enabled": request.learning_enabled,
            "observation_only": request.observation_only,
            "promotion_approval_mode": request.promotion_approval_mode,
        }));
        if settings.learning_control_audit.len() > 128 {
            settings.learning_control_audit.remove(0);
        }
        request_settings_persist(&state)?;
    }
    if let Err(error) = persist_settings_snapshot_durable(&state).await {
        let _ = crate::service_rpc::learning_request(
            strategy::ScoutWorkerHttpMethod::Put,
            "/runtime-control",
            Some(serde_json::json!({
                "learning_enabled": false,
                "observation_only": request.observation_only,
                "promotion_approval_mode": request.promotion_approval_mode,
            })),
        ).await;
        state.settings.lock().await.learning_enabled = false;
        return Err(error);
    }
    get_learning_control(State(state)).await
}

async fn set_enabled(
    State(state): State<AutoTraderState>,
    Json(request): Json<EnabledRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if request.enabled {
        sync_auto_positions(&state).await?;
    }
    state.enabled.store(request.enabled, Ordering::Relaxed);
    let mut settings = state.settings.lock().await;
    settings.enabled = request.enabled;
    if let Err(error) = request_settings_persist(&state) {
        crate::service_log!(
            "ERROR",
            "Could not persist Auto Trader enabled state: {}",
            error.1
        );
    }
    notify_live_profile_updates(&state);
    Ok(Json(status(&state, &settings)))
}

async fn set_entries_paused(
    State(state): State<AutoTraderState>,
    Json(request): Json<EntryPauseRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if request.paused {
        state.entries_paused.store(true, Ordering::Release);
        let mut settings = state.settings.lock().await;
        settings.entries_paused = true;
        request_settings_persist(&state)?;
        drop(settings);
        persist_settings_snapshot_durable(&state).await?;
    } else if state.entries_paused.load(Ordering::Acquire) {
        {
            let mut settings = state.settings.lock().await;
            settings.entries_paused = false;
            request_settings_persist(&state)?;
        }
        if let Err(error) = persist_settings_snapshot_durable(&state).await {
            let mut settings = state.settings.lock().await;
            settings.entries_paused = true;
            request_settings_persist(&state)?;
            return Err(error);
        }
        state.entries_paused.store(false, Ordering::Release);
    }
    let settings = state.settings.lock().await;
    Ok(Json(status(&state, &settings)))
}

async fn update_settings(
    State(state): State<AutoTraderState>,
    Json(request): Json<SettingsRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if !request.max_order_notional.is_finite()
        || request.max_order_notional <= 0.0
        || !request.daily_notional_limit.is_finite()
        || request.daily_notional_limit < request.max_order_notional
        || !request.daily_realized_loss_limit.is_finite()
        || request.daily_realized_loss_limit <= 0.0
        || !request.exploration_percent.is_finite()
        || !(0.0..=100.0).contains(&request.exploration_percent)
        || request
            .risk_appetite
            .is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value))
        || request
            .take_profit_percent
            .is_some_and(|value| !valid_take_profit_setting(value))
        || request
            .vwap_duration_minutes
            .is_some_and(|value| !(5..=390).contains(&value))
        || request
            .vwap_participation_percent
            .is_some_and(|value| !value.is_finite() || !(1.0..=50.0).contains(&value))
        || request
            .limit_offset_bps
            .is_some_and(|value| !value.is_finite() || !(-10.0..=10.0).contains(&value))
        || request
            .trigger_offset_bps
            .is_some_and(|value| !value.is_finite() || !(5.0..=100.0).contains(&value))
        || request
            .trailing_distance_percent
            .is_some_and(|value| !value.is_finite() || !(0.05..=1.0).contains(&value))
        || request
            .max_entries_per_auto_position
            .is_some_and(|value| !(1..=10).contains(&value))
        || request
            .closed_trade_window
            .is_some_and(|value| !(1..=5000).contains(&value))
        || request
            .minimum_scout_parameter_samples
            .is_some_and(|value| !(2..=100).contains(&value))
        || !(1..=20).contains(&request.max_open_positions)
        || request
            .max_intraday_open_positions
            .is_some_and(|value| value > 20)
        || request
            .max_daily_open_positions
            .is_some_and(|value| value > 20)
    {
        return Err((StatusCode::BAD_REQUEST, "Order and total notional limits must be positive with total notional at least the per-order limit; daily loss cap must be positive, exploration must be between 0% and 100%, max open positions must be 1–20, entries per position must be 1–10, and scout samples must be 2–100".into()));
    }
    if let Some(overrides) = request.strategy_parameter_overrides.as_ref() {
        validate_strategy_parameter_overrides(overrides)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    }
    if let Some(profiles) = request.active_live_strategy_profiles.as_ref() {
        validate_active_live_strategy_profiles(profiles)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    }
    if request
        .reset_strategy_profile
        .as_ref()
        .is_some_and(|profile| {
            profile.symbol.trim().is_empty() || Strategy::from_name(&profile.strategy).is_none()
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "A symbol and known strategy are required to reset a strategy profile".into(),
        ));
    }
    let mut settings = state.settings.lock().await;
    reset_daily_budget(&mut settings);
    if request.daily_notional_limit < settings.used_notional_today {
        return Err((
            StatusCode::CONFLICT,
            "Total notional limit cannot be less than the Auto Trader's current allocation".into(),
        ));
    }
    settings.max_order_notional = request.max_order_notional;
    let strategies_were_provided = request.strategies.is_some();
    if let Some(strategies) = request.strategies {
        let mut unique = Vec::new();
        for strategy in strategies {
            if !unique.contains(&strategy) {
                unique.push(strategy);
            }
        }
        settings.strategies = unique;
    } else if let Some(strategy) = request.strategy {
        settings.strategies = vec![strategy];
    }
    if let Some(enabled) = request.signal_strategies_enabled {
        settings.signal_strategies_enabled = enabled;
        if enabled {
            for strategy in
                Strategy::live_strategies().filter(|strategy| !strategy.is_legacy_composite())
            {
                if !settings.strategies.contains(&strategy) {
                    settings.strategies.push(strategy);
                }
            }
        } else {
            settings
                .strategies
                .retain(|strategy| !strategy.is_live_insight());
        }
    } else if strategies_were_provided {
        settings.signal_strategies_enabled = settings
            .strategies
            .iter()
            .any(|strategy| strategy.is_live_insight());
    }
    settings.daily_notional_limit = request.daily_notional_limit;
    settings.daily_realized_loss_limit = request.daily_realized_loss_limit;
    settings.exploration_percent = request.exploration_percent;
    if let Some(value) = request.risk_appetite {
        settings.risk_appetite = value;
    }
    if let Some(value) = request.take_profit_percent {
        settings.take_profit_percent = value;
    }
    settings.max_open_positions = request.max_open_positions;
    if let Some(value) = request.max_intraday_open_positions {
        settings.max_intraday_open_positions = value;
    }
    if let Some(value) = request.max_daily_open_positions {
        settings.max_daily_open_positions = value;
    }
    if let Some(value) = request.max_entries_per_auto_position {
        settings.max_entries_per_auto_position = value;
    }
    if let Some(value) = request.vwap_duration_minutes {
        settings.vwap_duration_minutes = value;
    }
    if let Some(value) = request.vwap_participation_percent {
        settings.vwap_participation_percent = value;
    }
    if let Some(value) = request.limit_offset_bps {
        settings.limit_offset_bps = value;
    }
    if let Some(value) = request.trigger_offset_bps {
        settings.trigger_offset_bps = value;
    }
    if let Some(value) = request.trailing_distance_percent {
        settings.trailing_distance_percent = value;
    }
    if let Some(value) = request.closed_trade_window {
        settings.closed_trade_window = value;
        let closed_count = settings.closed_trade_returns_percent.len();
        settings
            .closed_trade_audit
            .resize(closed_count, ClosedTradeAuditRecord::default());
        settings.closed_trade_audit.truncate(closed_count);
        let excess = settings
            .closed_trade_returns_percent
            .len()
            .saturating_sub(value);
        if excess > 0 {
            settings.closed_trade_returns_percent.drain(0..excess);
            settings.closed_trade_audit.drain(0..excess);
            let timestamp_excess = excess.min(settings.closed_trade_timestamps_ms.len());
            let realized_excess = excess.min(settings.closed_trade_realized_usd.len());
            let fees_excess = excess.min(settings.closed_trade_fees_usd.len());
            settings
                .closed_trade_timestamps_ms
                .drain(0..timestamp_excess);
            settings.closed_trade_realized_usd.drain(0..realized_excess);
            settings.closed_trade_fees_usd.drain(0..fees_excess);
        }
    }
    if let Some(value) = request.minimum_scout_parameter_samples {
        settings.minimum_live_scout_parameter_samples = value;
    }
    if let Some(overrides) = request.strategy_parameter_overrides {
        settings.strategy_parameter_overrides = overrides;
    }
    if let Some(profiles) = request.active_live_strategy_profiles {
        settings.active_live_strategy_profiles = profiles;
    }
    if let Some(profile) = request.reset_strategy_profile {
        let marker = format!(":{}:{}:", profile.symbol, profile.strategy);
        settings.learning.retain(|key, _| !key.contains(&marker));
        let prefix = format!("{}:{}:", profile.symbol, profile.strategy);
        settings
            .strategy_parameter_overrides
            .retain(|key, _| !key.starts_with(&prefix));
        if let Some(profiles) = settings
            .active_live_strategy_profiles
            .get_mut(&profile.strategy)
        {
            profiles.retain(|candidate| candidate.profile_symbol != profile.symbol);
        }
    }
    if request.reset_learning {
        settings.learning.clear();
        settings.missed_opportunity_last_enqueued_at_ms.clear();
        settings.learned_strategy_size_multipliers.clear();
        settings.recent_profile_context_returns.clear();
        settings.strategy_parameter_overrides.clear();
        settings.closed_trade_returns_percent.clear();
        settings.closed_trade_timestamps_ms.clear();
        settings.closed_trade_realized_usd.clear();
        settings.closed_trade_fees_usd.clear();
        settings.closed_trade_audit.clear();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or_default();
        settings.paper_learning_exploration_until_ms =
            now_ms.saturating_add(LEARNING_RESET_PAPER_EXPLORATION_DURATION_MS);
    }
    // Settings API updates can alter entry risk, policy, Learning, and
    // execution gates. Advance before releasing the Settings guard.
    settings.advance_entry_decision_revision();
    request_settings_persist(&state)?;
    notify_live_profile_updates(&state);
    let minimum_scout_parameter_samples = settings.minimum_live_scout_parameter_samples;
    drop(settings);

    match crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Put,
        "/config/scout-parameter-samples",
        Some(serde_json::json!({ "minimum_samples": minimum_scout_parameter_samples })),
    )
    .await
    {
        Ok(response) if (200..300).contains(&response.status) => {}
        Ok(response) => crate::service_log!(
            "ERROR",
            "Could not sync scout sample minimum to Learning service: {}",
            response.status
        ),
        Err(error) => crate::service_log!(
            "ERROR",
            "Could not sync scout sample minimum to Learning service: {}",
            error
        ),
    }

    if request.reset_learning {
        *state.latest_execution_parameters.lock().await = None;
    }
    let settings = state.settings.lock().await;
    Ok(Json(status(&state, &settings)))
}

fn valid_take_profit_setting(value: f64) -> bool {
    value.is_finite() && (0.05..=10.0).contains(&value)
}

#[cfg(test)]
mod take_profit_setting_tests {
    use super::valid_take_profit_setting;

    #[test]
    fn accepts_the_preserved_paper_target_and_rejects_invalid_bounds() {
        assert!(valid_take_profit_setting(0.75));
        assert!(!valid_take_profit_setting(0.0));
        assert!(!valid_take_profit_setting(0.049));
        assert!(!valid_take_profit_setting(10.01));
        assert!(!valid_take_profit_setting(f64::NAN));
    }
}

#[cfg(test)]
mod legacy_allocation_request_tests {
    use super::SettingsRequest;

    #[test]
    fn accepts_but_ignores_legacy_manual_allocation_fields() {
        let request: SettingsRequest = serde_json::from_value(serde_json::json!({
            "max_order_notional": 100.0,
            "daily_notional_limit": 1000.0,
            "daily_realized_loss_limit": 10.0,
            "exploration_percent": 2.0,
            "max_open_positions": 10,
            "daily_strategy_notional_limit": 0.0,
            "intraday_notional_limit": 0.0,
            "daily_strategy_budgets": {"donchian-20-btc200": 0.0},
            "intraday_strategy_budgets": {"live-momentum": 50000.0}
        }))
        .expect("older clients' unknown allocation keys remain forward compatible");
        assert_eq!(request.daily_notional_limit, 1000.0);
        assert_eq!(request.max_order_notional, 100.0);
    }
}

#[cfg(test)]
mod active_live_profile_tests {
    use super::*;

    fn profile(
        strategy: Strategy,
        symbol: &str,
        parameter_value: Option<f64>,
    ) -> strategy::LiveStrategyProfile {
        let mut parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        if let Some(value) = parameter_value {
            let key = strategy.parameter_specs()[0].key.as_str().to_owned();
            parameters.insert(key, value);
        }
        strategy::LiveStrategyProfile {
            profile_id: strategy::profile_id(symbol, strategy.as_str(), &parameters),
            profile_symbol: symbol.to_owned(),
            version: 3,
            parameters,
            walk_forward_evidence: None,
            market_regime: None,
            market_state_key: None,
            walk_forward_evidence_by_regime: Default::default(),
        }
    }

    #[test]
    fn autotrader_can_configure_multiple_bounded_live_profiles_per_strategy() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let active = BTreeMap::from([(
            strategy.as_str().to_owned(),
            vec![
                profile(strategy, "BTC-USDT", Some(spec.default)),
                profile(strategy, "BTC-USDT", Some(spec.default + spec.step)),
            ],
        )]);
        assert!(validate_active_live_strategy_profiles(&active).is_ok());
    }

    #[test]
    fn active_live_profiles_reject_duplicate_or_out_of_bounds_identity() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let good = profile(strategy, "BTC-USDT", Some(spec.default));
        let duplicate = BTreeMap::from([(strategy.as_str().to_owned(), vec![good.clone(), good])]);
        assert!(validate_active_live_strategy_profiles(&duplicate).is_err());

        let mut invalid = profile(strategy, "BTC-USDT", Some(spec.default));
        invalid
            .parameters
            .insert(spec.key.as_str().to_owned(), spec.max + spec.step);
        invalid.profile_id = strategy::profile_id(
            &invalid.profile_symbol,
            strategy.as_str(),
            &invalid.parameters,
        );
        let out_of_bounds = BTreeMap::from([(strategy.as_str().to_owned(), vec![invalid])]);
        assert!(validate_active_live_strategy_profiles(&out_of_bounds).is_err());
    }
}
