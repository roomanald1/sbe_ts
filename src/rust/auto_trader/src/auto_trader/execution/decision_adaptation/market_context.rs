fn market_context(signal: &Signal) -> String {
    let regime = if let Some(regime) = signal.market_regime.as_deref()
        .filter(|regime| matches!(*regime, "range" | "trend" | "volatile" | "mixed"))
    {
        regime
    } else if signal.strategy_candidate {
        "trend"
    } else if signal.ranging_probability.unwrap_or(0.0) >= CONTEXT_RANGE_MIN_PROBABILITY {
        "range"
    } else if signal
        .components
        .trend_5m_volatility_units
        .unwrap_or(0.0)
        .abs()
        >= CONTEXT_TREND_MIN_VOLATILITY_UNITS
    {
        "trend"
    } else if signal.components.volatility_1m_percent.unwrap_or(0.0).abs()
        >= CONTEXT_VOLATILE_MIN_PERCENT
    {
        "volatile"
    } else {
        "mixed"
    };
    let direction = if signal.direction == "bullish" {
        "long"
    } else {
        "short"
    };
    if let Some(strategy) = signal.strategy.as_deref() {
        format!("{direction}:{regime}:{}:{strategy}", signal.symbol)
    } else {
        format!("{direction}:{regime}:{}", signal.symbol)
    }
}

const ALL_ORDER_TYPES: [AutoOrderType; 12] = [
    AutoOrderType::Market,
    AutoOrderType::Ioc,
    AutoOrderType::Fok,
    AutoOrderType::Limit,
    AutoOrderType::Gtd,
    AutoOrderType::PostOnlyLimit,
    AutoOrderType::Barrier,
    AutoOrderType::StopMarket,
    AutoOrderType::StopLimit,
    AutoOrderType::TrailingStop,
    AutoOrderType::Vwap,
    AutoOrderType::Twap,
];
#[cfg(test)]
fn context_learning_stats(
    learning: &BTreeMap<String, LearningStats>,
    context: &str,
) -> LearningStats {
    let prefix = format!("{context}:");
    learning
        .iter()
        .filter(|(key, _)| key.starts_with(&prefix) && key.ends_with(":trade"))
        .map(|(_, stats)| stats)
        .fold(LearningStats::default(), |mut total, stats| {
            total.samples += stats.samples;
            total.positive += stats.positive;
            total.realized_pnl += stats.realized_pnl;
            total
        })
}

#[cfg(test)]
fn entry_context_learning_stats(
    learning: &BTreeMap<String, LearningStats>,
    context: &str,
) -> LearningStats {
    let mut stats = context_learning_stats(learning, context);
    // Baseline Scout outcomes are paper evidence for the corresponding live
    // context. Keep them out of Scout qualification so sampling remains open.
    let scout = context_learning_stats(learning, &format!("scout:{context}"));
    stats.samples += scout.samples;
    stats.positive += scout.positive;
    stats.realized_pnl += scout.realized_pnl;
    stats
}

#[cfg(test)]
fn smoothed_win_rate(stats: &LearningStats) -> f64 {
    // A light Beta(1, 1) prior prevents tiny cohorts from moving gates sharply.
    (stats.positive as f64 + 1.0) / (stats.samples as f64 + 2.0)
}

fn risk_floor_scale(risk_appetite: f64) -> f64 {
    1.5 - risk_appetite.clamp(0.0, 100.0) / 100.0
}

fn risk_size_scale(risk_appetite: f64) -> f64 {
    0.5 + 2.5 * risk_appetite.clamp(0.0, 100.0) / 100.0
}

#[cfg(test)]
fn adaptive_strength_floor(learning: &BTreeMap<String, LearningStats>, context: &str) -> f64 {
    let stats = entry_context_learning_stats(learning, context);
    let win_rate = smoothed_win_rate(&stats);
    let losing_cohort = stats.realized_pnl < 0.0;
    if stats.samples >= STRONG_NEGATIVE_LEARNING_SAMPLES
        && losing_cohort
        && win_rate < STRONG_NEGATIVE_LEARNING_WIN_RATE
    {
        STRONG_NEGATIVE_STRENGTH_FLOOR
    } else if stats.samples >= 20
        && losing_cohort
        && win_rate < LEARNED_STRENGTH_ADJUSTMENT_WIN_RATE
    {
        (LEARNED_STRENGTH_FLOOR + 0.07).min(0.60)
    } else if stats.samples >= LEARNED_STRENGTH_ADJUSTMENT_SAMPLES
        && losing_cohort
        && win_rate < LEARNED_STRENGTH_ADJUSTMENT_WIN_RATE
    {
        LEARNED_STRENGTH_FLOOR
    } else {
        MIN_STRENGTH
    }
}

#[cfg(test)]
fn adaptive_exploration_score_floor(
    learning: &BTreeMap<String, LearningStats>,
    context: &str,
) -> f64 {
    let stats = entry_context_learning_stats(learning, context);
    let win_rate = smoothed_win_rate(&stats);
    let losing_cohort = stats.realized_pnl < 0.0;
    let learned_floor = if stats.samples >= STRONG_NEGATIVE_LEARNING_SAMPLES
        && losing_cohort
        && win_rate < STRONG_NEGATIVE_LEARNING_WIN_RATE
    {
        STRONG_NEGATIVE_SCORE_FLOOR
    } else if stats.samples >= EXPLORATION_SCORE_HIGH_SAMPLES
        && losing_cohort
        && win_rate < EXPLORATION_SCORE_HIGH_WIN_RATE
    {
        EXPLORATION_SCORE_HIGH_FLOOR
    } else if stats.samples >= EXPLORATION_SCORE_MID_SAMPLES
        && losing_cohort
        && win_rate < EXPLORATION_SCORE_MID_WIN_RATE
    {
        EXPLORATION_SCORE_MID_FLOOR
    } else {
        MIN_EXPLORATION_SCORE
    };
    learned_floor
}

fn is_mixed_market_context(context: &str) -> bool {
    context.split(':').nth(1) == Some("mixed")
}

#[cfg(test)]
mod scout_floor_tests {
    use super::*;

    #[test]
    fn losing_scout_outcomes_raise_actual_entry_strength_floor() {
        let context = "long:range:XRP-USDC:live-momentum";
        let mut learning = BTreeMap::new();
        learning.insert(
            format!("scout:{context}:trade"),
            LearningStats {
                samples: 30,
                positive: 2,
                realized_pnl: -0.5,
                ..LearningStats::default()
            },
        );

        assert!(adaptive_strength_floor(&learning, context) > MIN_STRENGTH);
        assert!(adaptive_exploration_score_floor(&learning, context) > MIN_EXPLORATION_SCORE);
    }

    #[test]
    fn strategy_candidate_uses_observed_market_regime() {
        let signal = Signal {
            range_location: None,
            symbol: "BTC-USDT".into(), direction: "bullish".into(), strength: 0.5,
            timestamp: 10, stale: false, score: 0.5, ranging_probability: None,
            components: SignalComponents::default(), strategy_candidate: true,
            strategy: Some("live-vwap-dislocation".into()), strategy_decision: None,
            market_regime: Some("range".into()), market_state: None,
            news_attribution: None, entry_gate: None,
            candle_reversals: Vec::new(),
            continuations: Vec::new(),
        };
        assert_eq!(market_context(&signal), "long:range:BTC-USDT:live-vwap-dislocation");
    }
}
