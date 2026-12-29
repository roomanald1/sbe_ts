fn validate_candidate_execution_context(
    request: &NewOrder,
    context: Option<&VerifiedCandidateExecutionContext>,
    now_ms: u64,
) -> Result<(), (StatusCode, String)> {
    let is_qepr_candidate = request
        .lifecycle
        .as_ref()
        .and_then(|lifecycle| lifecycle.candidate_configuration_identity.as_ref())
        .is_some();

    // Existing explicit reduce-only flows remain available without an OKX
    // opening-capability approval. All other candidate orders must establish
    // a trusted, complete execution context before matching can begin.
    if !is_qepr_candidate || request.reduce_only {
        return Ok(());
    }

    let Some(context) = context else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: verified OKX instrument and account execution context is unavailable".into(),
        ));
    };

    if context.instrument_source_id.trim().is_empty()
        || context.account_source_id.trim().is_empty()
        || context.instrument_observed_at_ms > now_ms
        || context.account_observed_at_ms > now_ms
        || context.instrument_valid_until_ms < now_ms
        || context.account_valid_until_ms < now_ms
    {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: trusted OKX execution context source or freshness is invalid"
                .into(),
        ));
    }
    if context.account_mode.is_none() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: verified OKX account mode is unavailable".into(),
        ));
    }

    // Public instrument filters do not prove account mode, position effect,
    // or side permissions. The trusted context must independently supply all
    // of them and bind the filter snapshot to the approved instrument type.
    if !context.filters.symbol.eq_ignore_ascii_case(&request.symbol)
        || context.filters.instrument_type != context.approved_instrument_type.as_okx_parameter()
    {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: FeedHandlers filter snapshot does not match the approved instrument".into(),
        ));
    }
    if matches!(
        context.approved_instrument_type,
        feed_handlers::okx::connectivity::OkxInstrumentType::Swap
            | feed_handlers::okx::connectivity::OkxInstrumentType::Futures
            | feed_handlers::okx::connectivity::OkxInstrumentType::Option
    ) {
        if context.position_mode.is_none() {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "QEPR entry rejected: derivative account position mode is unavailable".into(),
            ));
        }
        let contract_type_is_present = context
            .filters
            .contract_type
            .as_deref()
            .is_some_and(|contract_type| !contract_type.trim().is_empty());
        let contract_value_is_positive = context
            .filters
            .contract_value
            .as_deref()
            .and_then(|value| value.parse::<f64>().ok())
            .is_some_and(|value| value.is_finite() && value > 0.0);
        if !contract_type_is_present || !contract_value_is_positive {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "QEPR entry rejected: derivative contract type or positive contract value is missing".into(),
            ));
        }
    }
    let order_kind = match request.order_type {
        OrderType::PostOnlyLimit => feed_handlers::okx::connectivity::OkxOrderKind::PostOnly,
        OrderType::Limit | OrderType::StopLimit => {
            feed_handlers::okx::connectivity::OkxOrderKind::Limit
        }
        _ => feed_handlers::okx::connectivity::OkxOrderKind::Market,
    };
    if !context.filters.supports_order_status(order_kind) {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: OKX instrument status does not support this order kind".into(),
        ));
    }
    let quantity = request.quantity.to_string();
    let limit_price = match request.order_type {
        OrderType::Limit | OrderType::PostOnlyLimit | OrderType::StopLimit => {
            request.limit_price.map(|price| price.to_string())
        }
        _ => None,
    };
    context
        .filters
        .validate_order_values(&quantity, limit_price.as_deref())
        .map_err(|violation| {
            let reason = match violation {
                feed_handlers::okx::connectivity::OkxFilterViolation::InvalidValue => {
                    "invalid decimal order value"
                }
                feed_handlers::okx::connectivity::OkxFilterViolation::InvalidPublishedFilter => {
                    "invalid published instrument filter"
                }
                feed_handlers::okx::connectivity::OkxFilterViolation::BelowMinimumSize => {
                    "quantity is below the OKX minimum size"
                }
                feed_handlers::okx::connectivity::OkxFilterViolation::QuantityStepMismatch => {
                    "quantity does not match the OKX lot step"
                }
                feed_handlers::okx::connectivity::OkxFilterViolation::PriceStepMismatch => {
                    "limit price does not match the OKX tick size"
                }
            };
            (
                StatusCode::BAD_REQUEST,
                format!("QEPR order rejected: {reason}"),
            )
        })?;

    let _account_mode = context.account_mode;
    let (expected_side, permitted) = match context.position_effect {
        CandidatePositionEffect::OpenLong => (TradeSide::Buy, context.can_open_long),
        CandidatePositionEffect::OpenShort => (TradeSide::Sell, context.can_open_short),
        CandidatePositionEffect::CloseLong => (TradeSide::Sell, context.can_close_long),
        CandidatePositionEffect::CloseShort => (TradeSide::Buy, context.can_close_short),
    };
    if request.side != expected_side || context.side != expected_side || !permitted {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR order rejected: verified account capability does not authorize this position effect and side".into(),
        ));
    }

    Ok(())
}

static PAPER_CAPABILITY_HMAC_KEY: std::sync::OnceLock<Result<Vec<u8>, String>> =
    std::sync::OnceLock::new();

fn paper_capability_hmac_key() -> Result<&'static [u8], (StatusCode, String)> {
    let result = PAPER_CAPABILITY_HMAC_KEY.get_or_init(|| {
        let path = std::env::var_os("PAPER_EXECUTION_CAPABILITY_HMAC_KEY_FILE")
            .map(std::path::PathBuf::from)
            .ok_or_else(|| "capability HMAC key file is not configured".to_owned())?;
        let key = std::fs::read(&path)
            .map_err(|_| "capability HMAC key file is unavailable".to_owned())?;
        let trimmed_len = key
            .iter()
            .rposition(|byte| !matches!(byte, b'\r' | b'\n'))
            .map_or(0, |index| index + 1);
        let key = key[..trimmed_len].to_vec();
        paper_exchange::execution_capabilities::validate_key(&key)
            .map_err(|_| "capability HMAC key is invalid".to_owned())?;
        Ok(key)
    });
    result.as_ref().map(Vec::as_slice).map_err(|reason| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("QEPR entry rejected: {reason}"),
        )
    })
}

async fn load_verified_paper_candidate_execution_context(
    request: &NewOrder,
) -> Result<VerifiedCandidateExecutionContext, (StatusCode, String)> {
    let (identity, configuration) = candidate_entry_configuration(request)?;
    let requested_symbol = normalize_instrument_symbol(&request.symbol);
    if requested_symbol.is_empty()
        || !configuration
            .market
            .symbols
            .iter()
            .any(|symbol| normalize_instrument_symbol(symbol) == requested_symbol)
    {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: order symbol is outside the exact candidate configuration".into(),
        ));
    }
    if request.side != TradeSide::Buy {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: configured Paper Exchange simulator is cash/spot and does not authorize short opens".into(),
        ));
    }
    let now_ms: u64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("QEPR entry rejected: system clock unavailable: {error}"),
            )
        })?
        .as_millis()
        .try_into()
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "QEPR entry rejected: system clock timestamp overflow".into(),
            )
        })?;

    let response =
        paper_exchange_client::paper_exchange_get("/internal/execution-capabilities")
            .await
            .map_err(|error| {
                (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("QEPR entry rejected: Paper Exchange capability source unavailable: {error:#}"),
        )
            })?;
    let signed: paper_exchange::execution_capabilities::SignedPaperExecutionCapabilities =
        serde_json::from_value(response).map_err(|error| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                format!("QEPR entry rejected: Paper Exchange capability response invalid: {error}"),
            )
        })?;
    let instrument_snapshot = crate::feed_client::get_okx_instrument_filter_snapshot(
        feed_handlers::okx::connectivity::OkxInstrumentType::Spot,
    )
    .await
    .map_err(|error| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!("QEPR entry rejected: authoritative OKX spot filters unavailable: {error:#}"),
        )
    })?;
    verified_paper_candidate_execution_context(
        &request.symbol,
        &identity,
        &configuration,
        signed,
        instrument_snapshot,
        paper_capability_hmac_key()?,
        now_ms,
    )
}

fn candidate_entry_configuration(
    request: &NewOrder,
) -> Result<
    (
        strategy::CandidateConfigurationIdentity,
        strategy::StrategyConfiguration,
    ),
    (StatusCode, String),
> {
    let lifecycle = request.lifecycle.as_ref().ok_or((
        StatusCode::FORBIDDEN,
        "QEPR entry rejected: candidate lifecycle identity is unavailable".into(),
    ))?;
    let identity = lifecycle.candidate_configuration_identity.as_ref().ok_or((
        StatusCode::FORBIDDEN,
        "QEPR entry rejected: exact candidate configuration identity is unavailable".into(),
    ))?;
    let snapshot = lifecycle.candidate_configuration_snapshot.as_ref().ok_or((
        StatusCode::FORBIDDEN,
        "QEPR entry rejected: immutable candidate configuration snapshot is unavailable".into(),
    ))?;
    let snapshot_identity: strategy::CandidateConfigurationIdentity =
        serde_json::from_value(snapshot.get("identity").cloned().ok_or((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: immutable candidate snapshot identity is unavailable".into(),
        ))?)
        .map_err(|_| {
            (
                StatusCode::FORBIDDEN,
                "QEPR entry rejected: immutable candidate snapshot identity is invalid".into(),
            )
        })?;
    let configuration: strategy::StrategyConfiguration =
        serde_json::from_value(snapshot.get("configuration").cloned().ok_or((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: frozen candidate configuration is unavailable".into(),
        ))?)
        .map_err(|_| {
            (
                StatusCode::FORBIDDEN,
                "QEPR entry rejected: frozen candidate configuration is invalid".into(),
            )
        })?;
    let hash = configuration.content_hash().map_err(|_| {
        (
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: frozen candidate configuration hash is invalid".into(),
        )
    })?;
    if &snapshot_identity != identity
        || configuration.candidate_id != identity.candidate_id
        || configuration.configuration_version != identity.configuration_version
        || hash != identity.content_hash
    {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: candidate identity, immutable snapshot and exact configuration hash disagree".into(),
        ));
    }
    Ok((identity.clone(), configuration))
}

fn verified_paper_candidate_execution_context(
    symbol: &str,
    identity: &strategy::CandidateConfigurationIdentity,
    configuration: &strategy::StrategyConfiguration,
    signed: paper_exchange::execution_capabilities::SignedPaperExecutionCapabilities,
    instrument_snapshot: crate::feed_client::OkxInstrumentFilterSnapshot,
    hmac_key: &[u8],
    now_ms: u64,
) -> Result<VerifiedCandidateExecutionContext, (StatusCode, String)> {
    signed.verify(hmac_key).map_err(|error| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            format!(
                "QEPR entry rejected: Paper Exchange capability authentication failed: {error}"
            ),
        )
    })?;
    let account = signed.snapshot;
    if account.schema_version
        != paper_exchange::execution_capabilities::PAPER_EXECUTION_CAPABILITY_SCHEMA
        || account.source_id
            != paper_exchange::execution_capabilities::PAPER_EXECUTION_CAPABILITY_SOURCE
        || account.account_id.trim().is_empty()
        || account.account_epoch.trim().is_empty()
        || account.account_profile != "v35-paper-sim-spot"
        || account.execution_destination != "paper_exchange"
        || account.account_mode != "cash"
        || account.position_mode.is_some()
        || !account.instrument_types.iter().any(|kind| kind == "SPOT")
        || !account.can_open_long
        || !account.can_close_long
        || account.can_open_short
        || account.can_close_short
        || account.observed_at_utc_ms > now_ms
        || account.valid_until_utc_ms < now_ms
        || account
            .valid_until_utc_ms
            .saturating_sub(account.observed_at_utc_ms)
            > 5_000
    {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: Paper Exchange account capability is stale, inconsistent or outside the spot-long profile".into(),
        ));
    }

    if instrument_snapshot.source_id != "okx-public-instruments-v1:SPOT"
        || instrument_snapshot.instrument_type
            != feed_handlers::okx::connectivity::OkxInstrumentType::Spot
        || instrument_snapshot.observed_at_utc_ms > now_ms
        || instrument_snapshot.valid_until_utc_ms < now_ms
        || instrument_snapshot
            .valid_until_utc_ms
            .saturating_sub(instrument_snapshot.observed_at_utc_ms)
            > 30_000
    {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: OKX instrument filter source is stale or inconsistent".into(),
        ));
    }
    let instrument_source_id = instrument_snapshot.source_id.clone();
    let instrument_observed_at_utc_ms = instrument_snapshot.observed_at_utc_ms;
    let instrument_valid_until_utc_ms = instrument_snapshot.valid_until_utc_ms;
    let normalized_symbol = normalize_instrument_symbol(symbol);
    if normalized_symbol.is_empty() {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: canonical candidate symbol is unavailable".into(),
        ));
    }
    let mut matches = instrument_snapshot
        .filters
        .into_iter()
        .filter(|filter| normalize_instrument_symbol(&filter.symbol) == normalized_symbol);
    let filter = matches.next().ok_or((
        StatusCode::SERVICE_UNAVAILABLE,
        "QEPR entry rejected: configured symbol is absent from the authoritative OKX spot catalogue".into(),
    ))?;
    if matches.next().is_some() || filter.instrument_type != "SPOT" || filter.status != "live" {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "QEPR entry rejected: OKX spot instrument identity is ambiguous or not live".into(),
        ));
    }

    if !configuration
        .market
        .symbols
        .iter()
        .any(|candidate_symbol| normalize_instrument_symbol(candidate_symbol) == normalized_symbol)
        || configuration.candidate_id != identity.candidate_id
    {
        return Err((
            StatusCode::FORBIDDEN,
            "QEPR entry rejected: requested instrument does not match the exact frozen candidate identity".into(),
        ));
    }

    Ok(VerifiedCandidateExecutionContext {
        approved_instrument_type: feed_handlers::okx::connectivity::OkxInstrumentType::Spot,
        filters: filter,
        instrument_source_id,
        instrument_observed_at_ms: instrument_observed_at_utc_ms,
        instrument_valid_until_ms: instrument_valid_until_utc_ms,
        account_source_id: format!(
            "{}:{}:{}",
            account.source_id, account.account_id, identity.candidate_id
        ),
        account_observed_at_ms: account.observed_at_utc_ms,
        account_valid_until_ms: account.valid_until_utc_ms,
        account_mode: Some(OkxAccountMode::Cash),
        position_mode: None,
        position_effect: CandidatePositionEffect::OpenLong,
        side: TradeSide::Buy,
        can_open_long: account.can_open_long,
        can_open_short: account.can_open_short,
        can_close_long: account.can_close_long,
        can_close_short: account.can_close_short,
    })
}

fn normalize_instrument_symbol(symbol: &str) -> String {
    symbol
        .bytes()
        .filter(|byte| byte.is_ascii_alphanumeric())
        .map(|byte| byte.to_ascii_uppercase() as char)
        .collect()
}

struct MarketOrderOptions {
    maker_fee_rate: f64,
    taker_fee_rate: f64,
    post_only: bool,
    limit: bool,
    fill_or_kill: bool,
    limit_price: Option<f64>,
}

fn validate_market_order_options(
    request: &NewOrder,
) -> Result<MarketOrderOptions, (StatusCode, String)> {
    let fee_rates = configured_fee_rates();
    let maker_fee_rate = fee_rates.maker;
    let taker_fee_rate = fee_rates.taker;
    let is_post_only = matches!(request.order_type, OrderType::PostOnlyLimit);
    let is_limit = matches!(
        request.order_type,
        OrderType::Limit | OrderType::PostOnlyLimit
    );
    let is_fok = matches!(request.order_type, OrderType::Fok);
    let limit_price = if is_limit {
        let p = request.limit_price.unwrap_or(f64::NAN);
        if !p.is_finite() || p <= 0.0 {
            return Err((
                StatusCode::BAD_REQUEST,
                "Limit price must be finite and greater than zero".into(),
            ));
        }
        Some(p)
    } else {
        None
    };
    if request
        .expires_at
        .is_some_and(|expires| expires <= now_ms().unwrap_or_default())
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Good-till-date must be in the future".into(),
        ));
    }
    if request.expires_at.is_some() && !is_limit {
        return Err((
            StatusCode::BAD_REQUEST,
            "Good-till-date is supported only for limit orders".into(),
        ));
    }
    if request
        .time_in_force
        .as_deref()
        .is_some_and(|tif| tif != "gtd" && tif != "gtc")
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Supported time-in-force values are gtc and gtd".into(),
        ));
    }
    if request.time_in_force.as_deref() == Some("gtd") && request.expires_at.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "GTD limit order requires expires_at".into(),
        ));
    }
    if request.time_in_force.as_deref() == Some("gtc") && request.expires_at.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "GTC order cannot include expires_at".into(),
        ));
    }
    Ok(MarketOrderOptions {
        maker_fee_rate,
        taker_fee_rate,
        post_only: is_post_only,
        limit: is_limit,
        fill_or_kill: is_fok,
        limit_price,
    })
}

#[cfg(test)]
mod market_order_validation_tests {
    use super::*;

    fn candidate_identity_configuration() -> (
        strategy::CandidateConfigurationIdentity,
        strategy::StrategyConfiguration,
    ) {
        let record = strategy::canonical_strategy_catalogue()
            .unwrap()
            .into_iter()
            .find(|record| record.strategy_id == "DAY001")
            .unwrap();
        let configuration: strategy::StrategyConfiguration =
            serde_json::from_value(record.definition).unwrap();
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash().unwrap(),
        };
        (identity, configuration)
    }

    fn signed_spot_capabilities(
    ) -> paper_exchange::execution_capabilities::SignedPaperExecutionCapabilities {
        let snapshot = paper_exchange::execution_capabilities::PaperExecutionCapabilitySnapshot {
            schema_version:
                paper_exchange::execution_capabilities::PAPER_EXECUTION_CAPABILITY_SCHEMA.into(),
            source_id: paper_exchange::execution_capabilities::PAPER_EXECUTION_CAPABILITY_SOURCE
                .into(),
            account_id: "paper-default".into(),
            account_epoch: "epoch-1".into(),
            account_profile: "v35-paper-sim-spot".into(),
            observed_at_utc_ms: 1_000,
            valid_until_utc_ms: 6_000,
            execution_destination: "paper_exchange".into(),
            account_mode: "cash".into(),
            position_mode: None,
            instrument_types: vec!["SPOT".into()],
            can_open_long: true,
            can_close_long: true,
            can_open_short: false,
            can_close_short: false,
        };
        paper_exchange::execution_capabilities::SignedPaperExecutionCapabilities::sign(
            snapshot, &[7; 32],
        )
        .unwrap()
    }

    fn spot_filter_snapshot() -> crate::feed_client::OkxInstrumentFilterSnapshot {
        crate::feed_client::OkxInstrumentFilterSnapshot {
            source_id: "okx-public-instruments-v1:SPOT".into(),
            instrument_type: feed_handlers::okx::connectivity::OkxInstrumentType::Spot,
            observed_at_utc_ms: 1_000,
            valid_until_utc_ms: 31_000,
            filters: vec![feed_handlers::okx::connectivity::OkxInstrumentFilters {
                symbol: "BTC-USDT".into(),
                instrument_type: "SPOT".into(),
                status: "live".into(),
                tick_size: "0.01".into(),
                lot_size: "0.001".into(),
                minimum_size: "0.001".into(),
                minimum_notional: None,
                contract_type: None,
                contract_value: None,
                base_currency: Some("BTC".into()),
                quote_currency: Some("USDT".into()),
            }],
        }
    }

    fn candidate_request_with_snapshot(
        identity: &strategy::CandidateConfigurationIdentity,
        configuration: &strategy::StrategyConfiguration,
    ) -> NewOrder {
        let snapshot = serde_json::json!({
            "identity": serde_json::to_value(identity).unwrap(),
            "configuration": serde_json::to_value(configuration).unwrap(),
        });
        serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT",
            "side": "buy",
            "order_type": "market",
            "quantity": 1.0,
            "lifecycle": {
                "schema_version": 1,
                "opportunity_id": "opportunity-day001",
                "episode_id": "episode-day001",
                "trade_id": "trade-day001",
                "candidate_configuration_identity": serde_json::to_value(identity).unwrap(),
                "candidate_configuration_snapshot": snapshot,
                "execution_mode": "paper",
                "entry_policy": "strict",
                "source": "auto_trader_entry_reservation"
            }
        }))
        .unwrap()
    }

    #[test]
    fn candidate_entry_requires_exact_immutable_configuration_snapshot() {
        let (identity, configuration) = candidate_identity_configuration();
        let request = candidate_request_with_snapshot(&identity, &configuration);
        let (resolved_identity, resolved_configuration) =
            candidate_entry_configuration(&request).unwrap();
        assert_eq!(resolved_identity, identity);
        assert_eq!(resolved_configuration, configuration);

        let mut missing_snapshot = candidate_request_with_snapshot(&identity, &configuration);
        missing_snapshot
            .lifecycle
            .as_mut()
            .unwrap()
            .candidate_configuration_snapshot = None;
        assert!(candidate_entry_configuration(&missing_snapshot).is_err());

        let mut mismatched_hash = candidate_request_with_snapshot(&identity, &configuration);
        let changed_configuration = serde_json::to_value(&configuration).unwrap();
        let mut changed_configuration = changed_configuration;
        changed_configuration["risk"]["maximum_stop_risk_usd"] =
            serde_json::json!(configuration.risk.maximum_stop_risk_usd + 1.0);
        mismatched_hash
            .lifecycle
            .as_mut()
            .unwrap()
            .candidate_configuration_snapshot
            .as_mut()
            .unwrap()["configuration"] = changed_configuration;
        assert!(candidate_entry_configuration(&mismatched_hash).is_err());

        let mut mismatched_identity = candidate_request_with_snapshot(&identity, &configuration);
        mismatched_identity
            .lifecycle
            .as_mut()
            .unwrap()
            .candidate_configuration_identity
            .as_mut()
            .unwrap()
            .content_hash = format!("sha256:{}", "0".repeat(64));
        assert!(candidate_entry_configuration(&mismatched_identity).is_err());
    }

    #[test]
    fn authenticated_fresh_spot_sources_authorize_only_long_candidate_context() {
        let (identity, configuration) = candidate_identity_configuration();
        let context = verified_paper_candidate_execution_context(
            "BTCUSDT",
            &identity,
            &configuration,
            signed_spot_capabilities(),
            spot_filter_snapshot(),
            &[7; 32],
            2_000,
        )
        .unwrap();
        assert_eq!(context.position_effect, CandidatePositionEffect::OpenLong);
        assert_eq!(context.side, TradeSide::Buy);
        assert!(context.can_open_long && context.can_close_long);
        assert!(!context.can_open_short && !context.can_close_short);
        assert_eq!(context.filters.lot_size, "0.001");
        assert_eq!(
            context.account_source_id,
            "paper_exchange_simulator:paper-default:DAY001"
        );
    }

    #[test]
    fn candidate_context_rejects_untrusted_stale_or_inconsistent_sources() {
        let signed = signed_spot_capabilities();
        let (identity, configuration) = candidate_identity_configuration();
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            signed.clone(),
            spot_filter_snapshot(),
            &[8; 32],
            2_000,
        )
        .is_err());
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            signed.clone(),
            spot_filter_snapshot(),
            &[7; 32],
            7_000,
        )
        .is_err());
        let mut stale_filters = spot_filter_snapshot();
        stale_filters.valid_until_utc_ms = 1_500;
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            signed,
            stale_filters,
            &[7; 32],
            2_000,
        )
        .is_err());
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            signed_spot_capabilities(),
            spot_filter_snapshot(),
            &[7; 32],
            2_000,
        )
        .is_ok());
    }

    #[test]
    fn candidate_context_rejects_short_capability_and_unknown_or_ambiguous_instrument() {
        let key = [7; 32];
        let (identity, configuration) = candidate_identity_configuration();
        let mut snapshot = signed_spot_capabilities().snapshot;
        snapshot.can_open_short = true;
        let short_capable =
            paper_exchange::execution_capabilities::SignedPaperExecutionCapabilities::sign(
                snapshot, &key,
            )
            .unwrap();
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            short_capable,
            spot_filter_snapshot(),
            &key,
            2_000,
        )
        .is_err());
        assert!(verified_paper_candidate_execution_context(
            "NOT-LISTED-USDT",
            &identity,
            &configuration,
            signed_spot_capabilities(),
            spot_filter_snapshot(),
            &key,
            2_000,
        )
        .is_err());
        let mut ambiguous = spot_filter_snapshot();
        ambiguous.filters.push(ambiguous.filters[0].clone());
        assert!(verified_paper_candidate_execution_context(
            "BTC-USDT",
            &identity,
            &configuration,
            signed_spot_capabilities(),
            ambiguous,
            &key,
            2_000,
        )
        .is_err());
    }

    fn request(
        order_type: &str,
        limit_price: Option<f64>,
        time_in_force: Option<&str>,
        expires_at: Option<u64>,
    ) -> NewOrder {
        serde_json::from_value(serde_json::json!({
            "symbol": "BTC-USDT", "side": "buy", "order_type": order_type,
            "quantity": 1.0, "limit_price": limit_price,
            "time_in_force": time_in_force, "expires_at": expires_at
        }))
        .unwrap()
    }

    #[test]
    fn validates_limit_price_and_limit_order_time_in_force_rules() {
        let invalid = request("limit", None, None, None);
        assert_eq!(
            validate_market_order_options(&invalid).err().unwrap().0,
            StatusCode::BAD_REQUEST
        );

        let gtd_without_expiry = request("limit", Some(100.0), Some("gtd"), None);
        assert_eq!(
            validate_market_order_options(&gtd_without_expiry)
                .err()
                .unwrap()
                .0,
            StatusCode::BAD_REQUEST
        );

        let unsupported_tif = request("limit", Some(100.0), Some("ioc"), None);
        assert_eq!(
            validate_market_order_options(&unsupported_tif)
                .err()
                .unwrap()
                .0,
            StatusCode::BAD_REQUEST
        );

        let expiry_on_market = request("market", None, None, Some(u64::MAX));
        assert_eq!(
            validate_market_order_options(&expiry_on_market)
                .err()
                .unwrap()
                .0,
            StatusCode::BAD_REQUEST
        );

        let expired = request("limit", Some(100.0), Some("gtd"), Some(1));
        assert_eq!(
            validate_market_order_options(&expired).err().unwrap().0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn valid_post_only_limit_produces_limit_options() {
        let valid = request("post-only-limit", Some(100.0), Some("gtc"), None);
        let options = validate_market_order_options(&valid).unwrap();
        assert!(options.post_only);
        assert!(options.limit);
        assert!(!options.fill_or_kill);
        assert_eq!(options.limit_price, Some(100.0));
        assert!(options.maker_fee_rate.is_finite());
        assert!(options.taker_fee_rate.is_finite());
    }
}
