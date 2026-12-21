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
