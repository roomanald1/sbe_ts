use anyhow::{ensure, Result};
use insights::market_structure::*;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::time::Instant;

fn warmup_bars() -> usize {
    std::env::var("BACKTEST_WARMUP")
        .ok()
        .map(|v| v.parse::<usize>().expect("Invalid warmup"))
        .unwrap_or(200)
}
const RESEARCH_START_MS: u64 = 1546300800000;

#[derive(Default, Serialize)]
struct Counts {
    observations: u64,
    unavailable: u64,
    no_match: u64,
    developing: u64,
    invalidated: u64,
    expired: u64,
    rejected: u64,
    repeated: u64,
    warmup: u64,
    bullish: u64,
    bearish: u64,
    neutral: u64,
}

struct Census {
    counts: BTreeMap<String, Counts>,
    seen: HashSet<String>,
    writer: BufWriter<File>,
    exported: u64,
}

impl Census {
    fn emit<T: Serialize>(
        &mut self,
        detector: &str,
        group: &str,
        direction: &str,
        identity: String,
        anchor: u64,
        assessment: &T,
        candle: &Candle,
        timeframe: &str,
        interval: u64,
        segment: u64,
        eligible: bool,
    ) -> Result<()> {
        let now = candle.close_time_ms;

        ensure!(
            anchor <= now,
            "Future anchor in {detector}: {anchor} > {now}"
        );

        let key = format!(
            "{segment}:{detector}:{direction}:{identity}"
        );

        let stats = self.counts.entry(detector.to_owned())
            .or_default();

        if !self.seen.insert(key.clone()) {
            if eligible {
                stats.repeated += 1;
            }
            return Ok(());
        }

        if !eligible {
            stats.warmup += 1;
            return Ok(());
        }

        let assessment = serde_json::to_value(assessment)?;

        for field in [
            "observed_at_ms",
            "occurred_at_ms",
            "detected_at_ms",
            "confirmed_at_ms",
            "breakout_at_ms",
            "retest_at_ms",
            "countertrend_close_at_ms",
        ] {
            ensure!(
                !assessment[field].as_u64()
                    .is_some_and(|t| t > now),
                "Future {field} in {detector} at {now}"
            );
        }

        for field in [
            "pivot_detection_at_ms",
            "pivot_confirmation_at_ms",
            "trend_swing_occurrence_at_ms",
            "trend_swing_confirmation_at_ms",
        ] {
            if let Some(times) = assessment[field].as_array() {
                for time in times {
                    ensure!(
                        !time.as_u64().is_some_and(|t| t > now),
                        "Future pivot timestamp in {detector}"
                    );
                }
            }
        }

        match direction {
            "Bullish" => stats.bullish += 1,
            "Bearish" => stats.bearish += 1,
            "Neutral" => stats.neutral += 1,
            _ => anyhow::bail!("Invalid direction"),
        }

        let event = json!({
            "event_id": format!("{timeframe}:{key}"),
            "symbol": "BTCUSDT",
            "timeframe": timeframe,
            "interval_ms": interval,
            "segment": segment,
            "detector_id": detector,
            "group": group,
            "direction": direction,
            "kind": if direction == "Neutral" {
                "setup"
            } else {
                "directional"
            },
            "anchor_ms": anchor,
            "decision_time_ms": now + 1,
            "decision_close": candle.close,
            "decision_volume": candle.volume,
            "decision_signed_flow": candle.signed_flow,
            "assessment": assessment,
        });

        serde_json::to_writer(&mut self.writer, &event)?;
        self.writer.write_all(b"\n")?;
        self.exported += 1;

        Ok(())
    }
}

fn reversal_direction(
    direction: Option<ReversalDirection>,
) -> Option<&'static str> {
    match direction {
        Some(ReversalDirection::Bullish) => Some("Bullish"),
        Some(ReversalDirection::Bearish) => Some("Bearish"),
        None => None,
    }
}

pub fn run(
    bars: &[Candle],
    timeframe: &str,
    interval: u64,
    output: &Path,
) -> Result<()> {
    let started = Instant::now();
    let warmup = warmup_bars();

    let config = Config {
        interval_ms: interval,
        source_timeframe_ms: interval,
        stale_after_ms: interval * 3,
        ..Config::default()
    };

    let mut model = MarketStructureModel::new(config.clone());

    let temporary = output.with_extension("jsonl.tmp");

    let mut census = Census {
        counts: BTreeMap::new(),
        seen: HashSet::new(),
        writer: BufWriter::new(File::create(&temporary)?),
        exported: 0,
    };

    let mut previous_open = None;
    let mut segment = 0_u64;
    let mut segment_bars = 0_usize;
    let mut eligible_bars = 0_u64;
    let mut resets = 0_u64;

    println!("\nReplaying {timeframe}: {} candles", bars.len());

    for (index, candle) in bars.iter().enumerate() {
        if let Some(previous) = previous_open {
            if candle.open_time_ms != previous + interval {
                model = MarketStructureModel::new(config.clone());
                segment += 1;
                segment_bars = 0;
                resets += 1;
                census.seen.clear();
            }
        }

        previous_open = Some(candle.open_time_ms);
        segment_bars += 1;

        let availability = model.update(*candle);

        ensure!(
            !matches!(
                availability,
                Availability::InvalidInput | Availability::OutOfOrder
            ),
            "Model rejected candle at {}",
            candle.open_time_ms
        );

        if index > 0 && index % 10_000 == 0 {
            println!(
                "  {}/{} bars | {} events | {:.0} bars/s",
                index,
                bars.len(),
                census.exported,
                index as f64 / started.elapsed().as_secs_f64()
            );
        }

        if availability != Availability::Available {
            continue;
        }

        let now = candle.close_time_ms;

        let eligible = segment_bars >= warmup
            && now >= RESEARCH_START_MS;

        if eligible {
            eligible_bars += 1;
        }

        let snapshot = model.snapshot_at(now);

        ensure!(
            snapshot.status.observed_at_ms == Some(now),
            "Unexpected snapshot timestamp"
        );

        macro_rules! emit {
            ($a:expr, $id:expr, $group:expr, $dir:expr,
             $identity:expr, $anchor:expr) => {
                census.emit(
                    $id, $group, $dir,
                    $identity, $anchor, $a,
                    candle, timeframe, interval,
                    segment, eligible,
                )?
            };
        }

        macro_rules! matched {
            ($a:expr) => {{
                let stats = census.counts
                    .entry($a.detector_id.to_owned())
                    .or_default();

                if eligible {
                    stats.observations += 1;
                }

                match &$a.result {
                    ReversalResult::Match => true,
                    ReversalResult::Unavailable(_) => {
                        if eligible {
                            stats.unavailable += 1;
                        }
                        false
                    }
                    ReversalResult::NoMatch => {
                        if eligible {
                            stats.no_match += 1;
                        }
                        false
                    }
                }
            }};
        }

        macro_rules! bump {
            ($id:expr, $field:ident) => {
                if eligible {
                    census.counts.entry($id.to_owned())
                        .or_default().$field += 1;
                }
            };
        }

        // Candle patterns: one event per observation.
        for a in &snapshot.candle_reversals {
            if !matched!(a) {
                continue;
            }

            let (Some(direction), Some(anchor)) = (
                reversal_direction(a.direction.clone()),
                a.observed_at_ms,
            ) else {
                bump!(a.detector_id, rejected);
                continue;
            };

            emit!(
                a, a.detector_id, "candle_reversals",
                direction, anchor.to_string(), anchor
            );
        }

        // Continuations: breakout identity, not changing retest.
        for a in &snapshot.continuations {
            let id = if a.detector_id == "NR7:v1" {
                "CONT-NR7:v1"
            } else {
                a.detector_id
            };

            if eligible {
                census.counts.entry(id.to_owned())
                    .or_default().observations += 1;
            }

            if matches!(
                &a.result,
                ContinuationResult::Unavailable(_)
            ) {
                bump!(id, unavailable);
                continue;
            }

            match &a.lifecycle_state {
                Some(FakeyLifecycle::Developing) => {
                    bump!(id, developing);
                    continue;
                }
                Some(FakeyLifecycle::Invalidated) => {
                    bump!(id, invalidated);
                    continue;
                }
                Some(FakeyLifecycle::Expired) => {
                    bump!(id, expired);
                    continue;
                }
                _ => {}
            }

            if !matches!(&a.result, ContinuationResult::Match) {
                bump!(id, no_match);
                continue;
            }

            if a.expiry_at_ms.is_some_and(|t| t <= now) {
                bump!(id, expired);
                continue;
            }

            let direction = match &a.direction {
                Some(ContinuationDirection::Bullish) => "Bullish",
                Some(ContinuationDirection::Bearish) => "Bearish",
                None if id == "CONT-NR4:v1"
                    || id == "CONT-NR7:v1" => "Neutral",
                None => {
                    bump!(id, rejected);
                    continue;
                }
            };

            if id == "CONT-FAKEY:v1"
                && !matches!(
                    &a.lifecycle_state,
                    Some(FakeyLifecycle::Confirmed)
                )
            {
                bump!(id, rejected);
                continue;
            }

            let anchor = if id == "CONT-BP:v1"
                || id == "CONT-FAKEY:v1"
            {
                a.breakout_at_ms
            } else {
                a.breakout_at_ms.or(a.observed_at_ms)
            };

            let Some(anchor) = anchor else {
                bump!(id, rejected);
                continue;
            };

            emit!(
                a, id, "continuations",
                direction, anchor.to_string(), anchor
            );
        }

        // Structural reversals: require actual confirmation.
        macro_rules! structural {
            ($a:expr, $group:expr, $identity:expr) => {{
                let a = $a;

                if matched!(a) {
                    if a.expiry_at_ms.is_some_and(|t| t <= now) {
                        bump!(a.detector_id, expired);
                    } else if a.confirmed_at_ms.is_none() {
                        bump!(a.detector_id, developing);
                    } else if let (
                        Some(direction),
                        Some(anchor)
                    ) = (
                        reversal_direction(a.direction.clone()),
                        a.occurred_at_ms,
                    ) {
                        emit!(
                            a, a.detector_id, $group,
                            direction, $identity, anchor
                        );
                    } else {
                        bump!(a.detector_id, rejected);
                    }
                }
            }};
        }

        for a in &snapshot.swing_failures {
            structural!(
                a, "swing_failures",
                format!("{:?}", a.occurred_at_ms)
            );
        }

        let a = &snapshot.reversal_123;

        structural!(
            a, "reversal_123",
            format!("{:?}:{:?}:{:?}",
                a.point1.map(|p| p.0),
                a.point2.map(|p| p.0),
                a.point3.map(|p| p.0))
        );

        let a = &snapshot.reversal_3drive;

        structural!(
            a, "reversal_3drive",
            format!("{:?}", a.pivots.map(|p| p.map(|p| p.0)))
        );

        let a = &snapshot.reversal_qm;

        structural!(
            a, "reversal_qm",
            format!("{:?}", a.pivots.map(|p| p.map(|p| p.0)))
        );

        // Cup: explicit lifecycle and stable pivot identity.
        let a = &snapshot.class_cup;

        if eligible {
            census.counts.entry(a.detector_id.to_owned())
                .or_default().observations += 1;
        }

        match &a.lifecycle {
            ClassCupLifecycle::Unavailable(_) => {
                bump!(a.detector_id, unavailable);
            }
            ClassCupLifecycle::NoMatch => {
                bump!(a.detector_id, no_match);
            }
            ClassCupLifecycle::Developing => {
                bump!(a.detector_id, developing);
            }
            ClassCupLifecycle::Invalidated => {
                bump!(a.detector_id, invalidated);
            }
            ClassCupLifecycle::Expired => {
                bump!(a.detector_id, expired);
            }
            ClassCupLifecycle::Confirmed => {
                if a.invalidated_at_ms.is_some_and(|t| t <= now) {
                    bump!(a.detector_id, invalidated);
                } else if a.expired_at_ms.is_some_and(|t| t <= now)
                    || a.expiry_at_ms.is_some_and(|t| t < now)
                {
                    bump!(a.detector_id, expired);
                } else if let (Some(anchor), Some(_)) = (
                    a.occurred_at_ms, a.confirmed_at_ms
                ) {
                    emit!(
                        a, a.detector_id, "class_cup", "Bullish",
                        format!("{:?}",
                            a.pivots.map(|p| p.map(|p| p.0))),
                        anchor
                    );
                } else {
                    bump!(a.detector_id, rejected);
                }
            }
        }

        // Classical formations: identify the full pivot sequence.
        for a in &snapshot.classical_reversals {
            if a.invalidated_at_ms.is_some_and(|t| t <= now) {
                if eligible {
                    census.counts.entry(a.detector_id.to_owned())
                        .or_default().observations += 1;
                }
                bump!(a.detector_id, invalidated);
                continue;
            }

            if a.expired_at_ms.is_some_and(|t| t <= now) {
                if eligible {
                    census.counts.entry(a.detector_id.to_owned())
                        .or_default().observations += 1;
                }
                bump!(a.detector_id, expired);
                continue;
            }

            structural!(
                a, "classical_reversals",
                format!("{:?}",
                    a.pivots.iter()
                        .map(|p| p.0)
                        .collect::<Vec<_>>())
            );
        }
    }

    census.writer.flush()?;
    drop(census.writer);

    std::fs::rename(&temporary, output)?;

    let days = eligible_bars as f64
        * interval as f64 / 86_400_000.0;

    println!("\nTimeframe: {timeframe}");
    println!("Gap resets: {resets}");
    println!("Eligible bars: {eligible_bars}");
    println!("Eligible days: {days:.2}");
    println!("Unique events and setups: {}", census.exported);

    println!(
        "\n{:<36} {:>8} {:>8} {:>8} {:>9} {:>9} {:>9} {:>8}",
        "Detector", "Bullish", "Bearish", "Neutral",
        "Repeated", "Develop", "Unavail", "Per day"
    );

    for (id, s) in &census.counts {
        println!(
            "{:<36} {:>8} {:>8} {:>8} {:>9} {:>9} {:>9} {:>8.3}",
            id, s.bullish, s.bearish, s.neutral,
            s.repeated, s.developing, s.unavailable,
            (s.bullish + s.bearish) as f64 / days.max(0.0001)
        );
    }

    let summary = json!({
        "timeframe": timeframe,
        "interval_ms": interval,
        "source_bars": bars.len(),
        "eligible_bars": eligible_bars,
        "eligible_days": days,
        "gap_resets": resets,
        "warmup_bars": warmup,
        "exported": census.exported,
        "elapsed_seconds": started.elapsed().as_secs_f64(),
        "detectors": census.counts,
    });

    serde_json::to_writer_pretty(
        File::create(output.with_extension("summary.json"))?,
        &summary,
    )?;

    println!("\nElapsed: {:.2}s", started.elapsed().as_secs_f64());
    println!("Output: {}", output.display());

    Ok(())
}
