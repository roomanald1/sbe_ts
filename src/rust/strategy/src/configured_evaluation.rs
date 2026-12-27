//! Deterministic evaluation of canonical strategy configurations against
//! completed OHLCV candles. This module is deliberately independent of live
//! service state so the exact same evaluator can be used by replay, paper and
//! service adapters.

use crate::core::{
    CandidateConfigurationIdentity, ComponentConfiguration, ComponentParameter, ComponentPredicate,
    ConditionExpression, ExitComponent, SimultaneousExitResolution, StrategyComponent,
    StrategyConfiguration, TradeDirection,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ConfiguredCandle {
    pub open_time_ms: u64,
    pub close_time_ms: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MarketSeriesKey {
    pub symbol: String,
    pub timeframe: String,
}

#[derive(Clone, Debug, Default)]
pub struct CandidateMarketData {
    /// Candles are ordered oldest to newest. Evaluation rejects malformed or
    /// non-monotonic series rather than silently sorting or repairing them.
    pub series: BTreeMap<MarketSeriesKey, Vec<ConfiguredCandle>>,
}

impl CandidateMarketData {
    pub fn insert(
        &mut self,
        symbol: impl Into<String>,
        timeframe: impl Into<String>,
        candles: Vec<ConfiguredCandle>,
    ) {
        self.series.insert(
            MarketSeriesKey {
                symbol: symbol.into(),
                timeframe: timeframe.into(),
            },
            candles,
        );
    }

    fn completed_series(
        &self,
        symbol: &str,
        timeframe: &str,
        as_of_ms: u64,
    ) -> Result<&[ConfiguredCandle], ConfiguredEvaluationError> {
        let candles = self
            .series
            .get(&MarketSeriesKey {
                symbol: symbol.to_owned(),
                timeframe: timeframe.to_owned(),
            })
            .ok_or_else(|| ConfiguredEvaluationError::MissingSeries {
                symbol: symbol.to_owned(),
                timeframe: timeframe.to_owned(),
            })?;
        let end = candles.partition_point(|candle| candle.close_time_ms <= as_of_ms);
        let completed = &candles[..end];
        validate_candles(completed)?;
        let expected_ms = timeframe_millis(timeframe)?;
        for candle in completed {
            let actual_ms = candle.close_time_ms - candle.open_time_ms;
            if actual_ms != expected_ms {
                return Err(ConfiguredEvaluationError::TimeframeMismatch {
                    expected_ms,
                    actual_ms,
                });
            }
        }
        Ok(completed)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConfiguredEvaluationError {
    MissingSeries {
        symbol: String,
        timeframe: String,
    },
    InvalidCandle {
        index: usize,
        reason: &'static str,
    },
    InvalidTimeframe(String),
    TimeframeMismatch {
        expected_ms: u64,
        actual_ms: u64,
    },
    ReferenceMarketNotAligned {
        symbol: String,
        target_close_time_ms: u64,
        actual_close_time_ms: Option<u64>,
    },
    HigherTimeframeNotFresh {
        timeframe: String,
        target_close_time_ms: u64,
        actual_close_time_ms: Option<u64>,
    },
    CrossSectionalMarketNotAligned {
        symbol: String,
        target_close_time_ms: u64,
        actual_close_time_ms: Option<u64>,
    },
    InsufficientWarmup {
        required: usize,
        available: usize,
    },
    MissingParameter(&'static str),
    InvalidParameter(&'static str),
    UnsupportedComponent(StrategyComponent),
    UnsupportedExitComponent(ExitComponent),
}

fn timeframe_millis(timeframe: &str) -> Result<u64, ConfiguredEvaluationError> {
    let (amount, unit_multiplier) = if let Some(minutes) = timeframe.strip_suffix('m') {
        (minutes, 60_000_u64)
    } else if let Some(hours) = timeframe.strip_suffix('h') {
        (hours, 3_600_000_u64)
    } else if let Some(days) = timeframe.strip_suffix('d') {
        (days, 86_400_000_u64)
    } else if let Some(weeks) = timeframe.strip_suffix('w') {
        (weeks, 604_800_000_u64)
    } else {
        return Err(ConfiguredEvaluationError::InvalidTimeframe(
            timeframe.to_owned(),
        ));
    };
    let amount = amount
        .parse::<u64>()
        .ok()
        .filter(|amount| *amount > 0)
        .ok_or_else(|| ConfiguredEvaluationError::InvalidTimeframe(timeframe.to_owned()))?;
    amount
        .checked_mul(unit_multiplier)
        .ok_or_else(|| ConfiguredEvaluationError::InvalidTimeframe(timeframe.to_owned()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateEntryEvaluation {
    pub identity: CandidateConfigurationIdentity,
    pub symbol: String,
    pub timeframe: String,
    pub direction: TradeDirection,
    pub evaluated_at_ms: u64,
    pub signal_close_time_ms: u64,
    pub entry_conditions_met: bool,
    pub regime_conditions_met: bool,
    pub eligible: bool,
    pub predicate_evidence: Vec<CandidatePredicateEvidence>,
}

/// Bounded leaf-level evidence for one configured predicate. `parameters`
/// retains the exact configured thresholds; the observed value is the
/// predicate result against the completed candle series (or unknown if that
/// leaf could not be evaluated independently).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CandidatePredicateEvidence {
    pub predicate_id: String,
    pub component: StrategyComponent,
    pub predicate: ComponentPredicate,
    pub parameters: BTreeMap<String, ComponentParameter>,
    pub observed_value: Option<bool>,
    pub outcome: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidatePositionSnapshot {
    pub identity: CandidateConfigurationIdentity,
    pub symbol: String,
    pub direction: TradeDirection,
    pub entry_price: f64,
    pub entry_time_ms: u64,
    pub entry_atr: Option<f64>,
    pub held_bars: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CandidateExitDecision {
    pub identity: CandidateConfigurationIdentity,
    pub symbol: String,
    pub component: ExitComponent,
    pub rule_index: usize,
    pub timestamp_ms: u64,
    pub trigger_price: f64,
    pub reason: &'static str,
}

/// Evaluate one configured symbol at the latest candle fully closed by
/// `evaluation_time_ms`. No partial candle participates in any indicator.
pub fn evaluate_candidate_entry(
    configuration: &StrategyConfiguration,
    symbol: &str,
    market_data: &CandidateMarketData,
    evaluation_time_ms: u64,
) -> Result<CandidateEntryEvaluation, ConfiguredEvaluationError> {
    if !configuration
        .market
        .symbols
        .iter()
        .any(|allowed| allowed == symbol)
    {
        return Err(ConfiguredEvaluationError::InvalidParameter("symbol"));
    }
    let candles = market_data.completed_series(
        symbol,
        &configuration.market.signal_timeframe,
        evaluation_time_ms,
    )?;
    if candles.len() < configuration.market.minimum_warmup_bars as usize {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: configuration.market.minimum_warmup_bars as usize,
            available: candles.len(),
        });
    }
    let current_index =
        candles
            .len()
            .checked_sub(1)
            .ok_or(ConfiguredEvaluationError::InsufficientWarmup {
                required: 1,
                available: 0,
            })?;
    let configured_universe = configured_market_universe(configuration);
    let entry_conditions_met = evaluate_expression(
        &configuration.entry,
        candles,
        current_index,
        market_data,
        symbol,
        &configuration.market.signal_timeframe,
        &configured_universe,
    )?;
    let regime_conditions_met = match &configuration.regime {
        Some(regime) => evaluate_expression(
            regime,
            candles,
            current_index,
            market_data,
            symbol,
            &configuration.market.signal_timeframe,
            &configured_universe,
        )?,
        None => true,
    };
    let mut predicate_evidence = Vec::new();
    collect_predicate_evidence(
        "entry",
        "root",
        &configuration.entry,
        candles,
        current_index,
        market_data,
        symbol,
        &configuration.market.signal_timeframe,
        &configured_universe,
        &mut predicate_evidence,
    );
    if let Some(regime) = &configuration.regime {
        collect_predicate_evidence(
            "regime",
            "root",
            regime,
            candles,
            current_index,
            market_data,
            symbol,
            &configuration.market.signal_timeframe,
            &configured_universe,
            &mut predicate_evidence,
        );
    }
    let identity = CandidateConfigurationIdentity {
        candidate_id: configuration.candidate_id.clone(),
        configuration_version: configuration.configuration_version,
        content_hash: configuration
            .content_hash()
            .map_err(|_| ConfiguredEvaluationError::InvalidParameter("configuration_hash"))?,
    };
    Ok(CandidateEntryEvaluation {
        identity,
        symbol: symbol.to_owned(),
        timeframe: configuration.market.signal_timeframe.clone(),
        direction: configuration.market.direction,
        evaluated_at_ms: evaluation_time_ms,
        signal_close_time_ms: candles[current_index].close_time_ms,
        entry_conditions_met,
        regime_conditions_met,
        eligible: entry_conditions_met && regime_conditions_met,
        predicate_evidence,
    })
}

fn collect_predicate_evidence(
    gate: &str,
    path: &str,
    expression: &ConditionExpression,
    candles: &[ConfiguredCandle],
    index: usize,
    market_data: &CandidateMarketData,
    primary_symbol: &str,
    timeframe: &str,
    configured_universe: &[String],
    output: &mut Vec<CandidatePredicateEvidence>,
) {
    match expression {
        ConditionExpression::All(children) | ConditionExpression::Any(children) => {
            for (child_index, child) in children.iter().enumerate() {
                collect_predicate_evidence(
                    gate,
                    &format!("{path}.{child_index}"),
                    child,
                    candles,
                    index,
                    market_data,
                    primary_symbol,
                    timeframe,
                    configured_universe,
                    output,
                );
            }
        }
        ConditionExpression::Not(child) => {
            collect_predicate_evidence(
                gate,
                &format!("{path}.not"),
                child,
                candles,
                index,
                market_data,
                primary_symbol,
                timeframe,
                configured_universe,
                output,
            );
        }
        ConditionExpression::RisingEdge(child) => {
            collect_predicate_evidence(
                gate,
                &format!("{path}.rising_edge"),
                child,
                candles,
                index,
                market_data,
                primary_symbol,
                timeframe,
                configured_universe,
                output,
            );
        }
        ConditionExpression::Component(component) => {
            let leaf = ConditionExpression::Component(component.clone());
            let observed_value = evaluate_expression(
                &leaf,
                candles,
                index,
                market_data,
                primary_symbol,
                timeframe,
                configured_universe,
            )
            .ok();
            let component_name = serde_json::to_value(component.component)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown_component".to_owned());
            let predicate_name = serde_json::to_value(component.predicate)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| "unknown_predicate".to_owned());
            output.push(CandidatePredicateEvidence {
                predicate_id: format!("{gate}:{path}:{component_name}:{predicate_name}"),
                component: component.component,
                predicate: component.predicate,
                parameters: component.parameters.clone(),
                observed_value,
                outcome: match observed_value {
                    Some(true) => "pass",
                    Some(false) => "fail",
                    None => "unknown",
                },
            });
        }
    }
}

/// Evaluate the configured, ordered exit policy against the latest completed
/// bar. Position state carries entry-time facts; the caller owns durable
/// snapshot storage and updates held-bar state after each completed candle.
pub fn evaluate_candidate_exit(
    configuration: &StrategyConfiguration,
    market_data: &CandidateMarketData,
    position: &CandidatePositionSnapshot,
    evaluation_time_ms: u64,
) -> Result<Option<CandidateExitDecision>, ConfiguredEvaluationError> {
    if position.identity.candidate_id != configuration.candidate_id
        || position.identity.configuration_version != configuration.configuration_version
        || position.identity.content_hash
            != configuration
                .content_hash()
                .map_err(|_| ConfiguredEvaluationError::InvalidParameter("configuration_hash"))?
    {
        return Err(ConfiguredEvaluationError::InvalidParameter(
            "position_configuration_identity",
        ));
    }
    let candles = market_data.completed_series(
        &position.symbol,
        &configuration.market.signal_timeframe,
        evaluation_time_ms,
    )?;
    let Some((current_index, current)) = candles.iter().enumerate().next_back() else {
        return Ok(None);
    };
    let configured_universe = configured_market_universe(configuration);
    let invalidation_condition = without_transition_edges(
        configuration
            .exits
            .signal_invalidation_condition
            .as_ref()
            .unwrap_or(&configuration.entry),
    );
    let mut triggered = Vec::new();
    for (rule_index, rule) in configuration.exits.ordered_rules.iter().enumerate() {
        let trigger = match rule.component {
            ExitComponent::FixedHoldingPeriod | ExitComponent::MaximumHoldingPeriod => {
                let bars = integer_parameter(&rule.parameters, "bars")? as u32;
                (position.held_bars >= bars).then_some((current.close, "holding_period"))
            }
            ExitComponent::SignalInvalidation => {
                let entry_still_true = evaluate_expression(
                    &invalidation_condition,
                    candles,
                    current_index,
                    market_data,
                    &position.symbol,
                    &configuration.market.signal_timeframe,
                    &configured_universe,
                )?;
                (!entry_still_true).then_some((current.close, "signal_invalidated"))
            }
            ExitComponent::SignalReversal => {
                return Err(ConfiguredEvaluationError::UnsupportedExitComponent(
                    ExitComponent::SignalReversal,
                ));
            }
            ExitComponent::AtrStopLoss
            | ExitComponent::AtrTrailingStop
            | ExitComponent::AtrCloseTrailingStop
            | ExitComponent::AtrBracketStopTarget => {
                if rule.component == ExitComponent::AtrBracketStopTarget {
                    let period = integer_parameter(&rule.parameters, "atr_period")? as usize;
                    let stop_multiplier = number_parameter(&rule.parameters, "stop_multiplier")?;
                    let reward_multiple = number_parameter(&rule.parameters, "reward_multiple")?;
                    let atr_value = match position.entry_atr {
                        Some(value) if value.is_finite() && value > 0.0 => value,
                        _ => {
                            let entry_index = candles
                                .partition_point(|bar| bar.open_time_ms < position.entry_time_ms)
                                .checked_sub(1)
                                .ok_or(ConfiguredEvaluationError::InvalidParameter(
                                    "entry_time_ms",
                                ))?;
                            atr(candles, entry_index, period)?
                        }
                    };
                    let risk = atr_value * stop_multiplier;
                    let (stop, target) = match position.direction {
                        TradeDirection::Long => (
                            position.entry_price - risk,
                            position.entry_price + risk * reward_multiple,
                        ),
                        TradeDirection::Short => (
                            position.entry_price + risk,
                            position.entry_price - risk * reward_multiple,
                        ),
                    };
                    let (stop_touched, target_touched, gap_stop, gap_target) =
                        match position.direction {
                            TradeDirection::Long => (
                                current.low <= stop,
                                current.high >= target,
                                current.open <= stop,
                                current.open >= target,
                            ),
                            TradeDirection::Short => (
                                current.high >= stop,
                                current.low <= target,
                                current.open >= stop,
                                current.open <= target,
                            ),
                        };
                    // Preserve the research conservative intrabar convention:
                    // stop wins a dual touch unless the open gaps through target.
                    let bracket_fill = if gap_stop {
                        Some(current.open)
                    } else if target_touched && gap_target {
                        Some(current.open)
                    } else if stop_touched {
                        Some(stop)
                    } else if target_touched {
                        Some(target)
                    } else {
                        None
                    };
                    bracket_fill.map(|price| (price, "atr_bracket"))
                } else {
                    let multiplier = number_parameter(&rule.parameters, "multiplier")?;
                    let atr = match position.entry_atr {
                        Some(atr) if atr.is_finite() && atr > 0.0 => atr,
                        _ => {
                            let period =
                                integer_parameter(&rule.parameters, "atr_period")? as usize;
                            let entry_index = candles
                                .partition_point(|bar| bar.close_time_ms <= position.entry_time_ms)
                                .checked_sub(1)
                                .ok_or(ConfiguredEvaluationError::InvalidParameter(
                                    "entry_time_ms",
                                ))?;
                            atr(candles, entry_index, period)?
                        }
                    };
                    let anchor = if rule.component == ExitComponent::AtrCloseTrailingStop {
                        let entry_index = candles
                            .partition_point(|bar| bar.open_time_ms < position.entry_time_ms);
                        if current_index < entry_index {
                            return Err(ConfiguredEvaluationError::InvalidParameter(
                                "entry_time_ms",
                            ));
                        }
                        let initial = position.entry_price;
                        candles[entry_index..current_index]
                            .iter()
                            .fold(initial, |stop, bar| match position.direction {
                                TradeDirection::Long => stop.max(bar.close),
                                TradeDirection::Short => stop.min(bar.close),
                            })
                    } else if rule.component == ExitComponent::AtrTrailingStop {
                        let prior_index = current_index.saturating_sub(1);
                        let entry_index = candles
                            .partition_point(|bar| bar.open_time_ms < position.entry_time_ms);
                        if prior_index < entry_index {
                            position.entry_price
                        } else {
                            let window = &candles[entry_index..=prior_index];
                            match position.direction {
                                TradeDirection::Long => window
                                    .iter()
                                    .map(|bar| bar.high)
                                    .fold(position.entry_price, f64::max),
                                TradeDirection::Short => window
                                    .iter()
                                    .map(|bar| bar.low)
                                    .fold(position.entry_price, f64::min),
                            }
                        }
                    } else {
                        position.entry_price
                    };
                    let stop = match position.direction {
                        TradeDirection::Long => anchor - atr * multiplier,
                        TradeDirection::Short => anchor + atr * multiplier,
                    };
                    let touched = match position.direction {
                        TradeDirection::Long => current.low <= stop,
                        TradeDirection::Short => current.high >= stop,
                    };
                    touched.then_some((stop, "atr_stop"))
                }
            }
            ExitComponent::BracketStopLossTakeProfit | ExitComponent::PercentageRiskReward => {
                let stop_fraction = number_parameter(&rule.parameters, "stop_loss_fraction")?;
                let reward_multiple = if rule.component == ExitComponent::PercentageRiskReward {
                    number_parameter(&rule.parameters, "reward_multiple")?
                } else {
                    number_parameter(&rule.parameters, "take_profit_fraction")? / stop_fraction
                };
                let risk = position.entry_price * stop_fraction;
                let (stop, target) = match position.direction {
                    TradeDirection::Long => (
                        position.entry_price - risk,
                        position.entry_price + risk * reward_multiple,
                    ),
                    TradeDirection::Short => (
                        position.entry_price + risk,
                        position.entry_price - risk * reward_multiple,
                    ),
                };
                let stop_touched = match position.direction {
                    TradeDirection::Long => current.low <= stop,
                    TradeDirection::Short => current.high >= stop,
                };
                let target_touched = match position.direction {
                    TradeDirection::Long => current.high >= target,
                    TradeDirection::Short => current.low <= target,
                };
                // Conservative OHLC ambiguity: when both levels occur in one
                // candle, stop loss wins; this is not lower-timeframe proof.
                if stop_touched {
                    Some((stop, "bracket_stop"))
                } else if target_touched {
                    Some((target, "bracket_target"))
                } else {
                    None
                }
            }
            ExitComponent::ProtectiveExit => {
                return Err(ConfiguredEvaluationError::UnsupportedExitComponent(
                    ExitComponent::ProtectiveExit,
                ));
            }
        };
        if let Some((trigger_price, reason)) = trigger {
            triggered.push(CandidateExitDecision {
                identity: position.identity.clone(),
                symbol: position.symbol.clone(),
                component: rule.component,
                rule_index,
                timestamp_ms: current.close_time_ms,
                trigger_price,
                reason,
            });
            if configuration.exits.simultaneous_resolution
                == SimultaneousExitResolution::FirstInOrder
            {
                return Ok(triggered.into_iter().next());
            }
        }
    }
    Ok(match configuration.exits.simultaneous_resolution {
        SimultaneousExitResolution::FirstInOrder => triggered.into_iter().next(),
        SimultaneousExitResolution::MostProtective => {
            triggered.into_iter().min_by(|left, right| {
                let left_pnl =
                    signed_move(position.direction, position.entry_price, left.trigger_price);
                let right_pnl = signed_move(
                    position.direction,
                    position.entry_price,
                    right.trigger_price,
                );
                left_pnl.total_cmp(&right_pnl)
            })
        }
    })
}

/// Transition wrappers express *when an entry is first actionable*. Signal
/// invalidation asks whether the underlying entry/regime state still holds,
/// not whether it rose again on every bar. Removing edge wrappers here keeps
/// entry de-duplication while making reversal/invalidation and holding caps
/// compose correctly.
fn without_transition_edges(expression: &ConditionExpression) -> ConditionExpression {
    match expression {
        ConditionExpression::RisingEdge(child) => without_transition_edges(child),
        ConditionExpression::All(children) => {
            ConditionExpression::All(children.iter().map(without_transition_edges).collect())
        }
        ConditionExpression::Any(children) => {
            ConditionExpression::Any(children.iter().map(without_transition_edges).collect())
        }
        ConditionExpression::Not(child) => {
            ConditionExpression::Not(Box::new(without_transition_edges(child)))
        }
        ConditionExpression::Component(component) => {
            let mut component = component.clone();
            component.predicate = match component.predicate {
                ComponentPredicate::CrossAbove => ComponentPredicate::Positive,
                ComponentPredicate::CrossBelow => ComponentPredicate::Negative,
                predicate => predicate,
            };
            ConditionExpression::Component(component)
        }
    }
}

fn signed_move(direction: TradeDirection, entry: f64, exit: f64) -> f64 {
    match direction {
        TradeDirection::Long => exit - entry,
        TradeDirection::Short => entry - exit,
    }
}

fn validate_candles(candles: &[ConfiguredCandle]) -> Result<(), ConfiguredEvaluationError> {
    let mut previous_close_time = None;
    for (index, candle) in candles.iter().enumerate() {
        if candle.close_time_ms <= candle.open_time_ms {
            return Err(ConfiguredEvaluationError::InvalidCandle {
                index,
                reason: "close time must follow open time",
            });
        }
        if previous_close_time.is_some_and(|previous| candle.open_time_ms < previous) {
            return Err(ConfiguredEvaluationError::InvalidCandle {
                index,
                reason: "candles overlap or are not time ordered",
            });
        }
        if [
            candle.open,
            candle.high,
            candle.low,
            candle.close,
            candle.volume,
        ]
        .iter()
        .any(|value| !value.is_finite())
            || candle.low <= 0.0
            || candle.high < candle.low
            || candle.high < candle.open.max(candle.close)
            || candle.low > candle.open.min(candle.close)
            || candle.volume < 0.0
        {
            return Err(ConfiguredEvaluationError::InvalidCandle {
                index,
                reason: "invalid OHLCV values",
            });
        }
        previous_close_time = Some(candle.close_time_ms);
    }
    Ok(())
}

fn evaluate_expression(
    expression: &ConditionExpression,
    candles: &[ConfiguredCandle],
    index: usize,
    market_data: &CandidateMarketData,
    primary_symbol: &str,
    timeframe: &str,
    configured_universe: &[String],
) -> Result<bool, ConfiguredEvaluationError> {
    match expression {
        ConditionExpression::All(children) => {
            for child in children {
                if !evaluate_expression(
                    child,
                    candles,
                    index,
                    market_data,
                    primary_symbol,
                    timeframe,
                    configured_universe,
                )? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        ConditionExpression::Any(children) => {
            for child in children {
                if evaluate_expression(
                    child,
                    candles,
                    index,
                    market_data,
                    primary_symbol,
                    timeframe,
                    configured_universe,
                )? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ConditionExpression::Not(child) => Ok(!evaluate_expression(
            child,
            candles,
            index,
            market_data,
            primary_symbol,
            timeframe,
            configured_universe,
        )?),
        ConditionExpression::RisingEdge(child) => {
            if index == 0 {
                return Ok(false);
            }
            let current = evaluate_expression(
                child,
                candles,
                index,
                market_data,
                primary_symbol,
                timeframe,
                configured_universe,
            )?;
            if !current {
                return Ok(false);
            }
            let previous = evaluate_expression(
                child,
                candles,
                index - 1,
                market_data,
                primary_symbol,
                timeframe,
                configured_universe,
            )?;
            Ok(!previous)
        }
        ConditionExpression::Component(component) => {
            if component.component == StrategyComponent::SynchronizedUniverseEligibility {
                let minimum_symbols =
                    integer_parameter(&component.parameters, "minimum_symbols")? as usize;
                let warmup_bars = integer_parameter(&component.parameters, "warmup_bars")? as usize;
                let require_btc = match component.parameters.get("require_btc") {
                    Some(ComponentParameter::Boolean(value)) => *value,
                    Some(_) => {
                        return Err(ConfiguredEvaluationError::InvalidParameter("require_btc"));
                    }
                    None => {
                        return Err(ConfiguredEvaluationError::MissingParameter("require_btc"));
                    }
                };
                let require_primary_warmup =
                    match component.parameters.get("require_primary_warmup") {
                        Some(ComponentParameter::Boolean(value)) => *value,
                        Some(_) => {
                            return Err(ConfiguredEvaluationError::InvalidParameter(
                                "require_primary_warmup",
                            ));
                        }
                        None => false,
                    };
                let target_close_time_ms = candles[index].close_time_ms;
                let mut warmed_symbols = 0_usize;
                let mut warmed_btc = false;
                let mut warmed_primary = false;
                for symbol in configured_universe {
                    let series =
                        match market_data.completed_series(symbol, timeframe, target_close_time_ms)
                        {
                            Ok(series) => series,
                            Err(ConfiguredEvaluationError::MissingSeries { .. }) => continue,
                            Err(error) => return Err(error),
                        };
                    if series
                        .last()
                        .is_none_or(|last| last.close_time_ms != target_close_time_ms)
                    {
                        continue;
                    }
                    let mut contiguous_bars = 1_usize;
                    for index in (1..series.len()).rev() {
                        if series[index - 1].close_time_ms != series[index].open_time_ms {
                            break;
                        }
                        contiguous_bars += 1;
                        if contiguous_bars >= warmup_bars {
                            break;
                        }
                    }
                    if contiguous_bars >= warmup_bars {
                        warmed_symbols += 1;
                        warmed_btc |= symbol.eq_ignore_ascii_case("BTCUSDT")
                            || symbol.eq_ignore_ascii_case("BTC-USDT");
                        warmed_primary |= symbol.eq_ignore_ascii_case(primary_symbol);
                    }
                }
                return Ok(warmed_symbols >= minimum_symbols
                    && (!require_btc || warmed_btc)
                    && (!require_primary_warmup || warmed_primary));
            }
            if component.component == StrategyComponent::MarketBreadth {
                let minimum_assets =
                    integer_parameter(&component.parameters, "minimum_assets")? as usize;
                let threshold = number_parameter(&component.parameters, "threshold")?;
                let target_close_time_ms = candles[index].close_time_ms;
                let mut warmed = 0_usize;
                let mut bullish = 0_usize;
                for symbol in configured_universe {
                    let series =
                        match market_data.completed_series(symbol, timeframe, target_close_time_ms)
                        {
                            Ok(series) => series,
                            Err(ConfiguredEvaluationError::MissingSeries { .. }) => continue,
                            Err(error) => return Err(error),
                        };
                    if series.last().is_none_or(|last| {
                        last.close_time_ms != target_close_time_ms || series.len() < 201
                    }) {
                        continue;
                    }
                    let mut contiguous_bars = 1_usize;
                    for series_index in (1..series.len()).rev() {
                        if series[series_index - 1].close_time_ms
                            != series[series_index].open_time_ms
                        {
                            break;
                        }
                        contiguous_bars += 1;
                        if contiguous_bars >= 201 {
                            break;
                        }
                    }
                    if contiguous_bars < 201 {
                        continue;
                    }
                    let last_index = series.len() - 1;
                    let trend_sma = sma(series, last_index, 200)?;
                    warmed += 1;
                    bullish += usize::from(series[last_index].close > trend_sma);
                }
                if warmed < minimum_assets || warmed == 0 {
                    return Ok(false);
                }
                let breadth = bullish as f64 / warmed as f64;
                return Ok(match component.predicate {
                    ComponentPredicate::Bullish => breadth > threshold,
                    ComponentPredicate::Bearish => breadth < 1.0 - threshold,
                    _ => {
                        return Err(ConfiguredEvaluationError::UnsupportedComponent(
                            StrategyComponent::MarketBreadth,
                        ));
                    }
                });
            }
            if component.component == StrategyComponent::RelativeStrengthRanking {
                let lookback = integer_parameter(&component.parameters, "lookback")? as usize;
                let top_n = integer_parameter(&component.parameters, "top_n")? as usize;
                let eligible_asset_trend_lookback = component
                    .parameters
                    .get("eligible_asset_trend_lookback")
                    .map(|value| match value {
                        ComponentParameter::Integer(value) if *value > 0 => Ok(*value as usize),
                        _ => Err(ConfiguredEvaluationError::InvalidParameter(
                            "eligible_asset_trend_lookback",
                        )),
                    })
                    .transpose()?;
                let allow_partial_universe =
                    match component.parameters.get("allow_partial_universe") {
                        Some(ComponentParameter::Boolean(value)) => *value,
                        Some(_) => {
                            return Err(ConfiguredEvaluationError::InvalidParameter(
                                "allow_partial_universe",
                            ));
                        }
                        None => false,
                    };
                let rank_minimum_warmup_bars = component
                    .parameters
                    .get("rank_minimum_warmup_bars")
                    .map(|value| match value {
                        ComponentParameter::Integer(value) if *value > 0 => Ok(*value as usize),
                        _ => Err(ConfiguredEvaluationError::InvalidParameter(
                            "rank_minimum_warmup_bars",
                        )),
                    })
                    .transpose()?;
                if configured_universe.is_empty() || top_n == 0 {
                    return Err(ConfiguredEvaluationError::InvalidParameter("top_n"));
                }
                let target_close_time_ms = candles[index].close_time_ms;
                let mut scores = Vec::with_capacity(configured_universe.len());
                for (universe_index, symbol) in configured_universe.iter().enumerate() {
                    let series =
                        match market_data.completed_series(symbol, timeframe, target_close_time_ms)
                        {
                            Ok(series) => series,
                            Err(ConfiguredEvaluationError::MissingSeries { .. })
                                if allow_partial_universe =>
                            {
                                continue;
                            }
                            Err(error) => return Err(error),
                        };
                    let Some((series_index, last)) = series.iter().enumerate().next_back() else {
                        if allow_partial_universe {
                            continue;
                        }
                        return Err(ConfiguredEvaluationError::InsufficientWarmup {
                            required: lookback + 1,
                            available: 0,
                        });
                    };
                    if last.close_time_ms != target_close_time_ms {
                        if allow_partial_universe {
                            continue;
                        }
                        return Err(ConfiguredEvaluationError::CrossSectionalMarketNotAligned {
                            symbol: symbol.clone(),
                            target_close_time_ms,
                            actual_close_time_ms: Some(last.close_time_ms),
                        });
                    }
                    if series_index < lookback {
                        if allow_partial_universe {
                            continue;
                        }
                        return Err(ConfiguredEvaluationError::InsufficientWarmup {
                            required: lookback + 1,
                            available: series_index + 1,
                        });
                    }
                    if let Some(minimum_warmup_bars) = rank_minimum_warmup_bars {
                        if series_index + 1 < minimum_warmup_bars {
                            continue;
                        }
                        let warmup_start = series_index + 1 - minimum_warmup_bars;
                        if !series[warmup_start..=series_index]
                            .windows(2)
                            .all(|pair| pair[0].close_time_ms == pair[1].open_time_ms)
                        {
                            continue;
                        }
                    }
                    if let Some(trend_lookback) = eligible_asset_trend_lookback {
                        if series_index + 1 < trend_lookback {
                            continue;
                        }
                        let trend_start = series_index + 1 - trend_lookback;
                        if !series[trend_start..=series_index]
                            .windows(2)
                            .all(|pair| pair[0].close_time_ms == pair[1].open_time_ms)
                        {
                            continue;
                        }
                        if last.close <= sma(series, series_index, trend_lookback)? {
                            continue;
                        }
                    }
                    let score = last.close / series[series_index - lookback].close - 1.0;
                    scores.push((symbol, score, universe_index));
                }
                if matches!(
                    component.predicate,
                    ComponentPredicate::FewerThanOutperformers
                        | ComponentPredicate::FewerThanUnderperformers
                ) {
                    let primary_score = scores
                        .iter()
                        .find(|(symbol, _, _)| symbol.as_str() == primary_symbol)
                        .map(|(_, score, _)| *score)
                        .ok_or_else(|| ConfiguredEvaluationError::MissingSeries {
                            symbol: primary_symbol.to_owned(),
                            timeframe: timeframe.to_owned(),
                        })?;
                    let strict_outrank_count = scores
                        .iter()
                        .filter(|(_, score, _)| match component.predicate {
                            ComponentPredicate::FewerThanOutperformers => *score > primary_score,
                            ComponentPredicate::FewerThanUnderperformers => *score < primary_score,
                            _ => false,
                        })
                        .count();
                    return Ok(strict_outrank_count < top_n);
                }
                let descending = match component.predicate {
                    ComponentPredicate::TopRank => true,
                    ComponentPredicate::BottomRank => false,
                    _ => {
                        return Err(ConfiguredEvaluationError::UnsupportedComponent(
                            StrategyComponent::RelativeStrengthRanking,
                        ));
                    }
                };
                scores.retain(|(_, score, _)| {
                    if descending {
                        *score > 0.0
                    } else {
                        *score < 0.0
                    }
                });
                scores.sort_by(|left, right| {
                    let rank_order = if descending {
                        right.1.total_cmp(&left.1)
                    } else {
                        left.1.total_cmp(&right.1)
                    };
                    rank_order.then_with(|| left.2.cmp(&right.2))
                });
                return Ok(scores
                    .iter()
                    .take(top_n)
                    .any(|(symbol, _, _)| symbol.as_str() == primary_symbol));
            }
            if component.component == StrategyComponent::HigherTimeframeTrend {
                let ComponentParameter::Text(higher_timeframe) = component
                    .parameters
                    .get("timeframe")
                    .ok_or(ConfiguredEvaluationError::MissingParameter("timeframe"))?
                else {
                    return Err(ConfiguredEvaluationError::InvalidParameter("timeframe"));
                };
                let higher_timeframe_ms = timeframe_millis(higher_timeframe)?;
                let primary_timeframe_ms = timeframe_millis(timeframe)?;
                if higher_timeframe_ms <= primary_timeframe_ms {
                    return Err(ConfiguredEvaluationError::InvalidParameter("timeframe"));
                }
                let target_close_time_ms = candles[index].close_time_ms;
                let higher = market_data.completed_series(
                    primary_symbol,
                    higher_timeframe,
                    target_close_time_ms,
                )?;
                let Some((higher_index, higher_candle)) = higher.iter().enumerate().next_back()
                else {
                    return Err(ConfiguredEvaluationError::HigherTimeframeNotFresh {
                        timeframe: higher_timeframe.clone(),
                        target_close_time_ms,
                        actual_close_time_ms: None,
                    });
                };
                if target_close_time_ms.saturating_sub(higher_candle.close_time_ms)
                    >= higher_timeframe_ms
                {
                    return Err(ConfiguredEvaluationError::HigherTimeframeNotFresh {
                        timeframe: higher_timeframe.clone(),
                        target_close_time_ms,
                        actual_close_time_ms: Some(higher_candle.close_time_ms),
                    });
                }
                // A higher-timeframe moving average is undefined when its
                // lookback crosses a source-data gap. Treat that gate as
                // unavailable/inactive, matching the research `aligned`
                // contract instead of computing SMA over a sparse window.
                let lookback = integer_parameter(&component.parameters, "lookback")? as usize;
                if higher_index + 1 < lookback {
                    return Ok(false);
                }
                let first_index = higher_index + 1 - lookback;
                let expected_first_open = higher_candle
                    .open_time_ms
                    .saturating_sub((lookback.saturating_sub(1) as u64) * higher_timeframe_ms);
                if higher[first_index].open_time_ms != expected_first_open {
                    return Ok(false);
                }
                // `completed_series` excludes future candles; fail closed if
                // the latest causal higher-timeframe candle is stale.
                return evaluate_component(component, higher, higher_index);
            }
            let Some(ComponentParameter::Text(reference_symbol)) =
                component.parameters.get("reference_symbol")
            else {
                return evaluate_component(component, candles, index);
            };
            if reference_symbol == primary_symbol {
                if component.component == StrategyComponent::BtcTrend {
                    return evaluate_component(component, candles, index);
                }
                return Err(ConfiguredEvaluationError::InvalidParameter(
                    "reference_symbol",
                ));
            }
            let target_close_time_ms = candles[index].close_time_ms;
            let reference =
                market_data.completed_series(reference_symbol, timeframe, target_close_time_ms)?;
            let Some((reference_index, reference_candle)) =
                reference.iter().enumerate().next_back()
            else {
                return Err(ConfiguredEvaluationError::ReferenceMarketNotAligned {
                    symbol: reference_symbol.clone(),
                    target_close_time_ms,
                    actual_close_time_ms: None,
                });
            };
            if reference_candle.close_time_ms != target_close_time_ms {
                return Err(ConfiguredEvaluationError::ReferenceMarketNotAligned {
                    symbol: reference_symbol.clone(),
                    target_close_time_ms,
                    actual_close_time_ms: Some(reference_candle.close_time_ms),
                });
            }
            // `completed_series` is bounded by the target close, so no future
            // reference candle can influence this condition.
            evaluate_component(component, reference, reference_index)
        }
    }
}

fn configured_market_universe(configuration: &StrategyConfiguration) -> Vec<String> {
    let mut universe = Vec::with_capacity(
        configuration.market.symbols.len() + configuration.market.reference_markets.len(),
    );
    for symbol in configuration
        .market
        .symbols
        .iter()
        .chain(configuration.market.reference_markets.iter())
    {
        if !universe.iter().any(|existing| existing == symbol) {
            universe.push(symbol.clone());
        }
    }
    universe
}

fn evaluate_component(
    component: &ComponentConfiguration,
    candles: &[ConfiguredCandle],
    index: usize,
) -> Result<bool, ConfiguredEvaluationError> {
    if component.component == StrategyComponent::RelativeMomentum {
        return crate::evaluate_relative_momentum_component(component, candles, index);
    }
    let lookback =
        || integer_parameter(&component.parameters, "lookback").map(|value| value as usize);
    let current_close = candles[index].close;
    let previous_close = index.checked_sub(1).map(|previous| candles[previous].close);
    let (value, previous_value) = match component.component {
        StrategyComponent::Sma => {
            let period = lookback()?;
            let previous = (index >= period)
                .then(|| sma(candles, index - 1, period))
                .transpose()?;
            (sma(candles, index, period)?, previous)
        }
        StrategyComponent::SmaCrossover => {
            let fast = integer_parameter(&component.parameters, "fast_lookback")? as usize;
            let slow = integer_parameter(&component.parameters, "slow_lookback")? as usize;
            if fast >= slow {
                return Err(ConfiguredEvaluationError::InvalidParameter("fast_lookback"));
            }
            if index < slow {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: slow + 1,
                    available: index + 1,
                });
            }
            let current_fast = sma(candles, index, fast)?;
            let current_slow = sma(candles, index, slow)?;
            let previous_fast = sma(candles, index - 1, fast)?;
            let previous_slow = sma(candles, index - 1, slow)?;
            return Ok(match component.predicate {
                ComponentPredicate::CrossAbove => {
                    previous_fast <= previous_slow && current_fast > current_slow
                }
                ComponentPredicate::CrossBelow => {
                    previous_fast >= previous_slow && current_fast < current_slow
                }
                ComponentPredicate::Positive => current_fast > current_slow,
                ComponentPredicate::Negative => current_fast < current_slow,
                _ => {
                    return Err(ConfiguredEvaluationError::UnsupportedComponent(
                        StrategyComponent::SmaCrossover,
                    ));
                }
            });
        }
        StrategyComponent::Ema => {
            let period = lookback()?;
            let previous = (index >= period)
                .then(|| ema(candles, index - 1, period))
                .transpose()?;
            (ema(candles, index, period)?, previous)
        }
        StrategyComponent::DonchianBreakout => {
            let period = lookback()?;
            if index < period {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period + 1,
                    available: index + 1,
                });
            }
            let previous = &candles[index - period..index];
            let upper = previous
                .iter()
                .map(|candle| candle.high)
                .fold(f64::NEG_INFINITY, f64::max);
            let lower = previous
                .iter()
                .map(|candle| candle.low)
                .fold(f64::INFINITY, f64::min);
            let predicate = match component.predicate {
                ComponentPredicate::BreakoutUp => current_close > upper,
                ComponentPredicate::BreakoutDown => current_close < lower,
                _ => false,
            };
            return Ok(predicate);
        }
        StrategyComponent::RangeReversal => {
            let period = lookback()?;
            let threshold = number_parameter(&component.parameters, "range_fraction")?;
            if !threshold.is_finite() || !(0.0..=0.5).contains(&threshold) {
                return Err(ConfiguredEvaluationError::InvalidParameter(
                    "range_fraction",
                ));
            }
            if index < period {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period + 1,
                    available: index + 1,
                });
            }
            let (upper, lower) = high_low(candles, index - 1, period)?;
            let width = upper - lower;
            if width <= 0.0 {
                return Err(ConfiguredEvaluationError::InvalidParameter("range"));
            }
            let position = (current_close - lower) / width;
            return Ok(match component.predicate {
                ComponentPredicate::Bullish => {
                    position < threshold && candles[index].close > candles[index].open
                }
                ComponentPredicate::Bearish => {
                    position > 1.0 - threshold && candles[index].close < candles[index].open
                }
                _ => {
                    return Err(ConfiguredEvaluationError::UnsupportedComponent(
                        StrategyComponent::RangeReversal,
                    ));
                }
            });
        }
        StrategyComponent::Momentum => {
            let period = lookback()?;
            if index < period {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period + 1,
                    available: index + 1,
                });
            }
            let value = current_close / candles[index - period].close - 1.0;
            let previous = if index > period {
                Some(candles[index - 1].close / candles[index - period - 1].close - 1.0)
            } else {
                None
            };
            (value, previous)
        }
        StrategyComponent::MomentumAcceleration => {
            let fast = integer_parameter(&component.parameters, "fast_lookback")? as usize;
            let slow = integer_parameter(&component.parameters, "slow_lookback")? as usize;
            if index < slow {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: slow + 1,
                    available: index + 1,
                });
            }
            let fast_return = current_close / candles[index - fast].close - 1.0;
            let slow_return = current_close / candles[index - slow].close - 1.0;
            (fast_return - slow_return, None)
        }
        StrategyComponent::OneBarReturnAcceleration => {
            if index < 2 {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: 3,
                    available: index + 1,
                });
            }
            let current_return = current_close / candles[index - 1].close - 1.0;
            let previous_return = candles[index - 1].close / candles[index - 2].close - 1.0;
            (current_return - previous_return, None)
        }
        StrategyComponent::CandleAbsorption => {
            let period = lookback()?;
            let minimum_ratio = number_parameter(&component.parameters, "minimum_ratio")?;
            if !minimum_ratio.is_finite() || minimum_ratio <= 0.0 {
                return Err(ConfiguredEvaluationError::InvalidParameter("minimum_ratio"));
            }
            if index + 1 < period {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period,
                    available: index + 1,
                });
            }
            let absorption_at = |bar_index: usize| -> Result<bool, ConfiguredEvaluationError> {
                let start = bar_index + 1 - period;
                let mean_volume = candles[start..=bar_index]
                    .iter()
                    .map(|candle| candle.volume)
                    .sum::<f64>()
                    / period as f64;
                let candle = &candles[bar_index];
                let range = candle.high - candle.low;
                if mean_volume <= 0.0 || range <= 0.0 {
                    return Ok(false);
                }
                let body_fraction = (candle.close - candle.open).abs() / range;
                let volume_spike = candle.volume > minimum_ratio * mean_volume;
                let small_body = body_fraction < 0.3;
                let direction_matches = match component.predicate {
                    ComponentPredicate::Bullish => candle.close > candle.open,
                    ComponentPredicate::Bearish => candle.close < candle.open,
                    _ => {
                        return Err(ConfiguredEvaluationError::UnsupportedComponent(
                            StrategyComponent::CandleAbsorption,
                        ));
                    }
                };
                Ok(volume_spike && small_body && direction_matches)
            };
            // Source signals are state predicates converted to entry events
            // only on a false-to-true transition. Avoid re-emitting sustained
            // proxy conditions on every candle.
            let current = absorption_at(index)?;
            let previous = if index > 0 && index >= period {
                absorption_at(index - 1)?
            } else {
                false
            };
            return Ok(current && !previous);
        }
        StrategyComponent::Rsi => {
            let period = lookback()?;
            let previous = (index > period)
                .then(|| rsi(candles, index - 1, period))
                .transpose()?;
            (rsi(candles, index, period)?, previous)
        }
        StrategyComponent::CandleDirection => {
            return Ok(match component.predicate {
                ComponentPredicate::Bullish => candles[index].close > candles[index].open,
                ComponentPredicate::Bearish => candles[index].close < candles[index].open,
                _ => {
                    return Err(ConfiguredEvaluationError::UnsupportedComponent(
                        StrategyComponent::CandleDirection,
                    ));
                }
            });
        }
        StrategyComponent::VwapDeviation => {
            let period = lookback()?;
            if index + 1 < period {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period,
                    available: index + 1,
                });
            }
            let window = &candles[index + 1 - period..=index];
            let volume = window.iter().map(|candle| candle.volume).sum::<f64>();
            if volume <= 0.0 {
                return Err(ConfiguredEvaluationError::InvalidParameter("volume"));
            }
            let vwap = window
                .iter()
                .map(|candle| (candle.high + candle.low + candle.close) / 3.0 * candle.volume)
                .sum::<f64>()
                / volume;
            let deviation_bps = (current_close / vwap - 1.0) * 10_000.0;
            return Ok(match component.predicate {
                ComponentPredicate::PriceBelow => {
                    let threshold = number_parameter(&component.parameters, "threshold_bps")?;
                    deviation_bps < -threshold
                }
                ComponentPredicate::PriceAbove => {
                    let threshold = number_parameter(&component.parameters, "threshold_bps")?;
                    deviation_bps > threshold
                }
                ComponentPredicate::WithinBand => {
                    deviation_bps >= number_parameter(&component.parameters, "minimum_bps")?
                        && deviation_bps <= number_parameter(&component.parameters, "maximum_bps")?
                }
                _ => {
                    return Err(ConfiguredEvaluationError::UnsupportedComponent(
                        StrategyComponent::VwapDeviation,
                    ));
                }
            });
        }
        StrategyComponent::BtcTrend
        | StrategyComponent::AssetTrend
        | StrategyComponent::HigherTimeframeTrend => {
            let period = lookback()?;
            let mean = sma(candles, index, period)?;
            if component.component == StrategyComponent::AssetTrend
                && component.predicate == ComponentPredicate::Sideways
            {
                let threshold_bps = number_parameter(&component.parameters, "threshold_bps")?;
                if threshold_bps < 0.0 {
                    return Err(ConfiguredEvaluationError::InvalidParameter("threshold_bps"));
                }
                return Ok(((current_close / mean - 1.0) * 10_000.0).abs() <= threshold_bps);
            }
            (mean, None)
        }
        StrategyComponent::Range => {
            let period = lookback()?;
            let (high, low) = high_low(candles, index, period)?;
            let max_bps = number_parameter(&component.parameters, "maximum_range_bps")?;
            return Ok((high - low) / low * 10_000.0 <= max_bps);
        }
        StrategyComponent::EfficientTrend | StrategyComponent::Sideways => {
            let period = lookback()?;
            let efficiency = efficiency_ratio(candles, index, period)?;
            let threshold_key = if component.component == StrategyComponent::EfficientTrend {
                "minimum_efficiency"
            } else {
                "maximum_efficiency"
            };
            let threshold = number_parameter(&component.parameters, threshold_key)?;
            return Ok(
                if component.component == StrategyComponent::EfficientTrend {
                    efficiency >= threshold
                } else {
                    efficiency <= threshold
                },
            );
        }
        StrategyComponent::ReturnVolatilityExpansion
        | StrategyComponent::ReturnVolatilityContraction
        | StrategyComponent::ReturnVolatilityBand => {
            let period = lookback()?;
            let baseline = integer_parameter(&component.parameters, "baseline_lookback")? as usize;
            if baseline == 0 {
                return Err(ConfiguredEvaluationError::InvalidParameter(
                    "baseline_lookback",
                ));
            }
            let required_index = period.saturating_add(baseline).saturating_sub(1);
            if index < required_index {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: required_index + 1,
                    available: index + 1,
                });
            }
            let rolling_return_volatility = |end: usize| -> f64 {
                let first = end + 1 - period;
                (first..=end)
                    .map(|bar| (candles[bar].close / candles[bar - 1].close - 1.0).abs())
                    .sum::<f64>()
                    / period as f64
            };
            let recent = rolling_return_volatility(index);
            let baseline_start = index + 1 - baseline;
            let baseline_mean = (baseline_start..=index)
                .map(rolling_return_volatility)
                .sum::<f64>()
                / baseline as f64;
            let ratio = recent / baseline_mean.max(1e-15);
            return Ok(match component.component {
                StrategyComponent::ReturnVolatilityExpansion => {
                    let threshold = number_parameter(&component.parameters, "ratio_threshold")?;
                    if !threshold.is_finite() || threshold <= 0.0 {
                        return Err(ConfiguredEvaluationError::InvalidParameter(
                            "ratio_threshold",
                        ));
                    }
                    ratio > threshold
                }
                StrategyComponent::ReturnVolatilityContraction => {
                    let threshold = number_parameter(&component.parameters, "ratio_threshold")?;
                    if !threshold.is_finite() || threshold <= 0.0 {
                        return Err(ConfiguredEvaluationError::InvalidParameter(
                            "ratio_threshold",
                        ));
                    }
                    ratio < threshold
                }
                StrategyComponent::ReturnVolatilityBand => {
                    let minimum = number_parameter(&component.parameters, "minimum_ratio")?;
                    let maximum = number_parameter(&component.parameters, "maximum_ratio")?;
                    if !minimum.is_finite()
                        || !maximum.is_finite()
                        || minimum < 0.0
                        || minimum >= maximum
                    {
                        return Err(ConfiguredEvaluationError::InvalidParameter("minimum_ratio"));
                    }
                    ratio >= minimum && ratio <= maximum
                }
                _ => unreachable!("matched return-volatility component family"),
            });
        }
        StrategyComponent::VolatilityExpansion | StrategyComponent::VolatilityContraction => {
            let period = lookback()?;
            if index + 1 < period * 2 {
                return Err(ConfiguredEvaluationError::InsufficientWarmup {
                    required: period * 2,
                    available: index + 1,
                });
            }
            let recent = mean_true_range(candles, index + 1 - period, index + 1)?;
            let baseline = mean_true_range(candles, index + 1 - period * 2, index + 1 - period)?;
            let ratio = recent / baseline;
            let threshold = number_parameter(&component.parameters, "ratio_threshold")?;
            return Ok(
                if component.component == StrategyComponent::VolatilityExpansion {
                    ratio >= threshold
                } else {
                    ratio <= 1.0 / threshold
                },
            );
        }
        unsupported => return Err(ConfiguredEvaluationError::UnsupportedComponent(unsupported)),
    };
    let threshold_bps = component
        .parameters
        .get("threshold_bps")
        .and_then(|value| match value {
            ComponentParameter::Number(value) => Some(*value / 10_000.0),
            _ => None,
        })
        .unwrap_or(0.0);
    Ok(match component.predicate {
        ComponentPredicate::PriceAbove => current_close > value,
        ComponentPredicate::PriceBelow => current_close < value,
        ComponentPredicate::CrossAbove => {
            previous_close.is_some_and(|previous| previous <= previous_value.unwrap_or(value))
                && current_close > value
        }
        ComponentPredicate::CrossBelow => {
            previous_close.is_some_and(|previous| previous >= previous_value.unwrap_or(value))
                && current_close < value
        }
        ComponentPredicate::Rising => previous_value.is_some_and(|previous| value > previous),
        ComponentPredicate::Falling => previous_value.is_some_and(|previous| value < previous),
        ComponentPredicate::Positive => value > threshold_bps,
        ComponentPredicate::Negative => value < -threshold_bps,
        ComponentPredicate::Oversold => {
            value <= number_parameter(&component.parameters, "oversold")?
        }
        ComponentPredicate::Overbought => {
            value >= number_parameter(&component.parameters, "overbought")?
        }
        ComponentPredicate::WithinBand => {
            value >= number_parameter(&component.parameters, "minimum_bps")?
                && value <= number_parameter(&component.parameters, "maximum_bps")?
        }
        ComponentPredicate::BullTrend => current_close > value,
        ComponentPredicate::BearTrend => current_close < value,
        _ => {
            return Err(ConfiguredEvaluationError::UnsupportedComponent(
                component.component,
            ));
        }
    })
}

fn integer_parameter(
    parameters: &BTreeMap<String, ComponentParameter>,
    key: &'static str,
) -> Result<i64, ConfiguredEvaluationError> {
    match parameters.get(key) {
        Some(ComponentParameter::Integer(value)) if *value > 0 => Ok(*value),
        Some(_) => Err(ConfiguredEvaluationError::InvalidParameter(key)),
        None => Err(ConfiguredEvaluationError::MissingParameter(key)),
    }
}

fn number_parameter(
    parameters: &BTreeMap<String, ComponentParameter>,
    key: &'static str,
) -> Result<f64, ConfiguredEvaluationError> {
    match parameters.get(key) {
        Some(ComponentParameter::Number(value)) if value.is_finite() => Ok(*value),
        Some(_) => Err(ConfiguredEvaluationError::InvalidParameter(key)),
        None => Err(ConfiguredEvaluationError::MissingParameter(key)),
    }
}

fn sma(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if period == 0 || index + 1 < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period,
            available: index + 1,
        });
    }
    Ok(candles[index + 1 - period..=index]
        .iter()
        .map(|candle| candle.close)
        .sum::<f64>()
        / period as f64)
}

fn ema(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if period == 0 || index + 1 < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period,
            available: index + 1,
        });
    }
    let mut value = candles[index + 1 - period..=index]
        .iter()
        .map(|candle| candle.close)
        .sum::<f64>()
        / period as f64;
    let alpha = 2.0 / (period as f64 + 1.0);
    for candle in candles.iter().take(index + 1).skip(index + 1 - period + 1) {
        value += alpha * (candle.close - value);
    }
    Ok(value)
}

fn rsi(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if period == 0 || index < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period + 1,
            available: index + 1,
        });
    }
    let mut gains = 0.0;
    let mut losses = 0.0;
    for pair in candles[index - period..=index].windows(2) {
        let change = pair[1].close - pair[0].close;
        if change > 0.0 {
            gains += change;
        } else {
            losses -= change;
        }
    }
    if losses == 0.0 {
        return Ok(100.0);
    }
    Ok(100.0 - 100.0 / (1.0 + gains / losses))
}

fn high_low(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<(f64, f64), ConfiguredEvaluationError> {
    if period == 0 || index + 1 < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period,
            available: index + 1,
        });
    }
    let window = &candles[index + 1 - period..=index];
    Ok((
        window
            .iter()
            .map(|candle| candle.high)
            .fold(f64::NEG_INFINITY, f64::max),
        window
            .iter()
            .map(|candle| candle.low)
            .fold(f64::INFINITY, f64::min),
    ))
}

fn efficiency_ratio(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if period == 0 || index < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period + 1,
            available: index + 1,
        });
    }
    let net = (candles[index].close - candles[index - period].close).abs();
    let path = candles[index - period..=index]
        .windows(2)
        .map(|pair| (pair[1].close - pair[0].close).abs())
        .sum::<f64>();
    Ok(if path == 0.0 { 0.0 } else { net / path })
}

fn true_range(candles: &[ConfiguredCandle], index: usize) -> f64 {
    let candle = &candles[index];
    let previous_close = index
        .checked_sub(1)
        .map(|previous| candles[previous].close)
        .unwrap_or(candle.close);
    (candle.high - candle.low)
        .max((candle.high - previous_close).abs())
        .max((candle.low - previous_close).abs())
}

fn mean_true_range(
    candles: &[ConfiguredCandle],
    start: usize,
    end: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if start >= end || end > candles.len() {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: end,
            available: candles.len(),
        });
    }
    Ok((start..end)
        .map(|index| true_range(candles, index))
        .sum::<f64>()
        / (end - start) as f64)
}

fn atr(
    candles: &[ConfiguredCandle],
    index: usize,
    period: usize,
) -> Result<f64, ConfiguredEvaluationError> {
    if index + 1 < period {
        return Err(ConfiguredEvaluationError::InsufficientWarmup {
            required: period,
            available: index + 1,
        });
    }
    mean_true_range(candles, index + 1 - period, index + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        CandidateRiskSettings, CandidateSource, ComponentConfiguration, ExitPolicy, ExitRule,
        MarketDefinition, ResearchProvenance, STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming,
    };

    fn candle(index: u64, open: f64, high: f64, low: f64, close: f64) -> ConfiguredCandle {
        candle_with_duration(index, 60_000, open, high, low, close)
    }

    fn candle_with_duration(
        index: u64,
        duration_ms: u64,
        open: f64,
        high: f64,
        low: f64,
        close: f64,
    ) -> ConfiguredCandle {
        ConfiguredCandle {
            open_time_ms: index * duration_ms,
            close_time_ms: (index + 1) * duration_ms,
            open,
            high,
            low,
            close,
            volume: 1.0,
        }
    }

    #[test]
    fn one_bar_return_acceleration_matches_consecutive_source_return_changes() {
        let component = |predicate| ComponentConfiguration {
            component: StrategyComponent::OneBarReturnAcceleration,
            version: 1,
            predicate,
            parameters: BTreeMap::new(),
            direction: None,
        };
        let accelerating = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 101.0, 101.0, 101.0, 101.0),
            candle(2, 103.0, 103.0, 103.0, 103.0),
        ];
        let decelerating = vec![
            candle(0, 100.0, 100.0, 100.0, 100.0),
            candle(1, 102.0, 102.0, 102.0, 102.0),
            candle(2, 103.0, 103.0, 103.0, 103.0),
        ];

        assert!(
            evaluate_component(&component(ComponentPredicate::Positive), &accelerating, 2).unwrap()
        );
        assert!(
            evaluate_component(&component(ComponentPredicate::Negative), &decelerating, 2).unwrap()
        );
        assert!(matches!(
            evaluate_component(
                &component(ComponentPredicate::Positive),
                &accelerating[..2],
                1
            ),
            Err(ConfiguredEvaluationError::InsufficientWarmup { required: 3, .. })
        ));
    }

    #[test]
    fn synchronized_universe_gate_counts_only_warmed_assets_at_exact_close_and_requires_btc() {
        let make_gate = |require_btc| {
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::SynchronizedUniverseEligibility,
                version: 1,
                predicate: ComponentPredicate::Eligible,
                parameters: BTreeMap::from([
                    ("minimum_symbols".into(), ComponentParameter::Integer(5)),
                    ("warmup_bars".into(), ComponentParameter::Integer(3)),
                    (
                        "require_btc".into(),
                        ComponentParameter::Boolean(require_btc),
                    ),
                ]),
                direction: None,
            })
        };
        let symbols = [
            "LINKUSDT", "BTCUSDT", "ETHUSDT", "ADAUSDT", "SOLUSDT", "XRPUSDT",
        ]
        .map(str::to_owned);
        let candles = vec![
            candle(0, 10.0, 10.0, 10.0, 10.0),
            candle(1, 10.0, 10.0, 10.0, 10.0),
            candle(2, 10.0, 10.0, 10.0, 10.0),
        ];
        let mut data = CandidateMarketData::default();
        for symbol in symbols.iter().filter(|symbol| symbol.as_str() != "BTCUSDT") {
            data.insert(symbol.clone(), "1m", candles.clone());
        }
        // BTC is present but stale by one completed candle. Five other assets
        // are warmed and exactly aligned, which passes only when BTC is not a
        // separately required reference.
        data.insert("BTCUSDT", "1m", candles[..2].to_vec());
        let universe = symbols.to_vec();

        assert!(
            evaluate_expression(
                &make_gate(false),
                &candles,
                2,
                &data,
                "LINKUSDT",
                "1m",
                &universe,
            )
            .unwrap()
        );
        assert!(
            !evaluate_expression(
                &make_gate(true),
                &candles,
                2,
                &data,
                "LINKUSDT",
                "1m",
                &universe,
            )
            .unwrap()
        );
    }

    fn base_configuration(
        entry: ConditionExpression,
        exits: Vec<ExitRule>,
    ) -> StrategyConfiguration {
        StrategyConfiguration {
            schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
            candidate_id: "configured-test".into(),
            configuration_version: 1,
            parent: None,
            source: CandidateSource::Manual,
            signal_timing: SignalTiming::CompletedCandle,
            market: MarketDefinition {
                symbols: vec!["BTC-USDT".into()],
                universe: None,
                signal_timeframe: "1m".into(),
                direction: TradeDirection::Long,
                reference_markets: vec![],
                minimum_warmup_bars: 1,
            },
            entry,
            regime: None,
            exits: ExitPolicy {
                ordered_rules: exits,
                signal_invalidation_condition: None,
                simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
            },
            risk: CandidateRiskSettings {
                allocation_fraction: 0.01,
                maximum_position_notional_usd: 100.0,
                maximum_stop_risk_usd: 1.0,
            },
            provenance: None,
        }
    }

    fn sma_entry(lookback: i64) -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::Sma,
            version: 1,
            predicate: ComponentPredicate::PriceAbove,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(lookback)),
                (
                    "price_field".into(),
                    ComponentParameter::Text("close".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    #[test]
    fn mr004_range_reversal_source_predicate_composes_on_completed_candle() {
        // Source rule: multitimeframe_research.py::signals defines
        // range_reversal_proxy as (close - prior-20 low) / (prior-20 high -
        // prior-20 low) < 0.15 and close > open for long. This is a
        // The separate source gate is a rolling-mean absolute-return
        // volatility ratio (20-bar numerator / 100-bar rolling baseline), not
        // the generic ATR-expansion component. This remains a local
        // source-predicate contract check, not source-event or portfolio parity.
        let range_reversal = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::RangeReversal,
            version: 1,
            predicate: ComponentPredicate::Bullish,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("range_fraction".into(), ComponentParameter::Number(0.15)),
            ]
            .into_iter()
            .collect(),
            direction: Some(TradeDirection::Long),
        });
        let return_volatility = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::ReturnVolatilityExpansion,
            version: 1,
            predicate: ComponentPredicate::Expansion,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("baseline_lookback".into(), ComponentParameter::Integer(100)),
                ("ratio_threshold".into(), ComponentParameter::Number(1.25)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        });
        let mut config = base_configuration(
            ConditionExpression::All(vec![range_reversal, return_volatility]),
            vec![],
        );
        config.candidate_id = "MR004".into();
        config.source = CandidateSource::QeprFrozen;
        config.market.symbols = vec!["AVAXUSDT".into()];
        config.market.signal_timeframe = "2h".into();
        config.market.minimum_warmup_bars = 120;
        config.provenance = Some(ResearchProvenance {
            reference:
                "MR004 source predicate composition; local event only; no portfolio admission"
                    .into(),
            artifact_hashes: BTreeMap::from([
                (
                    "market_regime_research.py".into(),
                    "baa4254940a6ef62fd562585799546cb40e6cafc4275e780fcbad580c35cdc42".into(),
                ),
                (
                    "multitimeframe_research.py".into(),
                    "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4".into(),
                ),
            ]),
        });

        let mut bars = (0..119)
            .map(|index| candle_with_duration(index, 7_200_000, 100.0, 110.0, 90.0, 100.0))
            .collect::<Vec<_>>();
        bars.push(candle_with_duration(
            119, 7_200_000, 91.0, 110.0, 90.0, 92.0,
        ));
        let mut data = CandidateMarketData::default();
        data.insert("AVAXUSDT", "2h", bars);
        let decision_close = 120 * 7_200_000;

        assert!(matches!(
            evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_close - 1),
            Err(ConfiguredEvaluationError::InsufficientWarmup {
                required: 120,
                available: 119
            })
        ));
        let evaluated = evaluate_candidate_entry(&config, "AVAXUSDT", &data, decision_close)
            .expect("completed source-rule candle evaluates");
        assert!(evaluated.eligible);
        assert_eq!(evaluated.signal_close_time_ms, decision_close);
    }

    #[test]
    fn return_volatility_contraction_uses_the_source_ratio_not_atr() {
        let component = ComponentConfiguration {
            component: StrategyComponent::ReturnVolatilityContraction,
            version: 1,
            predicate: ComponentPredicate::Contraction,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("baseline_lookback".into(), ComponentParameter::Integer(100)),
                ("ratio_threshold".into(), ComponentParameter::Number(0.75)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        };
        let mut config = base_configuration(ConditionExpression::Component(component), vec![]);
        config.market.minimum_warmup_bars = 120;
        let bars = (0..120)
            .map(|index| candle_with_duration(index, 60_000, 100.0, 110.0, 90.0, 100.0))
            .collect::<Vec<_>>();
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", bars);

        let result = evaluate_candidate_entry(&config, "BTC-USDT", &data, 120 * 60_000)
            .expect("source-defined rolling-return contraction evaluates");
        assert!(
            result.eligible,
            "zero rolling return volatility is below the 0.75 ratio gate"
        );
    }

    #[test]
    fn return_volatility_normal_band_is_inclusive_at_source_thresholds() {
        let component = ComponentConfiguration {
            component: StrategyComponent::ReturnVolatilityBand,
            version: 1,
            predicate: ComponentPredicate::WithinBand,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("baseline_lookback".into(), ComponentParameter::Integer(100)),
                ("minimum_ratio".into(), ComponentParameter::Number(0.75)),
                ("maximum_ratio".into(), ComponentParameter::Number(1.25)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        };
        let mut config = base_configuration(ConditionExpression::Component(component), vec![]);
        config.market.minimum_warmup_bars = 120;
        let bars = (0_i32..120)
            .map(|index| {
                let close = 100.0 * 1.01_f64.powi(index);
                candle_with_duration(
                    index as u64,
                    60_000,
                    close / 1.01,
                    close * 1.01,
                    close * 0.99,
                    close,
                )
            })
            .collect::<Vec<_>>();
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", bars);

        let result = evaluate_candidate_entry(&config, "BTC-USDT", &data, 120 * 60_000)
            .expect("source-defined normal volatility band evaluates");
        assert!(
            result.eligible,
            "stable return volatility has a ratio near one"
        );
    }

    #[test]
    fn vwap_deviation_and_candle_direction_compose_source_entry_rules() {
        let vwap = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::VwapDeviation,
            version: 1,
            predicate: ComponentPredicate::PriceBelow,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("threshold_bps".into(), ComponentParameter::Number(50.0)),
            ]
            .into_iter()
            .collect(),
            direction: Some(TradeDirection::Long),
        });
        let direction = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::CandleDirection,
            version: 1,
            predicate: ComponentPredicate::Bullish,
            parameters: BTreeMap::new(),
            direction: Some(TradeDirection::Long),
        });
        let config = base_configuration(ConditionExpression::All(vec![vwap, direction]), vec![]);
        let mut bars = (0..19)
            .map(|index| candle_with_duration(index, 60_000, 100.0, 100.0, 100.0, 100.0))
            .collect::<Vec<_>>();
        bars.push(candle_with_duration(19, 60_000, 99.0, 100.0, 98.0, 99.45));
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", bars);

        let result = evaluate_candidate_entry(&config, "BTC-USDT", &data, 20 * 60_000)
            .expect("completed VWAP and candle direction conditions evaluate");
        assert!(result.eligible);
    }

    fn sma_crossover(predicate: ComponentPredicate) -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::SmaCrossover,
            version: 1,
            predicate,
            parameters: [
                ("fast_lookback".into(), ComponentParameter::Integer(2)),
                ("slow_lookback".into(), ComponentParameter::Integer(3)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn candle_absorption(predicate: ComponentPredicate) -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::CandleAbsorption,
            version: 1,
            predicate,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(20)),
                ("minimum_ratio".into(), ComponentParameter::Number(2.0)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn relative_strength_ranking(
        predicate: ComponentPredicate,
        top_n: i64,
        lookback: i64,
    ) -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::RelativeStrengthRanking,
            version: 1,
            predicate,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(lookback)),
                ("top_n".into(), ComponentParameter::Integer(top_n)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn reference_sma_regime() -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::Sma,
            version: 1,
            predicate: ComponentPredicate::PriceAbove,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(2)),
                (
                    "price_field".into(),
                    ComponentParameter::Text("close".into()),
                ),
                (
                    "reference_symbol".into(),
                    ComponentParameter::Text("BTC-USDT".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn btc_trend_regime() -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::BtcTrend,
            version: 1,
            predicate: ComponentPredicate::BullTrend,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(2)),
                (
                    "reference_symbol".into(),
                    ComponentParameter::Text("BTC-USDT".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn reference_market_configuration() -> StrategyConfiguration {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.market.symbols = vec!["ETH-USDT".into()];
        configuration.market.reference_markets = vec!["BTC-USDT".into()];
        configuration.regime = Some(reference_sma_regime());
        configuration
    }

    fn reference_market_data(reference_closes: &[f64]) -> CandidateMarketData {
        let mut data = CandidateMarketData::default();
        data.insert(
            "ETH-USDT",
            "1m",
            vec![
                candle(0, 10.0, 10.1, 9.9, 10.0),
                candle(1, 11.0, 11.1, 10.9, 11.0),
            ],
        );
        data.insert(
            "BTC-USDT",
            "1m",
            reference_closes
                .iter()
                .enumerate()
                .map(|(index, close)| {
                    candle(index as u64, *close, close + 0.1, close - 0.1, *close)
                })
                .collect(),
        );
        data
    }

    fn higher_timeframe_regime(timeframe: &str) -> ConditionExpression {
        ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::HigherTimeframeTrend,
            version: 1,
            predicate: ComponentPredicate::BullTrend,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(2)),
                (
                    "timeframe".into(),
                    ComponentParameter::Text(timeframe.to_owned()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        })
    }

    fn four_hour_candle(index: u64, close: f64) -> ConfiguredCandle {
        candle_with_duration(index, 14_400_000, close, close + 1.0, close - 1.0, close)
    }

    #[test]
    fn higher_timeframe_trend_uses_completed_same_symbol_bars_without_lookahead() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.market.signal_timeframe = "1h".into();
        configuration.regime = Some(higher_timeframe_regime("4h"));

        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1h",
            (0..8)
                .map(|index| {
                    let close = 100.0 + index as f64;
                    candle_with_duration(index, 3_600_000, close, close + 1.0, close - 1.0, close)
                })
                .collect(),
        );
        data.insert(
            "BTC-USDT",
            "4h",
            vec![
                four_hour_candle(0, 100.0),
                four_hour_candle(1, 110.0),
                four_hour_candle(2, 90.0), // future reversal must be ignored
            ],
        );

        let evaluated = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 28_800_000)
            .expect("primary and higher-timeframe series are available");
        assert!(evaluated.entry_conditions_met);
        assert!(evaluated.regime_conditions_met);
        assert_eq!(evaluated.signal_close_time_ms, 28_800_000);
        assert_eq!(evaluated.predicate_evidence.len(), 2);
        assert_eq!(evaluated.predicate_evidence[0].outcome, "pass");
        assert_eq!(evaluated.predicate_evidence[0].observed_value, Some(true));
        assert_eq!(evaluated.predicate_evidence[0].parameters["lookback"], ComponentParameter::Integer(2));
        assert_eq!(
            evaluated.predicate_evidence[1].predicate_id,
            "regime:root:higher_timeframe_trend:bull_trend"
        );
    }

    #[test]
    fn higher_timeframe_trend_rejects_stale_or_non_higher_series() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.market.signal_timeframe = "1h".into();
        configuration.regime = Some(higher_timeframe_regime("4h"));

        let mut stale = CandidateMarketData::default();
        stale.insert(
            "BTC-USDT",
            "1h",
            (0..12)
                .map(|index| {
                    let close = 100.0 + index as f64;
                    candle_with_duration(index, 3_600_000, close, close + 1.0, close - 1.0, close)
                })
                .collect(),
        );
        stale.insert("BTC-USDT", "4h", vec![four_hour_candle(0, 100.0)]);
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "BTC-USDT", &stale, 43_200_000),
            Err(ConfiguredEvaluationError::HigherTimeframeNotFresh {
                timeframe,
                target_close_time_ms: 43_200_000,
                actual_close_time_ms: Some(14_400_000),
            }) if timeframe == "4h"
        ));

        if let Some(ConditionExpression::Component(component)) = &mut configuration.regime {
            component
                .parameters
                .insert("timeframe".into(), ComponentParameter::Text("30m".into()));
        }
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "BTC-USDT", &stale, 43_200_000),
            Err(ConfiguredEvaluationError::InvalidParameter("timeframe"))
        ));
    }

    #[test]
    fn higher_timeframe_trend_rejects_gaps_inside_its_lookback() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.market.signal_timeframe = "1h".into();
        configuration.regime = Some(higher_timeframe_regime("4h"));

        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1h",
            (0..12)
                .map(|index| {
                    let close = 100.0 + index as f64;
                    candle_with_duration(index, 3_600_000, close, close + 1.0, close - 1.0, close)
                })
                .collect(),
        );
        // The latest bar is fresh and the moving average has two observed
        // rows, but the source interval contains a missing 4h bar.
        data.insert(
            "BTC-USDT",
            "4h",
            vec![four_hour_candle(0, 100.0), four_hour_candle(2, 110.0)],
        );
        let evaluated = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 43_200_000)
            .expect("a source gap disables the gate without corrupting the evaluation");
        assert!(evaluated.entry_conditions_met);
        assert!(!evaluated.regime_conditions_met);
        assert!(!evaluated.eligible);
    }

    #[test]
    fn sma_crossover_emits_only_completed_fast_slow_transitions() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.regime = Some(sma_crossover(ComponentPredicate::CrossAbove));
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            [3.0, 2.0, 1.0, 2.0, 3.0, 4.0]
                .into_iter()
                .enumerate()
                .map(|(index, close)| candle(index as u64, close, close + 0.1, close - 0.1, close))
                .collect(),
        );

        let crossing = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 300_000)
            .expect("completed fast/slow crossover evaluates");
        assert!(crossing.entry_conditions_met);
        assert!(crossing.regime_conditions_met);
        assert_eq!(crossing.signal_close_time_ms, 300_000);

        let after_cross = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 360_000)
            .expect("later candle evaluates");
        assert!(!after_cross.regime_conditions_met);

        configuration.regime = Some(sma_crossover(ComponentPredicate::CrossBelow));
        data.insert(
            "BTC-USDT",
            "1m",
            [1.0, 2.0, 3.0, 2.0, 1.0, 0.0]
                .into_iter()
                .enumerate()
                .map(|(index, close)| {
                    candle(
                        index as u64,
                        close + 2.0,
                        close + 2.1,
                        close + 1.9,
                        close + 2.0,
                    )
                })
                .collect(),
        );
        let falling = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 300_000)
            .expect("completed falling crossover evaluates");
        assert!(falling.regime_conditions_met);
    }

    #[test]
    fn candle_absorption_uses_completed_ohlcv_and_emits_one_transition() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.regime = Some(candle_absorption(ComponentPredicate::Bullish));
        let mut data = CandidateMarketData::default();
        let mut candles = (0..19)
            .map(|index| candle_with_duration(index, 60_000, 100.0, 101.0, 99.0, 100.1))
            .collect::<Vec<_>>();
        candles.push(candle_with_duration(19, 60_000, 100.0, 101.0, 99.0, 100.1));
        candles[19].volume = 30.0;
        candles.push(candle_with_duration(20, 60_000, 100.0, 101.0, 99.0, 100.1));
        candles[20].volume = 30.0;
        data.insert("BTC-USDT", "1m", candles);

        let first = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 1_200_000)
            .expect("first completed absorption proxy candle evaluates");
        assert!(first.regime_conditions_met);
        assert_eq!(first.signal_close_time_ms, 1_200_000);

        let sustained = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 1_260_000)
            .expect("following completed candle evaluates");
        assert!(!sustained.regime_conditions_met);

        configuration.regime = Some(candle_absorption(ComponentPredicate::Bearish));
        let mut bearish = data.clone();
        let bearish_bars = bearish
            .series
            .get_mut(&MarketSeriesKey {
                symbol: "BTC-USDT".into(),
                timeframe: "1m".into(),
            })
            .unwrap();
        bearish_bars[20].close = 99.9;
        let short_proxy = evaluate_candidate_entry(&configuration, "BTC-USDT", &bearish, 1_260_000)
            .expect("bearish completed absorption proxy evaluates");
        assert!(short_proxy.regime_conditions_met);
    }

    #[test]
    fn relative_strength_ranking_requires_aligned_universe_and_uses_configured_tie_order() {
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.market.symbols =
            vec!["BTC-USDT".into(), "ETH-USDT".into(), "ADA-USDT".into()];
        configuration.regime = Some(relative_strength_ranking(ComponentPredicate::TopRank, 1, 2));

        let mut data = CandidateMarketData::default();
        let add_series = |data: &mut CandidateMarketData, symbol: &str, closes: [f64; 3]| {
            data.insert(
                symbol,
                "1m",
                closes
                    .into_iter()
                    .enumerate()
                    .map(|(index, close)| {
                        candle(index as u64, close, close + 0.1, close - 0.1, close)
                    })
                    .collect(),
            );
        };
        add_series(&mut data, "BTC-USDT", [100.0, 110.0, 120.0]);
        add_series(&mut data, "ETH-USDT", [100.0, 110.0, 115.0]);
        add_series(&mut data, "ADA-USDT", [100.0, 100.0, 90.0]);
        // Future data would reverse the rank but must not influence the 3rd
        // completed bar at 180,000ms.
        data.series
            .get_mut(&MarketSeriesKey {
                symbol: "BTC-USDT".into(),
                timeframe: "1m".into(),
            })
            .unwrap()
            .push(candle(3, 90.0, 90.1, 89.9, 90.0));

        let bitcoin = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 180_000)
            .expect("aligned universe ranks at the completed close");
        assert!(bitcoin.regime_conditions_met);
        let ethereum = evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 180_000)
            .expect("same universe ranks identically for other primary symbols");
        assert!(!ethereum.regime_conditions_met);

        configuration.market.symbols =
            vec!["ETH-USDT".into(), "BTC-USDT".into(), "ADA-USDT".into()];
        add_series(&mut data, "BTC-USDT", [100.0, 110.0, 115.0]);
        add_series(&mut data, "ETH-USDT", [100.0, 110.0, 115.0]);
        let tied_bitcoin = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 180_000)
            .expect("ties resolve with configured universe order");
        let tied_ethereum = evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 180_000)
            .expect("tied symbol is evaluated identically");
        assert!(!tied_bitcoin.regime_conditions_met);
        assert!(tied_ethereum.regime_conditions_met);

        let mut source_tie_configuration = configuration.clone();
        source_tie_configuration.regime =
            Some(ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::RelativeStrengthRanking,
                version: 1,
                predicate: ComponentPredicate::FewerThanOutperformers,
                parameters: [
                    ("lookback".into(), ComponentParameter::Integer(2)),
                    ("top_n".into(), ComponentParameter::Integer(2)),
                ]
                .into_iter()
                .collect(),
                direction: None,
            }));
        assert!(
            evaluate_candidate_entry(&source_tie_configuration, "BTC-USDT", &data, 180_000,)
                .unwrap()
                .regime_conditions_met,
            "research rank counts strictly greater scores; ties share rank"
        );
        assert!(
            evaluate_candidate_entry(&source_tie_configuration, "ETH-USDT", &data, 180_000,)
                .unwrap()
                .regime_conditions_met
        );

        add_series(&mut data, "ADA-USDT", [100.0, 100.0, 90.0]);
        let ada = data
            .series
            .get_mut(&MarketSeriesKey {
                symbol: "ADA-USDT".into(),
                timeframe: "1m".into(),
            })
            .unwrap();
        ada.pop();
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 180_000),
            Err(ConfiguredEvaluationError::CrossSectionalMarketNotAligned {
                symbol,
                target_close_time_ms: 180_000,
                actual_close_time_ms: Some(120_000),
            }) if symbol == "ADA-USDT"
        ));
    }

    #[test]
    fn day010_rule_composes_relative_top_three_asset_and_btc_trends() {
        const SOURCE_UNIVERSE: [&str; 16] = [
            "BTCUSDT", "ETHUSDT", "BNBUSDT", "XRPUSDT", "ADAUSDT", "SOLUSDT", "DOGEUSDT",
            "LTCUSDT", "TRXUSDT", "LINKUSDT", "BCHUSDT", "XLMUSDT", "ETCUSDT", "FILUSDT",
            "AVAXUSDT", "DOTUSDT",
        ];
        let mut configuration = base_configuration(sma_entry(2), vec![]);
        configuration.candidate_id = "DAY010".into();
        configuration.market.symbols = SOURCE_UNIVERSE
            .iter()
            .map(|symbol| (*symbol).into())
            .collect();
        configuration.market.reference_markets = vec!["BTCUSDT".into()];
        configuration.market.signal_timeframe = "1d".into();
        configuration.market.minimum_warmup_bars = 201;
        let asset_trend = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::AssetTrend,
            version: 1,
            predicate: ComponentPredicate::BullTrend,
            parameters: [("lookback".into(), ComponentParameter::Integer(200))]
                .into_iter()
                .collect(),
            direction: None,
        });
        let btc_trend = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::BtcTrend,
            version: 1,
            predicate: ComponentPredicate::BullTrend,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(200)),
                (
                    "reference_symbol".into(),
                    ComponentParameter::Text("BTCUSDT".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        });
        configuration.entry = ConditionExpression::All(vec![
            relative_strength_ranking(ComponentPredicate::TopRank, 3, 90),
            asset_trend,
            btc_trend,
        ]);

        let mut data = CandidateMarketData::default();
        for (universe_rank, symbol) in SOURCE_UNIVERSE.iter().enumerate() {
            let candles = (0..201)
                .map(|index| {
                    let close = 100.0 + (universe_rank as f64 + 1.0) * index as f64 * 0.01;
                    candle_with_duration(index, 86_400_000, close, close + 0.1, close - 0.1, close)
                })
                .collect();
            data.insert(*symbol, "1d", candles);
        }
        let dot = evaluate_candidate_entry(&configuration, "DOTUSDT", &data, 201 * 86_400_000)
            .expect("source universe and BTC reference are synchronized");
        assert!(
            dot.eligible,
            "top-three symbol passes composed source gates"
        );
        assert_eq!(dot.identity.candidate_id, "DAY010");

        let btc = evaluate_candidate_entry(&configuration, "BTCUSDT", &data, 201 * 86_400_000)
            .expect("BTC can apply its own BTC trend gate without cross-reference error");
        assert!(
            !btc.eligible,
            "BTC is not in the top-three relative return set"
        );
    }

    #[test]
    fn reference_market_regime_requires_same_completed_close_and_never_looks_ahead() {
        let configuration = reference_market_configuration();
        // The third BTC bar closes later and would reverse its two-bar SMA
        // predicate. Evaluation at the ETH close must use only the aligned
        // first two completed BTC bars.
        let data = reference_market_data(&[100.0, 110.0, 90.0]);
        let evaluated =
            evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 180_000).unwrap();
        assert!(evaluated.entry_conditions_met);
        assert!(evaluated.regime_conditions_met);
        assert_eq!(evaluated.signal_close_time_ms, 120_000);

        let mut missing = CandidateMarketData::default();
        missing.insert(
            "ETH-USDT",
            "1m",
            vec![
                candle(0, 10.0, 10.1, 9.9, 10.0),
                candle(1, 11.0, 11.1, 10.9, 11.0),
            ],
        );
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "ETH-USDT", &missing, 120_000),
            Err(ConfiguredEvaluationError::MissingSeries { symbol, .. }) if symbol == "BTC-USDT"
        ));
    }

    #[test]
    fn btc_trend_component_uses_the_declared_reference_market() {
        let mut configuration = reference_market_configuration();
        configuration.regime = Some(btc_trend_regime());
        let data = reference_market_data(&[100.0, 110.0, 90.0]);
        let evaluated = evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 180_000)
            .expect("declared BTC reference is available and aligned");
        assert!(evaluated.regime_conditions_met);
        assert_eq!(evaluated.signal_close_time_ms, 120_000);
    }

    #[test]
    fn reference_market_regime_rejects_missing_stale_and_future_only_reference_bars() {
        let configuration = reference_market_configuration();
        let mut stale = CandidateMarketData::default();
        stale.insert(
            "ETH-USDT",
            "1m",
            vec![
                candle(0, 10.0, 10.1, 9.9, 10.0),
                candle(1, 11.0, 11.1, 10.9, 11.0),
            ],
        );
        stale.insert("BTC-USDT", "1m", vec![candle(0, 100.0, 101.0, 99.0, 100.0)]);
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "ETH-USDT", &stale, 120_000),
            Err(ConfiguredEvaluationError::ReferenceMarketNotAligned {
                symbol,
                target_close_time_ms: 120_000,
                actual_close_time_ms: Some(60_000),
            }) if symbol == "BTC-USDT"
        ));

        let mut future_only = CandidateMarketData::default();
        future_only.insert(
            "ETH-USDT",
            "1m",
            vec![
                candle(0, 10.0, 10.1, 9.9, 10.0),
                candle(1, 11.0, 11.1, 10.9, 11.0),
            ],
        );
        future_only.insert("BTC-USDT", "1m", vec![candle(2, 90.0, 90.1, 89.9, 90.0)]);
        assert!(matches!(
            evaluate_candidate_entry(&configuration, "ETH-USDT", &future_only, 120_000),
            Err(ConfiguredEvaluationError::ReferenceMarketNotAligned {
                symbol,
                target_close_time_ms: 120_000,
                actual_close_time_ms: None,
            }) if symbol == "BTC-USDT"
        ));
    }

    #[test]
    fn configured_entry_dispatches_relative_momentum_from_candidate_configuration() {
        let entry = ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::RelativeMomentum,
            version: 1,
            predicate: ComponentPredicate::Positive,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(1)),
                ("threshold_bps".into(), ComponentParameter::Number(100.0)),
            ]
            .into_iter()
            .collect(),
            direction: None,
        });
        let configuration = base_configuration(entry, vec![]);
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 100.0, 101.0, 99.0, 100.0),
                candle(1, 102.0, 103.0, 101.0, 102.0),
            ],
        );

        let evaluated = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 120_000)
            .expect("configuration dispatches to the relative-momentum evaluator");
        assert!(evaluated.entry_conditions_met);
        assert!(evaluated.regime_conditions_met);
    }

    #[test]
    fn entry_uses_configuration_and_ignores_partial_future_candle() {
        let configuration = base_configuration(sma_entry(3), vec![]);
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 1.0, 1.1, 0.9, 1.0),
                candle(1, 2.0, 2.1, 1.9, 2.0),
                candle(2, 3.0, 3.1, 2.9, 3.0),
                candle(3, 4.0, 4.1, 3.9, 4.0),
                candle(4, 5.0, 5.1, 4.9, 5.0),
            ],
        );

        let at_four = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 240_000)
            .expect("four completed bars are available");
        assert!(at_four.eligible);
        assert_eq!(at_four.signal_close_time_ms, 240_000);
        assert_eq!(at_four.identity.candidate_id, "configured-test");

        let at_three = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 180_000)
            .expect("future candle must be ignored");
        assert!(at_three.eligible);
        assert_eq!(at_three.signal_close_time_ms, 180_000);
    }

    #[test]
    fn composite_condition_and_regime_are_both_required() {
        let entry = ConditionExpression::All(vec![
            sma_entry(2),
            ConditionExpression::Not(Box::new(ConditionExpression::Component(
                ComponentConfiguration {
                    component: StrategyComponent::Sma,
                    version: 1,
                    predicate: ComponentPredicate::PriceBelow,
                    parameters: [
                        ("lookback".into(), ComponentParameter::Integer(3)),
                        (
                            "price_field".into(),
                            ComponentParameter::Text("close".into()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                    direction: None,
                },
            ))),
        ]);
        let mut configuration = base_configuration(entry, vec![]);
        configuration.regime = Some(ConditionExpression::Component(ComponentConfiguration {
            component: StrategyComponent::Sma,
            version: 1,
            predicate: ComponentPredicate::PriceAbove,
            parameters: [
                ("lookback".into(), ComponentParameter::Integer(4)),
                (
                    "price_field".into(),
                    ComponentParameter::Text("close".into()),
                ),
            ]
            .into_iter()
            .collect(),
            direction: None,
        }));
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 1.0, 1.1, 0.9, 1.0),
                candle(1, 2.0, 2.1, 1.9, 2.0),
                candle(2, 3.0, 3.1, 2.9, 3.0),
                candle(3, 4.0, 4.1, 3.9, 4.0),
                candle(4, 5.0, 5.1, 4.9, 5.0),
            ],
        );
        let result = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 300_000)
            .expect("valid entry and regime histories");
        assert!(result.entry_conditions_met);
        assert!(result.regime_conditions_met);
        assert!(result.eligible);
    }

    #[test]
    fn bracket_exit_uses_conservative_stop_when_one_bar_touches_both_levels() {
        let configuration = base_configuration(
            sma_entry(2),
            vec![ExitRule {
                component: ExitComponent::BracketStopLossTakeProfit,
                parameters: [
                    ("stop_loss_fraction".into(), ComponentParameter::Number(0.1)),
                    (
                        "take_profit_fraction".into(),
                        ComponentParameter::Number(0.1),
                    ),
                ]
                .into_iter()
                .collect(),
            }],
        );
        let identity = CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash().unwrap(),
        };
        let position = CandidatePositionSnapshot {
            identity,
            symbol: "BTC-USDT".into(),
            direction: TradeDirection::Long,
            entry_price: 100.0,
            entry_time_ms: 60_000,
            entry_atr: None,
            held_bars: 1,
        };
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 100.0, 101.0, 99.0, 100.0),
                candle(1, 100.0, 112.0, 88.0, 100.0),
            ],
        );
        let exit = evaluate_candidate_exit(&configuration, &data, &position, 120_000)
            .expect("exit rules evaluate")
            .expect("stop and target were touched");
        assert_eq!(exit.reason, "bracket_stop");
        assert_eq!(exit.trigger_price, 90.0);
        assert_eq!(exit.identity, position.identity);
    }

    #[test]
    fn source_atr_close_trailing_uses_prior_completed_close_not_intrabar_extreme() {
        let configuration = base_configuration(
            sma_entry(2),
            vec![ExitRule {
                component: ExitComponent::AtrCloseTrailingStop,
                parameters: [
                    ("atr_period".into(), ComponentParameter::Integer(14)),
                    ("multiplier".into(), ComponentParameter::Number(1.0)),
                ]
                .into_iter()
                .collect(),
            }],
        );
        let identity = CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash().unwrap(),
        };
        let position = CandidatePositionSnapshot {
            identity,
            symbol: "BTC-USDT".into(),
            direction: TradeDirection::Long,
            entry_price: 100.0,
            entry_time_ms: 120_000,
            entry_atr: Some(10.0),
            held_bars: 1,
        };
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 100.0, 101.0, 99.0, 100.0),
                candle(1, 100.0, 101.0, 99.0, 100.0),
                candle(2, 100.0, 130.0, 94.0, 110.0),
                candle(3, 100.0, 101.0, 99.0, 100.0),
            ],
        );

        let exit = evaluate_candidate_exit(&configuration, &data, &position, 240_000)
            .unwrap()
            .expect("prior completed close advanced the source trailing stop");

        assert_eq!(exit.trigger_price, 100.0);
        assert_eq!(exit.reason, "atr_stop");
    }

    #[test]
    fn source_atr_bracket_uses_frozen_entry_atr_and_gap_aware_target() {
        let configuration = base_configuration(
            sma_entry(2),
            vec![ExitRule {
                component: ExitComponent::AtrBracketStopTarget,
                parameters: [
                    ("atr_period".into(), ComponentParameter::Integer(14)),
                    ("stop_multiplier".into(), ComponentParameter::Number(1.0)),
                    ("reward_multiple".into(), ComponentParameter::Number(2.0)),
                ]
                .into_iter()
                .collect(),
            }],
        );
        let identity = CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash().unwrap(),
        };
        let position = CandidatePositionSnapshot {
            identity,
            symbol: "BTC-USDT".into(),
            direction: TradeDirection::Long,
            entry_price: 100.0,
            entry_time_ms: 120_000,
            entry_atr: Some(10.0),
            held_bars: 1,
        };
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 100.0, 101.0, 99.0, 100.0),
                candle(1, 100.0, 101.0, 99.0, 100.0),
                candle(2, 100.0, 121.0, 95.0, 115.0),
                candle(3, 121.0, 125.0, 119.0, 122.0),
            ],
        );

        let exit = evaluate_candidate_exit(&configuration, &data, &position, 240_000)
            .unwrap()
            .expect("reward target was crossed by a gap");

        assert_eq!(exit.trigger_price, 121.0);
        assert_eq!(exit.reason, "atr_bracket");
    }

    #[test]
    fn symbol_timeframe_and_indicator_lookback_are_configuration_only_changes() {
        let mut configuration = base_configuration(sma_entry(3), vec![]);
        let candles = vec![
            candle(0, 100.0, 101.0, 99.0, 100.0),
            candle(1, 1.0, 2.0, 0.5, 1.0),
            candle(2, 1.0, 2.0, 0.5, 1.0),
            candle(3, 2.0, 3.0, 1.5, 2.0),
        ];
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", candles.clone());
        let five_minute_candles = candles
            .iter()
            .enumerate()
            .map(|(index, candle)| {
                candle_with_duration(
                    index as u64,
                    300_000,
                    candle.open,
                    candle.high,
                    candle.low,
                    candle.close,
                )
            })
            .collect();
        data.insert("ETH-USDT", "5m", five_minute_candles);

        let original = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 240_000)
            .expect("original market is available");
        assert!(original.eligible);

        configuration.market.symbols = vec!["ETH-USDT".into()];
        configuration.market.signal_timeframe = "5m".into();
        let changed_market = evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 1_200_000)
            .expect("changed symbol and timeframe are data selection only");
        assert!(changed_market.eligible);
        assert_eq!(changed_market.symbol, "ETH-USDT");
        assert_eq!(changed_market.timeframe, "5m");

        if let ConditionExpression::Component(component) = &mut configuration.entry {
            component
                .parameters
                .insert("lookback".into(), ComponentParameter::Integer(4));
        }
        let changed_lookback =
            evaluate_candidate_entry(&configuration, "ETH-USDT", &data, 1_200_000)
                .expect("changed lookback is evaluated without code changes");
        assert!(!changed_lookback.eligible);
    }

    #[test]
    fn bracket_stop_and_target_parameters_change_exit_without_code_changes() {
        let rule = |stop: f64, target: f64| ExitRule {
            component: ExitComponent::BracketStopLossTakeProfit,
            parameters: [
                (
                    "stop_loss_fraction".into(),
                    ComponentParameter::Number(stop),
                ),
                (
                    "take_profit_fraction".into(),
                    ComponentParameter::Number(target),
                ),
            ]
            .into_iter()
            .collect(),
        };
        let configuration = base_configuration(sma_entry(2), vec![rule(0.05, 0.10)]);
        let identity = CandidateConfigurationIdentity {
            candidate_id: configuration.candidate_id.clone(),
            configuration_version: configuration.configuration_version,
            content_hash: configuration.content_hash().unwrap(),
        };
        let position = CandidatePositionSnapshot {
            identity,
            symbol: "BTC-USDT".into(),
            direction: TradeDirection::Long,
            entry_price: 100.0,
            entry_time_ms: 60_000,
            entry_atr: None,
            held_bars: 1,
        };
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 100.0, 101.0, 99.0, 100.0),
                candle(1, 100.0, 104.0, 94.0, 101.0),
            ],
        );
        let stop = evaluate_candidate_exit(&configuration, &data, &position, 120_000)
            .expect("valid stop policy")
            .expect("five percent stop was touched");
        assert_eq!(stop.reason, "bracket_stop");

        let mut changed = configuration;
        if let Some(rule) = changed.exits.ordered_rules.first_mut() {
            rule.parameters.insert(
                "stop_loss_fraction".into(),
                ComponentParameter::Number(0.10),
            );
            rule.parameters.insert(
                "take_profit_fraction".into(),
                ComponentParameter::Number(0.03),
            );
        }
        let changed_position = CandidatePositionSnapshot {
            identity: CandidateConfigurationIdentity {
                candidate_id: changed.candidate_id.clone(),
                configuration_version: changed.configuration_version,
                content_hash: changed.content_hash().unwrap(),
            },
            ..position
        };
        let target = evaluate_candidate_exit(&changed, &data, &changed_position, 120_000)
            .expect("valid target policy")
            .expect("three percent target was touched");
        assert_eq!(target.reason, "bracket_target");
    }

    #[test]
    fn source_defined_range_reversal_is_directional_and_configuration_driven() {
        let range_reversal = |predicate| {
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::RangeReversal,
                version: 1,
                predicate,
                parameters: [
                    ("lookback".into(), ComponentParameter::Integer(2)),
                    ("range_fraction".into(), ComponentParameter::Number(0.15)),
                ]
                .into_iter()
                .collect(),
                direction: None,
            })
        };
        let candles = vec![
            candle(0, 100.0, 110.0, 90.0, 100.0),
            candle(1, 100.0, 108.0, 92.0, 100.0),
            candle(2, 91.0, 95.0, 90.0, 92.0),
        ];
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", candles);

        let long = base_configuration(range_reversal(ComponentPredicate::Bullish), vec![]);
        assert!(
            evaluate_candidate_entry(&long, "BTC-USDT", &data, 180_000)
                .expect("long range reversal evaluates")
                .eligible
        );

        let mut short = base_configuration(range_reversal(ComponentPredicate::Bearish), vec![]);
        short.market.direction = TradeDirection::Short;
        assert!(
            !evaluate_candidate_entry(&short, "BTC-USDT", &data, 180_000)
                .expect("short range reversal evaluates")
                .eligible
        );
    }

    #[test]
    fn momentum_rsi_and_acceleration_families_evaluate_only_completed_candles() {
        let component = |kind, predicate, parameters| {
            ConditionExpression::Component(ComponentConfiguration {
                component: kind,
                version: 1,
                predicate,
                parameters,
                direction: None,
            })
        };
        let candles = vec![
            candle(0, 10.0, 11.0, 9.0, 10.0),
            candle(1, 11.0, 12.0, 10.0, 11.0),
            candle(2, 10.0, 11.0, 9.0, 10.0),
            candle(3, 12.0, 13.0, 11.0, 12.0),
            // Excluded until this bar closes.
            candle(4, 8.0, 9.0, 7.0, 8.0),
        ];
        let mut data = CandidateMarketData::default();
        data.insert("BTC-USDT", "1m", candles);

        let momentum = base_configuration(
            component(
                StrategyComponent::Momentum,
                ComponentPredicate::Positive,
                [("lookback".into(), ComponentParameter::Integer(2))]
                    .into_iter()
                    .collect(),
            ),
            vec![],
        );
        // The fourth candle is up 20% relative to two bars earlier; the
        // future fifth candle is not included in this decision.
        let momentum_result =
            evaluate_candidate_entry(&momentum, "BTC-USDT", &data, 240_000).unwrap();
        assert!(momentum_result.eligible);
        assert_eq!(momentum_result.signal_close_time_ms, 240_000);

        let rsi = base_configuration(
            component(
                StrategyComponent::Rsi,
                ComponentPredicate::Overbought,
                [
                    ("lookback".into(), ComponentParameter::Integer(2)),
                    ("overbought".into(), ComponentParameter::Number(60.0)),
                ]
                .into_iter()
                .collect(),
            ),
            vec![],
        );
        let rsi_result = evaluate_candidate_entry(&rsi, "BTC-USDT", &data, 240_000).unwrap();
        assert!(rsi_result.eligible);

        let acceleration = base_configuration(
            component(
                StrategyComponent::MomentumAcceleration,
                ComponentPredicate::Positive,
                [
                    ("fast_lookback".into(), ComponentParameter::Integer(1)),
                    ("slow_lookback".into(), ComponentParameter::Integer(2)),
                ]
                .into_iter()
                .collect(),
            ),
            vec![],
        );
        assert!(
            evaluate_candidate_entry(&acceleration, "BTC-USDT", &data, 240_000)
                .unwrap()
                .eligible
        );

        assert!(matches!(
            evaluate_candidate_entry(&momentum, "BTC-USDT", &data, 120_000),
            Err(ConfiguredEvaluationError::InsufficientWarmup { .. })
        ));
    }

    #[test]
    fn momentum_and_rsi_missing_authoritative_thresholds_fail_closed() {
        let rsi = base_configuration(
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Rsi,
                version: 1,
                predicate: ComponentPredicate::Overbought,
                parameters: [("lookback".into(), ComponentParameter::Integer(2))]
                    .into_iter()
                    .collect(),
                direction: None,
            }),
            vec![],
        );
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 10.0, 11.0, 9.0, 10.0),
                candle(1, 11.0, 12.0, 10.0, 11.0),
                candle(2, 12.0, 13.0, 11.0, 12.0),
            ],
        );
        assert_eq!(
            evaluate_candidate_entry(&rsi, "BTC-USDT", &data, 180_000),
            Err(ConfiguredEvaluationError::MissingParameter("overbought"))
        );
    }

    #[test]
    fn rising_edge_emits_only_on_completed_false_to_true_transition() {
        let mut configuration = base_configuration(
            ConditionExpression::RisingEdge(Box::new(ConditionExpression::Component(
                ComponentConfiguration {
                    component: StrategyComponent::CandleDirection,
                    version: 1,
                    predicate: ComponentPredicate::Bullish,
                    parameters: BTreeMap::new(),
                    direction: None,
                },
            ))),
            vec![],
        );
        configuration.market.signal_timeframe = "1m".into();
        let mut data = CandidateMarketData::default();
        data.insert(
            "BTC-USDT",
            "1m",
            vec![
                candle(0, 10.0, 10.2, 9.8, 9.9),
                candle(1, 9.9, 10.2, 9.8, 10.1),
                candle(2, 10.1, 10.3, 10.0, 10.2),
            ],
        );

        assert!(
            !evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 60_000)
                .unwrap()
                .entry_conditions_met
        );
        assert!(
            evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 120_000)
                .unwrap()
                .entry_conditions_met
        );
        assert!(
            !evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 180_000)
                .unwrap()
                .entry_conditions_met
        );
    }

    #[test]
    fn market_breadth_uses_only_aligned_warmed_sma200_symbols() {
        let mut configuration = base_configuration(
            ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::MarketBreadth,
                version: 1,
                predicate: ComponentPredicate::Bullish,
                parameters: [
                    ("minimum_assets".into(), ComponentParameter::Integer(5)),
                    ("threshold".into(), ComponentParameter::Number(0.7)),
                ]
                .into_iter()
                .collect(),
                direction: None,
            }),
            vec![],
        );
        configuration.market.signal_timeframe = "1m".into();
        configuration.market.symbols = vec![
            "BTC-USDT".into(),
            "ETH-USDT".into(),
            "ADA-USDT".into(),
            "SOL-USDT".into(),
            "XRP-USDT".into(),
        ];
        let mut data = CandidateMarketData::default();
        for (symbol_index, symbol) in configuration.market.symbols.iter().enumerate() {
            let rising = symbol_index < 4;
            data.insert(
                symbol,
                "1m",
                (0..201)
                    .map(|index| {
                        let close = if rising {
                            100.0 + index as f64
                        } else {
                            301.0 - index as f64
                        };
                        candle(index as u64, close, close + 0.1, close - 0.1, close)
                    })
                    .collect(),
            );
        }

        let decision = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 12_060_000)
            .expect("same-boundary warmed universe evaluates");
        assert!(decision.entry_conditions_met);

        let late_symbol = data
            .series
            .get_mut(&MarketSeriesKey {
                symbol: "XRP-USDT".into(),
                timeframe: "1m".into(),
            })
            .expect("configured XRP series exists");
        late_symbol.pop();
        let incomplete = evaluate_candidate_entry(&configuration, "BTC-USDT", &data, 12_060_000)
            .expect("partial cross-sectional input fails closed");
        assert!(!incomplete.entry_conditions_met);
    }
}
