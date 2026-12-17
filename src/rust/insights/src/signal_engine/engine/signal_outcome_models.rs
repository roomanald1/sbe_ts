fn sample_microprice(bid: f64, bid_size: f64, ask: f64, ask_size: f64) -> f64 {
    (ask * bid_size + bid * ask_size) / (bid_size + ask_size)
}

fn directional_net_return(
    direction: &str,
    entry_price: f64,
    exit_price: f64,
    fee_rate: f64,
) -> Option<f64> {
    if !entry_price.is_finite()
        || !exit_price.is_finite()
        || entry_price <= 0.0
        || exit_price <= 0.0
    {
        return None;
    }
    let gross_return = match direction {
        "bullish" => (exit_price / entry_price - 1.0) * 100.0,
        "bearish" => ((entry_price - exit_price) / entry_price) * 100.0,
        _ => return None,
    };
    Some(gross_return - 2.0 * fee_rate * 100.0)
}

pub fn configured_signal_taker_fee_rate() -> f64 {
    let configured = std::env::var("SIGNALS_TAKER_FEE_RATE")
        .or_else(|_| std::env::var("PAPER_OKX_SPOT_TAKER_FEE_RATE"))
        .ok()
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite())
        .map(f64::abs)
        .unwrap_or(0.001);
    configured.clamp(0.0, 0.02)
}

#[cfg(test)]
mod outcome_model_tests {
    use super::*;

    #[test]
    fn microprice_and_directional_returns_handle_size_direction_and_invalid_inputs() {
        assert_eq!(sample_microprice(99.0, 3.0, 101.0, 1.0), 100.5);
        assert!(
            (directional_net_return("bullish", 100.0, 102.0, 0.001).unwrap() - 1.8).abs() < 1e-10
        );
        assert!(
            (directional_net_return("bearish", 100.0, 98.0, 0.001).unwrap() - 1.8).abs() < 1e-10
        );
        assert_eq!(directional_net_return("neutral", 100.0, 98.0, 0.0), None);
        assert_eq!(directional_net_return("bullish", 0.0, 98.0, 0.0), None);
    }
}
