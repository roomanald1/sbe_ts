#!/usr/bin/env python3
"""Generate a small contract sample through the existing QEPR simulator.

Reads immutable QEPR feature/data artifacts and calls the existing v139 engine;
it does not run the broad search, mutate source inputs, or publish to the shared
simulation run/registry directories. Output goes to a caller-selected new path.
"""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import importlib
import json
import os
from pathlib import Path
import platform
import resource
import subprocess
import sys
import time

import numpy as np

SCHEMA = {
    "run": "qepr.simulation-run.v1",
    "trial": "qepr.trial.v1",
    "trade": "qepr.trade.v1",
}
SYMBOLS = ("BTCUSDT", "ETHUSDT", "SOLUSDT", "BNBUSDT", "XRPUSDT", "ADAUSDT", "DOGEUSDT", "LINKUSDT", "AVAXUSDT", "LTCUSDT")
TIMEFRAME_MS = (900_000, 1_800_000, 3_600_000, 7_200_000, 14_400_000, 43_200_000, 86_400_000)
TIMEFRAME_NAMES = ("15m", "30m", "1h", "2h", "4h", "12h", "1d")
ENTRY_FEE = 0.0008
EXIT_FEE = 0.0010
SLIPPAGE = 0.0002
SHORT_FINANCING_DAILY = 0.0005
NOTIONAL_QUOTE = 100.0  # deterministic scaling for unit-return simulation, not an exchange fill
HORIZON_BARS = 96
LONG_HORIZON_BARS = 672


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def canonical(value: object) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False).encode()


def identity(kind: str, payload: object) -> str:
    return hashlib.sha256(("qepr:" + kind + ":v1\n").encode() + canonical(payload)).hexdigest()


def write_jsonl(path: Path, rows: list[dict]) -> None:
    with path.open("xb") as stream:
        for row in rows:
            stream.write(canonical(row) + b"\n")
        stream.flush()
        os.fsync(stream.fileno())


def load_engine(path: Path):
    if str(path.parent) not in sys.path:
        sys.path.insert(0, str(path.parent))
    return importlib.import_module("v139_engine")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qepr-root", type=Path, default=Path.home() / "qepr")
    parser.add_argument("--data-root", type=Path, default=None)
    parser.add_argument("--feature-root", type=Path, default=None)
    parser.add_argument("--symbols", nargs="+", choices=SYMBOLS, default=["BTCUSDT"])
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    qepr = args.qepr_root
    data_root = args.data_root or qepr / "market_data"
    feature_root = args.feature_root or qepr / "features-step19-81bd381e"
    engine_path = qepr / "reference" / "v139_engine.py"
    destination = args.output_dir.resolve()
    if destination.exists():
        raise FileExistsError(f"refusing to overwrite artifact directory: {destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    output = destination.with_name(destination.name + f".staging-{os.getpid()}")
    if output.exists():
        raise FileExistsError(f"refusing to reuse staging directory: {output}")
    output.mkdir()

    engine = load_engine(engine_path)
    producer_path = Path(__file__).resolve()
    repository_root = producer_path.parents[1]
    contract_path = Path(__file__).resolve().parent / "contracts" / "qepr-simulation-artifact-v1.md"
    revision = subprocess.run(["git", "-C", str(repository_root), "rev-parse", "HEAD"], check=True, capture_output=True, text=True).stdout.strip()
    dirty_tree = bool(subprocess.run(["git", "-C", str(repository_root), "status", "--porcelain"], check=True, capture_output=True, text=True).stdout.strip())
    t0 = time.perf_counter()
    cpu0 = resource.getrusage(resource.RUSAGE_SELF)
    trials: list[dict] = []
    trades: list[dict] = []
    dependencies: dict[str, dict] = {"simulator_source": {"path": str(engine_path), "sha256": sha256(engine_path)}}
    by_symbol: dict[str, int] = {}
    data_start_by_symbol: dict[str, int] = {}
    data_end_by_symbol: dict[str, int] = {}
    selected_opportunities = 0

    configs = (
        {"policy": "fixed-24h", "max_bars": HORIZON_BARS, "stop_atr_multiple": 0.0, "target_atr_multiple": 0.0},
        {"policy": "atr-stop-target-24h", "max_bars": HORIZON_BARS, "stop_atr_multiple": 2.0, "target_atr_multiple": 4.0},
        {"policy": "fixed-7d-boundary-disposition", "max_bars": LONG_HORIZON_BARS, "stop_atr_multiple": 0.0, "target_atr_multiple": 0.0},
    )
    cost_model = {"entry_fee_rate": ENTRY_FEE, "exit_fee_rate": EXIT_FEE, "slippage_rate_each_side": SLIPPAGE, "short_financing_daily_rate": SHORT_FINANCING_DAILY, "quote_currency": "USDT"}
    config_ids = [identity("config", {"entry_policy": "next_15m_open", "exit": c, "cost_model": cost_model}) for c in configs]
    symbols = tuple(args.symbols)
    universe_id = identity("representative-universe", {"schema": "qepr.sample-universe.v1", "symbols": symbols, "timeframes": TIMEFRAME_NAMES, "directions": [-1, 1], "selection": "lowest sha256(event_id) one per symbol/timeframe/direction among executable entries plus deterministic real tail-censored and gap-crossing 7d cases", "config_ids": config_ids})

    for symbol in symbols:
        data_dir = data_root / symbol
        feature_dir = feature_root / symbol
        csv_path = data_dir / "candles_15m.csv"
        data_manifest_path = data_dir / "manifest.json"
        feature_path = feature_dir / "features.npz"
        join_path = feature_dir / "event_join.jsonl"
        feature_manifest_path = feature_dir / "manifest.json"
        data_manifest = json.loads(data_manifest_path.read_text())
        feature_manifest = json.loads(feature_manifest_path.read_text())
        if sha256(feature_path) != feature_manifest["features_sha256"] or sha256(join_path) != feature_manifest["join_sha256"]:
            raise ValueError(f"feature artifact hash mismatch: {symbol}")
        if data_manifest["dataset_sha256"] != feature_manifest["dataset_sha256"]:
            raise ValueError(f"feature/data dataset identity mismatch: {symbol}")
        for label, path in (("dataset", csv_path), ("dataset_manifest", data_manifest_path), ("feature_file", feature_path), ("feature_manifest", feature_manifest_path), ("event_join", join_path)):
            dependencies[f"{symbol}:{label}"] = {"path": str(path), "sha256": sha256(path)}

        raw = np.genfromtxt(csv_path, delimiter=",", skip_header=1)
        timestamps = raw[:, 0].astype(np.int64)
        open_, high, low, close = [np.ascontiguousarray(raw[:, i], dtype=np.float64) for i in (1, 2, 3, 4)]
        segment = np.r_[0, np.cumsum(np.diff(timestamps) != TIMEFRAME_MS[0])].astype(np.int64)
        n = len(timestamps)
        data_start_by_symbol[symbol] = int(timestamps[0])
        data_end_by_symbol[symbol] = int(timestamps[-1] + TIMEFRAME_MS[0])
        with np.load(feature_path, mmap_mode="r") as archive:
            needed = ("detector", "timeframe", "direction", "decision_ms", "entry_idx", "signal_idx", "entry_raw", "decision_close", "segment", "atr14_pct")
            columns = {name: np.asarray(archive[name]) for name in needed}
        metadata = json.loads((feature_dir / "metadata.json").read_text())
        detector_names = {int(v): k for k, v in metadata["detectors"].items()}
        timeframe_names = {int(v): k for k, v in metadata["timeframes"].items()}
        direction_names = {-1: "Bearish", 1: "Bullish"}
        chosen_by_stratum: dict[tuple[int, int], dict] = {}
        boundary_cases: dict[str, dict] = {}
        with join_path.open() as stream:
            for i, line in enumerate(stream):
                row = json.loads(line)
                if int(row["row_id"]) != i or row["event_id"].startswith(symbol + ":") is False:
                    raise ValueError(f"event-join row key failure: {symbol}:{i}")
                if i >= len(columns["entry_idx"]):
                    raise ValueError(f"event-join exceeds feature rows: {symbol}")
                timeframe = int(columns["timeframe"][i])
                direction = int(columns["direction"][i])
                if columns["entry_idx"][i] < 0 or direction not in (-1, 1) or not 0 <= timeframe < len(TIMEFRAME_NAMES):
                    continue
                order = hashlib.sha256(row["event_id"].encode()).digest()
                key = (timeframe, direction)
                if key not in chosen_by_stratum or order < chosen_by_stratum[key]["order"]:
                    chosen_by_stratum[key] = {"index": i, "event_id": row["event_id"], "available_ms": int(row["max_feature_available_ms"]), "order": order}
                entry = int(columns["entry_idx"][i])
                remaining = n - entry
                if remaining < LONG_HORIZON_BARS and ("tail" not in boundary_cases or entry > boundary_cases["tail"]["entry_index"]):
                    boundary_cases["tail"] = {"index": i, "entry_index": entry, "event_id": row["event_id"], "available_ms": int(row["max_feature_available_ms"]), "order": order}
                horizon_end = entry + LONG_HORIZON_BARS
                if horizon_end <= n and int(segment[horizon_end - 1]) != int(segment[entry]):
                    if "gap" not in boundary_cases or order < boundary_cases["gap"]["order"]:
                        boundary_cases["gap"] = {"index": i, "entry_index": entry, "event_id": row["event_id"], "available_ms": int(row["max_feature_available_ms"]), "order": order}
        if len(chosen_by_stratum) == 0:
            raise ValueError(f"empty eligible event universe: {symbol}")
        if i + 1 != len(columns["entry_idx"]):
            raise ValueError(f"event/feature cardinality mismatch: {symbol}")
        selected_by_id = {v["event_id"]: dict(v, sample_role="stratum") for v in chosen_by_stratum.values()}
        for role, value in boundary_cases.items():
            selected_by_id.setdefault(value["event_id"], dict(value, sample_role=f"{role}_boundary"))
        selected = list(selected_by_id.values())
        if not selected:
            raise ValueError(f"empty representative sample for {symbol}")
        by_symbol[symbol] = len(selected)
        selected_opportunities += len(selected)

        for selected_row in selected:
            i = int(selected_row["index"])
            entry_idx = int(columns["entry_idx"][i])
            signal_idx = int(columns["signal_idx"][i])
            timeframe = int(columns["timeframe"][i])
            direction = int(columns["direction"][i])
            timeframe_ms = TIMEFRAME_MS[0]
            decision_ms = int(columns["decision_ms"][i])
            event_id = selected_row["event_id"]
            if direction not in direction_names or not 0 <= entry_idx < n or signal_idx != entry_idx - 1 or timestamps[signal_idx] + timeframe_ms != decision_ms or timestamps[entry_idx] != decision_ms:
                raise ValueError(f"causal event/entry alignment failure: {symbol}:{event_id}")
            if segment[entry_idx] != segment[signal_idx] or not np.isclose(float(columns["entry_raw"][i]), open_[entry_idx], rtol=1e-12, atol=1e-8):
                raise ValueError(f"segment/raw-entry mismatch: {symbol}:{event_id}")
            if selected_row["available_ms"] > decision_ms:
                raise ValueError(f"feature availability or join failure: {symbol}:{event_id}")
            opportunity_id = identity("opportunity", {"event_id": event_id, "symbol": symbol, "timeframe": timeframe_names[timeframe], "direction": direction, "universe_id": universe_id})
            signal_time_ms = int(timestamps[signal_idx] + timeframe_ms)
            available_ms = selected_row["available_ms"]
            for config_index, config in enumerate(configs):
                atr = float(columns["atr14_pct"][i]) * float(columns["decision_close"][i])
                if config["stop_atr_multiple"] > 0 and (not np.isfinite(atr) or atr <= 0):
                    trial_id = identity("trial", {"strategy_id": "QEPR-representative-v1", "config_id": config_ids[config_index], "opportunity_id": opportunity_id, "universe_id": universe_id})
                    trials.append({"schema": SCHEMA["trial"], "trial_id": trial_id, "strategy_id": "QEPR-representative-v1", "config_id": config_ids[config_index], "opportunity_id": opportunity_id, "event_id": event_id, "symbol": symbol, "timeframe": timeframe_names[timeframe], "detector": detector_names[int(columns["detector"][i])], "direction": direction_names[direction], "entry_policy": "next_15m_open", "exit_policy": config["policy"], "universe_id": universe_id, "status": "invalid", "reason_code": "missing_or_invalid_decision_atr", "signal_time_ms": signal_time_ms, "decision_time_ms": decision_ms, "max_feature_available_time_ms": available_ms})
                    continue
                stop_distance = float(config["stop_atr_multiple"]) * atr if config["stop_atr_multiple"] else 0.0
                target_distance = float(config["target_atr_multiple"]) * atr if config["target_atr_multiple"] else 0.0
                trial_id = identity("trial", {"strategy_id": "QEPR-representative-v1", "config_id": config_ids[config_index], "opportunity_id": opportunity_id, "universe_id": universe_id})
                pnl, exit_idx, exit_code, mfe, mae = engine.simulate_trade(
                    open_, high, low, close, segment, entry_idx, direction,
                    int(config["max_bars"]), stop_distance, target_distance, 0.0, 0.0,
                    ENTRY_FEE, EXIT_FEE, SLIPPAGE, SHORT_FINANCING_DAILY,
                )
                exit_idx = int(exit_idx)
                reason_map = {engine.TIME_EXIT: "time", engine.STOP_EXIT: "stop", engine.TARGET_EXIT: "target", engine.DATA_GAP: "data_gap_or_tail", engine.INVALID: "invalid_geometry"}
                exit_reason = reason_map[int(exit_code)]
                unresolved_reason = None
                outcome_status = "resolved"
                if int(exit_code) == engine.DATA_GAP:
                    outcome_status = "unresolved"
                    unresolved_reason = "tail_censored" if entry_idx + int(config["max_bars"]) > n else "gap_crossing"
                elif int(exit_code) == engine.INVALID:
                    outcome_status = "invalid"
                    unresolved_reason = "simulator_invalid_geometry"

                trade_id = identity("trade", {"trial_id": trial_id, "opportunity_id": opportunity_id, "entry_decision_time_ms": decision_ms, "ordinal": 0})
                entry_raw = float(open_[entry_idx])
                entry_price = entry_raw * (1.0 + direction * SLIPPAGE)
                exit_row_exists = 0 <= exit_idx < n
                exit_raw = float(close[exit_idx]) if exit_row_exists else None
                if outcome_status == "resolved" and exit_row_exists and exit_reason in ("stop", "target"):
                    stop = entry_price - direction * stop_distance if stop_distance else (-np.inf if direction == 1 else np.inf)
                    target = entry_price + direction * target_distance if target_distance else (np.inf if direction == 1 else -np.inf)
                    if direction == 1:
                        if open_[exit_idx] <= stop: exit_raw = float(open_[exit_idx])
                        elif open_[exit_idx] >= target: exit_raw = float(target)
                        elif low[exit_idx] <= stop: exit_raw = float(stop)
                        elif high[exit_idx] >= target: exit_raw = float(target)
                    else:
                        if open_[exit_idx] >= stop: exit_raw = float(open_[exit_idx])
                        elif open_[exit_idx] <= target: exit_raw = float(target)
                        elif high[exit_idx] >= stop: exit_raw = float(stop)
                        elif low[exit_idx] <= target: exit_raw = float(target)
                exit_price = exit_raw * (1.0 - direction * SLIPPAGE) if outcome_status == "resolved" and exit_raw is not None else None
                held_bars = exit_idx - entry_idx + 1 if outcome_status == "resolved" else None
                held_days = held_bars / 96.0 if held_bars is not None else None
                financing_rate = SHORT_FINANCING_DAILY if direction == -1 else 0.0
                financing_amount = NOTIONAL_QUOTE * financing_rate * held_days if held_days is not None else None
                entry_notional = NOTIONAL_QUOTE
                entry_fee_amount = entry_notional * ENTRY_FEE
                quantity = entry_notional / entry_price
                exit_notional = quantity * exit_price if exit_price is not None else None
                exit_fee_amount = exit_notional * EXIT_FEE if exit_notional is not None else None
                gross_pnl = direction * (exit_price - entry_price) * quantity if exit_price is not None else None
                net_pnl = gross_pnl - entry_fee_amount - exit_fee_amount - financing_amount if gross_pnl is not None else None
                entry_slippage_amount = abs(entry_raw - entry_price) * quantity
                exit_slippage_amount = abs(exit_raw - exit_price) * quantity if exit_raw is not None and exit_price is not None else None
                if net_pnl is not None and not np.isclose(float(pnl), net_pnl / entry_notional, rtol=1e-10, atol=1e-12):
                    raise ValueError(f"simulator return/accounting mismatch: {symbol}:{event_id}:{config['policy']}")
                resolved_exit_time_ms = int(timestamps[exit_idx] + TIMEFRAME_MS[0]) if outcome_status == "resolved" and exit_row_exists else None
                trade = {
                    "schema": SCHEMA["trade"], "trade_id": trade_id, "trial_id": trial_id, "strategy_id": "QEPR-representative-v1", "config_id": config_ids[config_index], "opportunity_id": opportunity_id, "event_id": event_id,
                    "identity_kind": "research", "producer_association_status": "unassociated", "symbol": symbol, "base_currency": symbol.removesuffix("USDT"), "quote_currency": "USDT", "timeframe": timeframe_names[timeframe], "detector": detector_names[int(columns["detector"][i])], "detector_version": "as-recorded-in-step19-feature-manifest", "direction": direction_names[direction],
                    "entry_policy": "next_15m_open", "exit_policy": config["policy"], "context_id": None, "fold_id": "all_history_exploratory", "universe_id": universe_id,
                    "signal_time_ms": signal_time_ms, "decision_time_ms": decision_ms, "max_feature_available_time_ms": available_ms, "entry_decision_time_ms": decision_ms, "entry_time_ms": int(timestamps[entry_idx]), "exit_time_ms": resolved_exit_time_ms,
                    "exit_time_semantics": "bar_close_availability_proxy; exact intrabar stop time unavailable from OHLCV" if exit_reason in ("stop", "target") else "bar_close", "outcome_available_time_ms": resolved_exit_time_ms, "outcome_resolved_at_ms": resolved_exit_time_ms,
                    "entry_index": entry_idx, "exit_index": exit_idx if outcome_status == "resolved" else None, "last_observed_index": exit_idx if outcome_status != "resolved" and exit_row_exists else None, "last_observed_time_ms": int(timestamps[exit_idx] + TIMEFRAME_MS[0]) if outcome_status != "resolved" and exit_row_exists else None, "segment_id": int(segment[entry_idx]), "entry_price_raw": entry_raw, "entry_price_executed": entry_price, "exit_price_raw": exit_raw if outcome_status == "resolved" else None, "exit_price_executed": exit_price,
                    "quantity": quantity, "entry_notional_quote": entry_notional, "exit_notional_quote": exit_notional, "entry_fee_rate": ENTRY_FEE, "entry_fee_amount_quote": entry_fee_amount, "exit_fee_rate": EXIT_FEE, "exit_fee_amount_quote": exit_fee_amount,
                    "slippage_rate_each_side": SLIPPAGE, "entry_slippage_amount_quote": entry_slippage_amount, "exit_slippage_amount_quote": exit_slippage_amount, "financing_daily_rate": financing_rate, "financing_amount_quote": financing_amount,
                    "gross_pnl_quote": gross_pnl, "net_pnl_quote": net_pnl, "net_return_on_entry_notional": net_pnl / entry_notional if net_pnl is not None else None, "initial_stop_price": entry_price - direction * stop_distance if stop_distance else None, "target_price": entry_price + direction * target_distance if target_distance else None,
                    "initial_risk_quote": entry_notional * stop_distance / entry_price if stop_distance else 0.0, "holding_bars": held_bars, "holding_days": held_days, "exit_reason": exit_reason, "mfe_fraction": float(mfe) if np.isfinite(mfe) else None, "mae_fraction": float(mae) if np.isfinite(mae) else None,
                    "outcome_status": outcome_status, "unresolved_reason": unresolved_reason, "sample_role": selected_row["sample_role"], "capital_occupation_start_ms": int(timestamps[entry_idx]), "capital_occupation_end_ms": resolved_exit_time_ms,
                    "marking_dependency": f"{symbol}:dataset", "marking_convention": "OHLCV candle close; shared-capital portfolio marks not generated by this single-opportunity sample",
                }
                trade["source_dependencies"] = {key: dependencies[key]["sha256"] for key in dependencies if key.startswith(symbol + ":") or key == "simulator_source"}
                trials.append({"schema": SCHEMA["trial"], "trial_id": trial_id, "strategy_id": "QEPR-representative-v1", "config_id": config_ids[config_index], "opportunity_id": opportunity_id, "event_id": event_id, "symbol": symbol, "timeframe": timeframe_names[timeframe], "detector": trade["detector"], "direction": direction_names[direction], "entry_policy": trade["entry_policy"], "exit_policy": trade["exit_policy"], "universe_id": universe_id, "status": outcome_status, "reason_code": unresolved_reason, "sample_role": selected_row["sample_role"], "outcome_ref": trade_id, "signal_time_ms": signal_time_ms, "decision_time_ms": decision_ms, "max_feature_available_time_ms": available_ms, "outcome_available_time_ms": trade["outcome_available_time_ms"]})
                trades.append(trade)

    if len({row["trial_id"] for row in trials}) != len(trials) or len({row["trade_id"] for row in trades}) != len(trades):
        raise ValueError("trial/trade identity collision")
    write_jsonl(output / "trial.v1.jsonl", trials)
    write_jsonl(output / "trade.v1.jsonl", trades)
    elapsed = time.perf_counter() - t0
    cpu = resource.getrusage(resource.RUSAGE_SELF)
    cpu_time = (cpu.ru_utime + cpu.ru_stime) - (cpu0.ru_utime + cpu0.ru_stime)
    output_files = {name: {"sha256": sha256(output / name), "bytes": (output / name).stat().st_size, "rows": count} for name, count in (("trial.v1.jsonl", len(trials)), ("trade.v1.jsonl", len(trades)))}
    manifest = {
        "schema": SCHEMA["run"], "evidence_class": "E1_exploratory_historical", "selection_performed": False, "portfolio_simulation_performed": False,
        "source_revision": revision, "source_tree_dirty_at_run": dirty_tree,
        "run_id": identity("representative-run", {"universe_id": universe_id, "config_ids": config_ids, "producer_sha256": sha256(producer_path), "dependency_hashes": {k: v["sha256"] for k, v in sorted(dependencies.items())}}),
        "universe": {"universe_id": universe_id, "enumerator": "one lowest event_id SHA-256 per available symbol/timeframe/direction stratum plus deterministic tail/gap 7d boundary cases; three frozen execution configurations", "symbols": list(symbols), "timeframes": list(TIMEFRAME_NAMES), "directions": [-1, 1], "sampled_opportunities": selected_opportunities, "trial_count": len(trials), "complete_for_this_representative_sample": True, "not_the_full_historical_search_census": True},
        "configurations": [{"config_id": cid, "entry_policy": "next_15m_open", "exit_policy": config, "cost_model": cost_model} for cid, config in zip(config_ids, configs)],
        "dependencies": dependencies, "producer_source": {"path": str(producer_path), "sha256": sha256(producer_path)}, "contract": {"path": str(contract_path), "sha256": sha256(contract_path)}, "storage_format": "canonical JSON Lines UTF-8; one JSON object per line", "files": output_files,
        "coverage": {"symbols": list(symbols), "data_start_ms_by_symbol": data_start_by_symbol, "data_end_exclusive_ms_by_symbol": data_end_by_symbol, "sample_only": True},
        "control_sampling": {"status": "not_performed", "owner": "Agent 2 downstream integration", "required_fields": ["protocol_hash", "pool_hash", "seed", "draw_index", "segment_id", "control_assignment_id"]},
        "walk_forward": {"status": "fold_independent_outcomes_only", "fold_id": "all_history_exploratory", "consumer_must_apply_chronological_partitions_and_purge" : True},
        "portfolio_marks": {"status": "not_generated", "reason": "single-opportunity sample is not a shared-capital replay", "reconstruction_inputs": "dataset hashes and position occupation bounds are retained"},
        "checkpoint": {"atomic_final_directory": str(output), "shard_count": 1, "resume_claim": False, "representative_only": True},
        "runtime": {"elapsed_seconds": elapsed, "process_cpu_seconds": cpu_time, "process_cpu_utilization_percent": 100.0 * cpu_time / elapsed if elapsed else None, "worker_count": 1, "thread_environment": {k: os.environ.get(k) for k in ("NUMBA_NUM_THREADS", "OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS")}, "python": sys.version, "platform": platform.platform(), "peak_rss_bytes": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * (1024 if sys.platform != "darwin" else 1)},
        "limitations": ["Research event identities are not producer identities; all historical producer associations remain unassociated", "OHLCV-derived stop exit time is a bar-close availability proxy, not intrabar timestamp", "The sample is complete only for its declared deterministic strata and two configurations; it is not the complete global search universe", "No matched controls, shared-capital ledger, or daily portfolio marks are generated", "No production detector parity or live fill claim", "No selection or inference; historical evidence remains exploratory"],
        "created_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
    }
    manifest_path = output / "run_manifest.json"
    with manifest_path.open("xb") as stream:
        stream.write(canonical(manifest) + b"\n")
        stream.flush()
        os.fsync(stream.fileno())
    (output / "manifest.sha256").write_text(sha256(manifest_path) + "  run_manifest.json\n")
    output_bytes = sum((output / name).stat().st_size for name in ("trial.v1.jsonl", "trade.v1.jsonl", "run_manifest.json"))
    manifest["runtime"]["artifact_bytes"] = output_bytes
    manifest["runtime"]["end_to_end_artifact_throughput_bytes_per_second"] = output_bytes / elapsed if elapsed else None
    # Rewrite the manifest once with final resource totals, then verify and atomically publish.
    with manifest_path.open("wb") as stream:
        stream.write(canonical(manifest) + b"\n")
        stream.flush()
        os.fsync(stream.fileno())
    (output / "manifest.sha256").write_text(sha256(manifest_path) + "  run_manifest.json\n")
    os.rename(output, destination)
    final_manifest = destination / "run_manifest.json"
    print(json.dumps({"output": str(destination), "manifest_sha256": sha256(final_manifest), "trial_rows": len(trials), "trade_rows": len(trades), "sampled_opportunities": selected_opportunities, "elapsed_seconds": elapsed, "process_cpu_utilization_percent": manifest["runtime"]["process_cpu_utilization_percent"], "peak_rss_bytes": manifest["runtime"]["peak_rss_bytes"], "artifact_bytes": output_bytes, "throughput_bytes_per_second": manifest["runtime"]["end_to_end_artifact_throughput_bytes_per_second"]}, indent=2))


if __name__ == "__main__":
    main()
