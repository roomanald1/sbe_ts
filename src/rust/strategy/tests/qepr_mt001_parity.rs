use serde_json::Value;
use strategy::{
    CandidateMarketData, CandidatePositionSnapshot, ConfiguredCandle, ExitComponent,
    StrategyConfiguration, TradeDirection, evaluate_candidate_entry, evaluate_candidate_exit,
};

const FIXTURE: &str = include_str!("fixtures/qepr_v1/mt001_linkusdt_4h_event_7796.json");
const CONFIGURATION: &str = include_str!("fixtures/qepr_v1/configurations/mt001.json");
const FIFTEEN_MINUTES_MS: u64 = 900_000;
const FOUR_HOURS_MS: u64 = 14_400_000;
const AGGREGATE_WIDTH: usize = 16;

fn integer(value: &Value) -> u64 {
    value.as_u64().expect("fixture integer is unsigned")
}

fn number(value: &Value) -> f64 {
    value
        .as_f64()
        .expect("fixture number is finite JSON numeric")
}

fn aggregate_source_rows(fixture: &Value) -> Vec<ConfiguredCandle> {
    let window = &fixture["raw_source_window"];
    let first_raw = integer(&window["first_raw_row_index"]);
    let rows = window["bars"].as_array().expect("pinned source rows");
    assert_eq!(rows.len(), integer(&window["row_count"]) as usize);
    assert_eq!(rows.len() % AGGREGATE_WIDTH, 0);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(integer(&row["raw_row_index"]), first_raw + index as u64);
        if index > 0 {
            assert_eq!(
                integer(&row["open_time_ms"]) - integer(&rows[index - 1]["open_time_ms"]),
                FIFTEEN_MINUTES_MS,
                "pinned source bars are contiguous"
            );
        }
    }

    rows.chunks_exact(AGGREGATE_WIDTH)
        .map(|group| {
            let open_time_ms = integer(&group[0]["open_time_ms"]);
            assert_eq!(open_time_ms % FOUR_HOURS_MS, 0);
            for (offset, row) in group.iter().enumerate() {
                assert_eq!(
                    integer(&row["open_time_ms"]),
                    open_time_ms + offset as u64 * FIFTEEN_MINUTES_MS
                );
            }
            ConfiguredCandle {
                open_time_ms,
                close_time_ms: open_time_ms + FOUR_HOURS_MS,
                open: number(&group[0]["open"]),
                high: group
                    .iter()
                    .map(|row| number(&row["high"]))
                    .fold(f64::NEG_INFINITY, f64::max),
                low: group
                    .iter()
                    .map(|row| number(&row["low"]))
                    .fold(f64::INFINITY, f64::min),
                close: number(&group[AGGREGATE_WIDTH - 1]["close"]),
                volume: group.iter().map(|row| number(&row["volume"])).sum(),
            }
        })
        .collect()
}

#[test]
fn mt001_event_7796_replays_configured_entry_and_fixed16_next_open_exit() {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("pinned MT001 fixture parses");
    assert_eq!(fixture["candidate_id"], "MT001");
    assert_eq!(fixture["source_event_id"], "7796");
    assert_eq!(
        fixture["provenance"]["source_script_sha256"],
        "0d8d1b2992dacb6ea2fa2802d6efbad0a10966f77807b59bcab7fedec2485ae4"
    );
    assert_eq!(
        fixture["provenance"]["source_candles_sha256"],
        "90145f79b152b8d666211e706ccc69d59b40850c903df0c9759d9fc98b0642cf"
    );
    let candles = aggregate_source_rows(&fixture);
    assert_eq!(
        candles.len(),
        integer(&fixture["raw_source_window"]["aggregate_bar_count"]) as usize
    );
    let first_global = integer(&fixture["raw_source_window"]["first_aggregate_index_in_source"]);
    for key in ["signal", "entry", "last_held", "exit_next_open"] {
        let expected = &fixture["expected"]["source_rows"][key];
        let index = (integer(&expected["aggregate_index"]) - first_global) as usize;
        let candle = &candles[index];
        assert_eq!(candle.open_time_ms, integer(&expected["open_time_ms"]));
        assert_eq!(candle.close_time_ms, integer(&expected["close_time_ms"]));
        assert_eq!(candle.open, number(&expected["open"]));
        assert_eq!(candle.high, number(&expected["high"]));
        assert_eq!(candle.low, number(&expected["low"]));
        assert_eq!(candle.close, number(&expected["close"]));
    }

    let config: StrategyConfiguration =
        serde_json::from_str(CONFIGURATION).expect("canonical MT001 config parses");
    let mut data = CandidateMarketData::default();
    data.insert("LINKUSDT", "4h", candles.clone());
    let expected = &fixture["expected"];
    let entry_time = integer(&expected["entry_open_time_ms"]);
    assert!(matches!(
        evaluate_candidate_entry(&config, "LINKUSDT", &data, entry_time - 1),
        Err(strategy::ConfiguredEvaluationError::InsufficientWarmup {
            required: 201,
            available: 200,
        })
    ));
    let entry = evaluate_candidate_entry(&config, "LINKUSDT", &data, entry_time)
        .expect("source signal evaluates at its completed close");
    assert_eq!(entry.signal_close_time_ms, entry_time);
    assert!(entry.entry_conditions_met);
    assert!(entry.regime_conditions_met);
    assert!(entry.eligible);

    let exit_time = integer(&expected["exit_next_open_time_ms"]);
    let snapshot = CandidatePositionSnapshot {
        identity: entry.identity.clone(),
        symbol: "LINKUSDT".into(),
        direction: TradeDirection::Long,
        entry_price: number(&expected["entry_open"]),
        entry_time_ms: entry_time,
        entry_atr: None,
        held_bars: 15,
    };
    assert!(
        evaluate_candidate_exit(&config, &data, &snapshot, exit_time - 1)
            .expect("15 completed bars do not trigger the fixed exit")
            .is_none()
    );
    let due = CandidatePositionSnapshot {
        held_bars: 16,
        ..snapshot
    };
    let exit = evaluate_candidate_exit(&config, &data, &due, exit_time)
        .expect("fixed exit evaluates")
        .expect("fixed 16-bar exit is due");
    assert_eq!(exit.component, ExitComponent::FixedHoldingPeriod);
    assert_eq!(exit.timestamp_ms, exit_time);
    assert_eq!(
        exit.trigger_price,
        number(&expected["source_rows"]["last_held"]["close"])
    );
    assert_eq!(number(&expected["exit_next_open"]), 15.04);
    assert_eq!(entry.identity.candidate_id, "MT001");
}
