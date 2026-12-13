mod candles;
mod replay;

use anyhow::{ensure, Result};
use std::path::PathBuf;

fn main() -> Result<()> {
    let home = PathBuf::from(std::env::var("HOME")?);
    let root = home.join("btc_backtest");

    let timeframe = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "15m".to_owned());

    let path = std::env::args()
        .nth(2)
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("v132_btcusdt_15m.csv"));

    ensure!(
        timeframe == "all"
            || candles::TIMEFRAMES.iter()
                .any(|(name, _)| *name == timeframe),
        "Unsupported timeframe: {timeframe}"
    );

    let output_dir = std::env::var_os("BACKTEST_OUTPUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("v132_results"));
    std::fs::create_dir_all(&output_dir)?;

    println!("V13.2 — Historical Insights replay");
    println!("Loading: {}", path.display());

    let source = candles::load(&path)?;

    println!("Loaded {} validated candles", source.len());

    if std::env::var_os("VALIDATE_ONLY").is_some() {
        for (name, interval) in candles::TIMEFRAMES {
            let bars = candles::aggregate(&source, interval)?;
            let (gaps, missing) = candles::gap_stats(&bars, interval);
            let flow = bars.iter()
                .filter(|c| c.signed_flow.is_some())
                .count();

            println!(
                "{name:>4} | {:>7} bars | {:>3} gaps | {:>4} missing | flow {:>7}/{:<7}",
                bars.len(), gaps, missing, flow, bars.len()
            );
        }
        return Ok(());
    }

    for (name, interval) in candles::TIMEFRAMES {
        if timeframe != "all" && timeframe != name {
            continue;
        }

        let bars = candles::aggregate(&source, interval)?;
        let (gaps, missing) = candles::gap_stats(&bars, interval);

        println!(
            "{name}: {} bars, {gaps} gaps, {missing} missing",
            bars.len()
        );

        replay::run(
            &bars,
            name,
            interval,
            &output_dir.join(format!("events_{name}.jsonl")),
        )?;
    }

    Ok(())
}
