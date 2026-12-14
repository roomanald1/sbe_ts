#!/usr/bin/env python3
"""Reproducible retrospective QEPR matched-control simulation runner.

Uses the accepted BTC V13.9E ledger, frozen strict/relaxed control strata and
the v139 reference engine. Parent loads immutable inputs once; deterministic
shards are resumable at atomic per-configuration boundaries.

This is E1 descriptive research over a selected legacy ledger, not selection,
formal inference, a shared-capital portfolio, or production detector parity.
"""
from __future__ import annotations

import argparse
import csv
import gzip
import hashlib
import json
import math
import os
import sys
import tempfile
import time
from collections import Counter, defaultdict
from concurrent.futures import ProcessPoolExecutor, as_completed
from multiprocessing import get_context
from pathlib import Path
from typing import Any

ROOT = Path("/home/ronnie/btc_backtest")
DEFAULT_OUT = Path("/home/ronnie/qepr/runs/qepr-independent-controls-20261214-v2")
SYNTHETIC_OUT = Path("/home/ronnie/qepr/runs/qepr-control-throughput-benchmark-20261214")
FEE_IN, FEE_OUT, SLIP, FINANCING = 0.0008, 0.001, 0.0002, 0.0005
SIZES = (5, 20, 50)
SHARD_COUNT = 80
SHARED: dict[str, Any] = {}
THREADS_PER_WORKER = 2
PROTOCOL = {
    "name": "QEPRv1.1-C-section7-legacy-strict-bins",
    "version": "1.0.0",
    "primary_mode": "strict",
    "sensitivity_mode": "relaxed_drop_7d",
    "strata": ["instrument", "timeframe_grid", "contiguous_segment", "UTC_month", "six_hour_session", "causal_return24_bin", "causal_return7d_bin", "causal_vol24_bin"],
    "return24_boundaries": [-0.03, -0.01, 0.01, 0.03],
    "return7d_boundaries": [-0.10, -0.03, 0.03, 0.10],
    "vol24_boundaries": [0.002, 0.004, 0.008],
    "sampling": "SHA-256 domain-separated stable rank; config-independent common draws; without replacement; nested 5/20/50",
    "actual_and_same_detector_timeframe_direction_entries_excluded": True,
    "retrospective_future_control_candidates_allowed": True,
    "future_continuity_not_used_for_assignment": True,
    "gap_outcomes_remain_unresolved": True,
    "seed": 13904,
}


def canonical_bytes(obj: Any) -> bytes:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=False, allow_nan=False).encode("utf-8")


def digest(domain: str, obj: Any) -> str:
    return hashlib.sha256(domain.encode() + b"\0" + canonical_bytes(obj)).hexdigest()


PROTOCOL_HASH = digest("qepr.matching_protocol.v1", PROTOCOL)


def sha_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb", buffering=1 << 20) as f:
        for block in iter(lambda: f.read(4 << 20), b""):
            h.update(block)
    return h.hexdigest()


def atomic_json(path: Path, obj: Any) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    with tmp.open("wb") as f:
        f.write(json.dumps(obj, sort_keys=True, indent=2).encode() + b"\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
    fd = os.open(path.parent, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def input_fingerprints() -> dict[str, dict[str, Any]]:
    paths = {
        "candles": ROOT / "v132_btcusdt_15m.csv",
        "feature_events": ROOT / "v135_results/features.npz",
        "feature_metadata": ROOT / "v135_results/metadata.json",
        "breakout_events": ROOT / "v138_results/breakouts.csv",
        "control_index": ROOT / "v139e_results/control_index.npz",
        "actual_trade_ledger": ROOT / "v139e_parameters/trades.csv",
        "matched_survivor_catalog": ROOT / "v139e_results/matched_both.csv",
        "simulation_engine": ROOT / "v139_engine.py",
        "runner": Path(__file__).resolve(),
    }
    return {k: {"path": str(p), "bytes": p.stat().st_size, "sha256": sha_file(p)} for k, p in paths.items()}


def load_immutable_inputs() -> dict[str, Any]:
    import numpy as np
    sys.path.insert(0, str(ROOT))
    from v139_engine import simulate_batch

    raw = np.loadtxt(ROOT / "v132_btcusdt_15m.csv", delimiter=",", skiprows=1, usecols=(0, 1, 2, 3, 4))
    ts = raw[:, 0].astype(np.int64)
    op, hi, lo, cl = [np.ascontiguousarray(raw[:, i]) for i in range(1, 5)]
    with np.load(ROOT / "v139e_results/control_index.npz") as z:
        ci = {k: z[k] for k in z.files}
    if not np.array_equal(ts, ci["ts"]):
        raise RuntimeError("control-index timestamps do not match accepted candles")
    metadata = json.loads((ROOT / "v135_results/metadata.json").read_text())
    with np.load(ROOT / "v135_results/features.npz") as z:
        detectors, timeframes, directions, entries = (z[k].copy() for k in ("detector", "timeframe", "direction", "entry_idx"))
    excluded: dict[tuple[int, int, int], set[int]] = defaultdict(set)
    for d, tf, side, entry in zip(detectors, timeframes, directions, entries):
        if entry >= 0 and side != 0:
            excluded[(int(d), int(tf), int(side))].add(int(entry))
    with (ROOT / "v138_results/breakouts.csv").open(newline="") as f:
        for row in csv.DictReader(f):
            excluded[(metadata["detectors"][row["detector"]], metadata["timeframes"][row["timeframe"]], int(row["direction"]))].add(int(row["entry_idx"]))

    pools: dict[tuple[str, str], dict[int, Any]] = {}
    for tf in metadata["timeframes"]:
        en = ci[f"entries_{tf}"]
        for mode, key_field in (("strict", "key"), ("relaxed", "relaxed_key")):
            keys = ci[key_field][en]
            order = np.argsort(keys, kind="stable")
            es, ks = en[order], keys[order]
            unique, starts, counts = np.unique(ks, return_index=True, return_counts=True)
            pools[(tf, mode)] = {int(k): es[start:start + n] for k, start, n in zip(unique, starts, counts) if int(k) >= 0}

    groups: dict[str, list[dict[str, str]]] = defaultdict(list)
    with (ROOT / "v139e_parameters/trades.csv").open(newline="") as f:
        for row in csv.DictReader(f):
            groups[row["strategy_id"]].append(row)
    groups = dict(groups)
    rows = sum(map(len, groups.values()))
    if len(groups) != 5549 or rows != 1306597:
        raise RuntimeError(f"accepted ledger census mismatch: {len(groups)} configurations / {rows} trade rows")
    return {"np": np, "simulate_batch": simulate_batch, "ts": ts, "op": op, "hi": hi, "lo": lo, "cl": cl, "ci": ci, "metadata": metadata, "excluded": excluded, "pools": pools, "groups": groups}


def opportunity_id(source_hash: str, detector: str, timeframe: str, side: int, entry_idx: int, kind: str = "actual") -> str:
    return digest("qepr.opportunity.v1", {"source_sha256": source_hash, "instrument": "BTCUSDT", "detector": detector, "timeframe": timeframe, "direction": side, "entry_idx": entry_idx, "kind": kind})


def build_assignments(actual_id: str, candidate_entries: Any, *, source_hash: str, mode: str, timeframe: str, side: int, segment_id: int, stratum_key: int) -> tuple[str, list[int]]:
    ids = [opportunity_id(source_hash, "matched-market-entry", timeframe, side, int(e), "control") for e in candidate_entries]
    pool_hash = digest("qepr.control_pool.v1", {"mode": mode, "segment_id": segment_id, "stratum_key": stratum_key, "control_opportunity_ids": sorted(ids)})
    ranked = sorted((digest("qepr.control_rank.v1", {"protocol_sha256": PROTOCOL_HASH, "mode": mode, "eligible_pool_sha256": pool_hash, "actual_opportunity_id": actual_id, "segment_id": segment_id, "seed": PROTOCOL["seed"], "draw_index": 0, "control_opportunity_id": oid}), int(e)) for oid, e in zip(ids, candidate_entries))
    return pool_hash, [e for _, e in ranked[:50]]


def config_records(sid: str, rows: list[dict[str, str]], fingerprints: dict[str, Any]) -> tuple[list[dict[str, Any]], Counter[str]]:
    d = SHARED
    np = d["np"]
    ts, op, hi, lo, cl, ci = d["ts"], d["op"], d["hi"], d["lo"], d["cl"], d["ci"]
    segment, metadata, excluded, pools = ci["segment"], d["metadata"], d["excluded"], d["pools"]
    detector, tf, direction, source, hold, policy, context = sid.split("|")
    side = 1 if direction == "Bullish" else -1
    dkey = (metadata["detectors"][detector], metadata["timeframes"][tf], side)
    forbidden = excluded[dkey]
    a = np.asarray([[int(r["entry_idx"]), float(r["net_return"]), float(r["entry_fill"]), float(r["stop_distance"]), float(r["target_distance"]), float(r["trail_distance"]), float(r["breakeven_distance"]), int(r["horizon_bars"]), int(r["exit_idx"]), int(r["exit_reason"]), int(r["entry_ms"])] for r in rows], dtype=np.float64)
    if not len(a) or not np.all(a[:, 7] == a[0, 7]):
        raise RuntimeError(f"invalid or non-constant horizon in {sid}")
    horizon = int(a[0, 7])
    source_hash = fingerprints["candles"]["sha256"]
    config_id = digest("qepr.config.v1", {"legacy_strategy_id": sid, "ledger_sha256": fingerprints["actual_trade_ledger"]["sha256"]})
    strategy_id = digest("qepr.strategy.v1", {"detector": f"{detector}|{source}", "timeframe": tf, "direction": side})
    out: list[dict[str, Any]] = []
    counts: Counter[str] = Counter({"configurations": 1, "actual_opportunities": len(a)})
    assignment_cache: dict[tuple[int, str], tuple[str, list[int], int]] = {}

    for row in a:
        entry = int(row[0])
        if not (0 <= entry < len(ts)):
            counts["invalid_actual_entry"] += 1
            continue
        actual_id = opportunity_id(source_hash, f"{detector}|{source}", tf, side, entry)
        actual_outcome_resolved = int(row[9]) in (0, 1, 2) and 0 <= int(row[8]) < len(ts) and math.isfinite(float(row[1]))
        actual_event_id = digest("qepr.event.v1", {"dataset_sha256": source_hash, "instrument": "BTCUSDT", "detector": f"{detector}|{source}", "timeframe": tf, "direction": side, "entry_idx": entry})
        for mode, key_field in (("strict", "key"), ("relaxed", "relaxed_key")):
            trial_id = digest("qepr.trial.v1", {"strategy_id": strategy_id, "config_id": config_id, "opportunity_id": actual_id, "matching_mode": mode, "universe": "all_history_exploratory"})
            counts[f"{mode}_records"] += 1
            stratum = int(ci[key_field][entry])
            if stratum < 0:
                counts[f"{mode}_ineligible_actual"] += 1
                out.append({"schema": "qepr.matched-control-pair.v1", "identity_kind": "research", "producer_association_status": "unassociated_no_verified_producer_lineage", "strategy_id": strategy_id, "trial_id": trial_id, "trade_id": digest("qepr.trade.v1", {"trial_id": trial_id, "event_id": actual_event_id}) if actual_outcome_resolved else None, "config_id": config_id, "legacy_strategy_id": sid, "event_id": actual_event_id, "actual_opportunity_id": actual_id, "actual_entry_idx": entry, "actual_entry_time_ms": int(row[10]), "actual_decision_time_ms": None, "actual_max_feature_available_time_ms": None, "actual_outcome_status": "resolved" if actual_outcome_resolved else "unresolved_or_invalid", "actual_net_return": float(row[1]) if actual_outcome_resolved else None, "actual_outcome_available_time_ms": int(ts[int(row[8])]) if actual_outcome_resolved else None, "direction": side, "instrument": "BTCUSDT", "timeframe": tf, "matching_mode": mode, "matching_protocol_sha256": PROTOCOL_HASH, "matching_stratum_key": None, "segment_id": int(segment[entry]), "eligible_pool_sha256": None, "eligible_pool_size": 0, "assigned_control_count": 0, "assignment_status": "ineligible_actual", "coverage": {str(k): {"fully_assigned": False, "all_resolved": False, "paired_uplift": None} for k in SIZES}, "resolved_control_count": 0, "resolved_control_mean": None, "control_assignments": []})
                continue
            counts[f"{mode}_eligible_actuals"] += 1
            cache_key = (entry, mode)
            if cache_key not in assignment_cache:
                raw_pool = pools[(tf, mode)].get(stratum)
                if raw_pool is None:
                    candidates = np.empty(0, dtype=np.int64)
                else:
                    candidates = raw_pool[segment[raw_pool] == segment[entry]]
                    candidates = candidates[np.fromiter((int(x) != entry and int(x) not in forbidden for x in candidates), dtype=np.bool_, count=len(candidates))]
                pool_hash, selected = build_assignments(actual_id, candidates, source_hash=source_hash, mode=mode, timeframe=tf, side=side, segment_id=int(segment[entry]), stratum_key=stratum)
                assignment_cache[cache_key] = (pool_hash, selected, len(candidates))
            pool_hash, selected, pool_size = assignment_cache[cache_key]
            controls = np.asarray(selected, dtype=np.int64)
            n_controls = len(controls)
            if n_controls:
                geometry = row[3:7] / row[2]
                fill = op[controls] * (1.0 + side * SLIP)
                distances = np.repeat(geometry[None, :], n_controls, axis=0) * fill[:, None]
                returns, exits, reasons, mfe, mae = d["simulate_batch"](op, hi, lo, cl, segment, controls, np.full(n_controls, side, dtype=np.int64), horizon, np.ascontiguousarray(distances[:, 0]), np.ascontiguousarray(distances[:, 1]), np.ascontiguousarray(distances[:, 2]), np.ascontiguousarray(distances[:, 3]), FEE_IN, FEE_OUT, SLIP, FINANCING)
            else:
                returns = exits = reasons = mfe = mae = np.empty(0)
            assignments = []
            resolved_values: list[float] = []
            for rank, (ce, ret, ex, reason, favorable, adverse) in enumerate(zip(controls, returns, exits, reasons, mfe, mae)):
                ce, ex, reason = int(ce), int(ex), int(reason)
                resolved = reason in (0, 1, 2) and math.isfinite(float(ret))
                if resolved:
                    resolved_values.append(float(ret))
                control_id = opportunity_id(source_hash, "matched-market-entry", tf, side, ce, "control")
                assignment_id = digest("qepr.control_assignment.v1", {"actual_opportunity_id": actual_id, "control_opportunity_id": control_id, "matching_protocol_sha256": PROTOCOL_HASH, "mode": mode, "eligible_pool_sha256": pool_hash, "segment_id": int(segment[entry]), "seed": PROTOCOL["seed"], "draw_index": 0})
                assignments.append({"algorithm_version": "qepr-sha256-stable-rank-v1", "seed": PROTOCOL["seed"], "draw_index": 0, "identity_kind": "research", "producer_association_status": "synthetic_counterfactual_market_entry", "trial_id": digest("qepr.trial.v1", {"strategy_id": strategy_id, "config_id": config_id, "opportunity_id": control_id, "matching_mode": mode, "universe": "all_history_exploratory"}), "trade_id": digest("qepr.trade.v1", {"trial_id": trial_id, "control_opportunity_id": control_id}) if resolved else None, "event_id": digest("qepr.event.v1", {"dataset_sha256": source_hash, "instrument": "BTCUSDT", "detector": "matched-market-entry", "timeframe": tf, "direction": side, "entry_idx": ce}), "control_assignment_id": assignment_id, "control_opportunity_id": control_id, "control_entry_idx": ce, "control_entry_time_ms": int(ts[ce]), "control_decision_time_ms": int(ts[ce]), "control_max_feature_available_time_ms": int(ts[ce]), "draw_rank": rank, "outcome_status": "resolved" if resolved else "unresolved_gap" if reason == 3 else "invalid_geometry", "exit_idx": ex if resolved else None, "outcome_available_time_ms": int(ts[ex]) if resolved else None, "net_return": float(ret) if resolved else None, "mfe": float(favorable) if math.isfinite(float(favorable)) else None, "mae": float(adverse) if math.isfinite(float(adverse)) else None, "reason_code": reason})
            coverage = {}
            for k in SIZES:
                assigned = n_controls >= k
                all_resolved = assigned and all(x["outcome_status"] == "resolved" for x in assignments[:k])
                counts[f"{mode}_assigned_{k}"] += int(assigned)
                counts[f"{mode}_resolved_{k}"] += int(all_resolved)
                coverage[str(k)] = {"fully_assigned": assigned, "all_resolved": all_resolved, "paired_uplift": float(row[1]) - sum(float(x["net_return"]) for x in assignments[:k]) / k if all_resolved and actual_outcome_resolved else None}
            if actual_outcome_resolved:
                counts[f"{mode}_resolved_actuals"] += 1
            counts[f"{mode}_controls_simulated"] += n_controls
            out.append({"schema": "qepr.matched-control-pair.v1", "identity_kind": "research", "producer_association_status": "unassociated_no_verified_producer_lineage", "strategy_id": strategy_id, "trial_id": trial_id, "trade_id": digest("qepr.trade.v1", {"trial_id": trial_id, "event_id": actual_event_id}) if actual_outcome_resolved else None, "config_id": config_id, "legacy_strategy_id": sid, "event_id": actual_event_id, "actual_opportunity_id": actual_id, "actual_entry_idx": entry, "actual_entry_time_ms": int(row[10]), "actual_decision_time_ms": None, "actual_max_feature_available_time_ms": None, "actual_outcome_status": "resolved" if actual_outcome_resolved else "unresolved_or_invalid", "actual_net_return": float(row[1]) if actual_outcome_resolved else None, "actual_outcome_available_time_ms": int(ts[int(row[8])]) if actual_outcome_resolved else None, "direction": side, "instrument": "BTCUSDT", "timeframe": tf, "matching_mode": mode, "matching_protocol_sha256": PROTOCOL_HASH, "matching_stratum_key": stratum, "segment_id": int(segment[entry]), "eligible_pool_sha256": pool_hash, "eligible_pool_size": pool_size, "assigned_control_count": n_controls, "assignment_status": "assigned" if n_controls >= 20 else "insufficient_pool", "coverage": coverage, "resolved_control_count": len(resolved_values), "resolved_control_mean": sum(resolved_values) / len(resolved_values) if resolved_values else None, "control_assignments": assignments})
    return out, counts


def run_shard(shard_id: int, output_root: Path, input_identity: str, fingerprints: dict[str, Any], config_limit: int | None = None) -> dict[str, Any]:
    shard_started = time.monotonic()
    try:
        import numba
        numba.set_num_threads(THREADS_PER_WORKER)
    except Exception:
        pass
    shard_dir = output_root / "shards" / f"shard-{shard_id:03d}"
    config_dir = shard_dir / "configs"
    config_dir.mkdir(parents=True, exist_ok=True)
    progress = shard_dir / "progress.json"
    groups = [(sid, rows) for sid, rows in sorted(SHARED["groups"].items()) if int(digest("qepr.strategy-shard.v1", sid)[:8], 16) % SHARD_COUNT == shard_id]
    if config_limit is not None:
        groups = groups[:config_limit]
    if not groups:
        raise RuntimeError(f"empty shard {shard_id}")
    checkpoint_path = shard_dir / "checkpoint.json"
    checkpoint = json.loads(checkpoint_path.read_text()) if checkpoint_path.exists() else None
    if checkpoint and (checkpoint.get("input_identity") != input_identity or checkpoint.get("shard_id") != shard_id):
        raise RuntimeError(f"shard checkpoint identity mismatch: {checkpoint_path}")
    start_index = int(checkpoint.get("next_config_index", 0)) if checkpoint else 0
    if checkpoint and not 0 < start_index <= len(groups):
        raise RuntimeError(f"invalid checkpoint config index: {checkpoint_path}")
    if checkpoint and checkpoint.get("last_config_id") != digest("qepr.config.v1", {"legacy_strategy_id": groups[start_index - 1][0], "ledger_sha256": fingerprints["actual_trade_ledger"]["sha256"]}):
        raise RuntimeError(f"shard checkpoint does not match deterministic config ordering: {checkpoint_path}")
    total = Counter(checkpoint.get("totals", {}) if checkpoint else {})
    completed_artifacts = list(checkpoint.get("completed_artifacts", []) if checkpoint else [])
    atomic_json(progress, {"schema": "qepr.matched-control-progress.v1", "shard_id": shard_id, "state": "running", "worker_pid": os.getpid(), "configs_total": len(groups), "configs_completed": start_index, "actual_opportunities_total": sum(len(rows) for _, rows in groups), "updated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())})

    for config_no, (sid, rows) in enumerate(groups):
        config_id = digest("qepr.config.v1", {"legacy_strategy_id": sid, "ledger_sha256": fingerprints["actual_trade_ledger"]["sha256"]})
        final_path = config_dir / f"{config_id}.jsonl.gz"
        sidecar_path = config_dir / f"{config_id}.manifest.json"
        if config_no < start_index:
            if not sidecar_path.exists() or not final_path.exists():
                raise RuntimeError(f"checkpoint references missing config artifact: {config_id}")
            artifact = json.loads(sidecar_path.read_text())
            if artifact.get("input_identity") != input_identity or artifact.get("config_id") != config_id or sha_file(final_path) != artifact.get("sha256"):
                raise RuntimeError(f"completed config artifact failed identity/hash validation: {config_id}")
            continue
        if config_no != start_index:
            raise RuntimeError("non-contiguous config checkpoint progression")
        if final_path.exists() and sidecar_path.exists():
            orphan_artifact = json.loads(sidecar_path.read_text())
            if orphan_artifact.get("input_identity") == input_identity and orphan_artifact.get("config_id") == config_id and sha_file(final_path) == orphan_artifact.get("sha256"):
                total.update(orphan_artifact["counts"])
                completed_artifacts.append({"config_id": config_id, "path": final_path.name, "sha256": orphan_artifact["sha256"], "rows": orphan_artifact["rows"]})
                checkpoint = {"schema": "qepr.matched-control-shard-checkpoint.v1", "status": "complete_through_config", "shard_id": shard_id, "input_identity": input_identity, "next_config_index": config_no + 1, "last_config_id": config_id, "totals": dict(total), "completed_artifacts": completed_artifacts, "updated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
                atomic_json(checkpoint_path, checkpoint)
                start_index = config_no + 1
                continue
        if final_path.exists() or sidecar_path.exists():
            quarantine = shard_dir / "quarantine"
            quarantine.mkdir(exist_ok=True)
            for orphan in (final_path, sidecar_path):
                if orphan.exists():
                    os.replace(orphan, quarantine / f"{orphan.name}.{time.time_ns()}.orphan")
        record_rows, config_counts = config_records(sid, rows, fingerprints)
        tmp_path = config_dir / f".{config_id}.{os.getpid()}.tmp"
        with tmp_path.open("wb") as raw:
            with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=6) as compressed:
                for record in record_rows:
                    compressed.write(canonical_bytes(record) + b"\n")
            raw.flush()
            os.fsync(raw.fileno())
        os.replace(tmp_path, final_path)
        dirfd = os.open(config_dir, os.O_DIRECTORY)
        try:
            os.fsync(dirfd)
        finally:
            os.close(dirfd)
        artifact = {"schema": "qepr.matched-control-config-shard.v1", "status": "complete", "input_identity": input_identity, "config_id": config_id, "legacy_strategy_id": sid, "output": final_path.name, "rows": len(record_rows), "bytes": final_path.stat().st_size, "sha256": sha_file(final_path), "counts": dict(config_counts)}
        atomic_json(sidecar_path, artifact)
        total.update(config_counts)
        completed_artifacts.append({"config_id": config_id, "path": final_path.name, "sha256": artifact["sha256"], "rows": len(record_rows)})
        checkpoint = {"schema": "qepr.matched-control-shard-checkpoint.v1", "status": "complete_through_config", "shard_id": shard_id, "input_identity": input_identity, "next_config_index": config_no + 1, "last_config_id": config_id, "totals": dict(total), "completed_artifacts": completed_artifacts, "updated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
        atomic_json(checkpoint_path, checkpoint)
        start_index = config_no + 1
        atomic_json(progress, {"schema": "qepr.matched-control-progress.v1", "shard_id": shard_id, "state": "running", "worker_pid": os.getpid(), "configs_total": len(groups), "configs_completed": config_no + 1, "actual_opportunities_total": sum(len(rs) for _, rs in groups), "controls_simulated": int(sum(v for k, v in total.items() if k.endswith("_controls_simulated"))), "updated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())})

    shard_manifest = {"schema": "qepr.matched-control-shard.v1", "status": "complete", "shard_id": shard_id, "input_identity": input_identity, "config_count": len(groups), "actual_trade_rows": sum(len(rs) for _, rs in groups), "totals": dict(total), "artifacts": completed_artifacts, "completed_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    atomic_json(shard_dir / "shard_manifest.json", shard_manifest)
    atomic_json(progress, {"schema": "qepr.matched-control-progress.v1", "shard_id": shard_id, "state": "complete", "configs_total": len(groups), "configs_completed": len(groups), "actual_opportunities_total": sum(len(rs) for _, rs in groups), "controls_simulated": int(sum(v for k, v in total.items() if k.endswith("_controls_simulated"))), "updated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())})
    elapsed = time.monotonic() - shard_started
    return {"shard_id": shard_id, "config_count": len(groups), "actual_trade_rows": sum(len(rs) for _, rs in groups), "totals": dict(total), "manifest_path": str(shard_dir / "shard_manifest.json"), "manifest_sha256": sha_file(shard_dir / "shard_manifest.json"), "elapsed_seconds": elapsed, "actual_opportunities_per_second": sum(len(rs) for _, rs in groups) / elapsed if elapsed else None, "controls_per_second": sum(v for k, v in total.items() if k.endswith("_controls_simulated")) / elapsed if elapsed else None}


def build_reuse_index(output_root: Path, shards: list[dict[str, Any]]) -> dict[str, Any]:
    reuse: Counter[tuple[str, str]] = Counter()
    for shard in shards:
        directory = Path(shard["manifest_path"]).parent / "configs"
        for path in sorted(directory.glob("*.jsonl.gz")):
            with gzip.open(path, "rt", encoding="utf-8") as f:
                for line in f:
                    record = json.loads(line)
                    mode = record["matching_mode"]
                    for assignment in record["control_assignments"]:
                        reuse[(mode, assignment["control_opportunity_id"])] += 1
    index_path = output_root / "control_reuse_index.jsonl.gz"
    tmp = index_path.with_suffix(index_path.suffix + ".tmp")
    with tmp.open("wb") as raw:
        with gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0, compresslevel=6) as gz:
            for (mode, control_id), count in sorted(reuse.items()):
                gz.write(canonical_bytes({"matching_mode": mode, "control_opportunity_id": control_id, "assignment_uses_across_config_trials": count}) + b"\n")
        raw.flush()
        os.fsync(raw.fileno())
    os.replace(tmp, index_path)
    return {"path": index_path.name, "bytes": index_path.stat().st_size, "sha256": sha_file(index_path), "rows": len(reuse), "interpretation": "assignment-use counts include repeated control draws across strategy configuration trials; not independent sample counts"}


def build_run_manifest(output_root: Path, fingerprints: dict[str, Any], identity: str, shard_reports: list[dict[str, Any]], started: float, workers: int) -> dict[str, Any]:
    np = SHARED["np"]
    totals: Counter[str] = Counter()
    artifacts = []
    for shard in shard_reports:
        totals.update(shard["totals"])
        shard_dir = Path(shard["manifest_path"]).parent
        sm = json.loads((shard_dir / "shard_manifest.json").read_text())
        for item in sm["artifacts"]:
            path = shard_dir / "configs" / item["path"]
            if sha_file(path) != item["sha256"]:
                raise RuntimeError(f"config artifact hash mismatch: {path}")
            with gzip.open(path, "rb") as stream:
                rows = sum(1 for _ in stream)
            if rows != item["rows"]:
                raise RuntimeError(f"config artifact row-count mismatch: {path}")
            artifacts.append({"shard_id": shard["shard_id"], "config_id": item["config_id"], "path": str(path.relative_to(output_root)), "rows": rows, "bytes": path.stat().st_size, "sha256": item["sha256"]})
    if int(totals.get("configurations", 0)) != 5549 or int(totals.get("actual_opportunities", 0)) != 1306597:
        raise RuntimeError(f"final census mismatch: {totals.get('configurations')} configurations / {totals.get('actual_opportunities')} actual opportunities")
    coverage = {}
    for mode in ("strict", "relaxed"):
        denominator = int(totals.get(f"{mode}_eligible_actuals", 0))
        for label, key in (("assigned_20", f"{mode}_assigned_20"), ("resolved_20", f"{mode}_resolved_20")):
            numerator = int(totals.get(key, 0))
            ratio = numerator / denominator if denominator else None
            coverage[f"{mode}_{label}"] = {"numerator": numerator, "eligible_denominator": denominator, "fraction": ratio, "meets_proposed_70pct_floor": bool(ratio is not None and ratio >= 0.70)}
    reuse = build_reuse_index(output_root, shard_reports)
    current = input_fingerprints()
    if current != fingerprints:
        raise RuntimeError("frozen inputs changed during run")
    contract = Path("research/contracts/qepr-simulation-artifact-v1.md")
    contract_hash = sha_file(contract) if contract.exists() else None
    manifest = {
        "schema": "qepr.matched-control-run.v1", "status": "complete", "artifact_identity": identity,
        "classification": "E1_retrospective_descriptive_selected_legacy_ledger; no_selection_or_inference",
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "producer": {"name": "qepr_matched_control_runner", "source_path": str(Path(__file__).resolve()), "source_sha256": fingerprints["runner"]["sha256"], "git_head": os.environ.get("QEPR_GIT_HEAD", "unrecorded"), "working_tree_dirty": True},
        "artifact_contract": {"path": str(contract), "sha256": contract_hash, "compatibility_status": "producer artifact prepared; Agent 2 consumer acceptance pending"},
        "canonicalization": {"serialization": "UTF-8 JSON sorted keys compact separators; non-finite numbers forbidden", "compression": "gzip mtime=0", "hash": "SHA-256"},
        "methodology": PROTOCOL, "matching_protocol_sha256": PROTOCOL_HASH, "inputs": fingerprints,
        "engine_costs": {"fee_in": FEE_IN, "fee_out": FEE_OUT, "slippage_per_side": SLIP, "short_financing_per_day": FINANCING, "source_engine": "v139_engine.simulate_batch"},
        "universe": {"instrument": "BTCUSDT", "timeframe_grids": ["15m", "30m", "1h", "2h", "4h", "12h", "1d"], "configuration_count": 5549, "actual_trade_count": 1306597, "input_ledger": str(ROOT / "v139e_parameters/trades.csv"), "limitation": "legacy V13.9E parameterized ledger, not the complete QEPR predeclared trial census; no unbiased selection claims"},
        "simulation_policy": {"geometry": "transferred actual percentage stop/target/trail/breakeven distances", "entry": "next available 15m open plus direction-adjusted per-side slippage", "exit": "same v139 path-dependent engine and actual horizon", "unresolved": "data gaps have null return and null economic outcome availability", "independent_risk_geometry": "unavailable; not substituted"},
        "coverage_rule": {"primary_count": 20, "sensitivity_counts": [5, 50], "proposed_floor": 0.70, "gate_status": "descriptive only; formal inference gate remains closed"},
        "coverage_results": coverage, "reuse_index": reuse,
        "parallelism": {"deterministic_shards": SHARD_COUNT, "process_workers": workers, "numba_threads_per_worker": THREADS_PER_WORKER, "input_loading": "one parent scan; immutable arrays and strategy groups inherited by forked workers"},
        "shards": [{k: v for k, v in s.items() if k in ("shard_id", "config_count", "actual_trade_rows", "manifest_path", "manifest_sha256")} for s in shard_reports],
        "artifacts": artifacts, "totals": dict(totals), "elapsed_seconds": time.monotonic() - started,
        "production_equivalence": False, "statistical_inference": "not_run", "shared_capital_portfolio": "not_run", "output_root": str(output_root),
    }
    atomic_json(output_root / "run_manifest.json", manifest)
    return manifest


def parse_shard_range(value: str | None) -> list[int]:
    if not value:
        return list(range(SHARD_COUNT))
    out: set[int] = set()
    for part in value.split(","):
        if "-" in part:
            a, b = map(int, part.split("-", 1))
            out.update(range(a, b + 1))
        else:
            out.add(int(part))
    if not out or min(out) < 0 or max(out) >= SHARD_COUNT:
        raise ValueError("shard IDs must be in [0,79]")
    return sorted(out)


def main() -> None:
    global SHARED, THREADS_PER_WORKER
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--workers", type=int, default=8)
    parser.add_argument("--threads-per-worker", type=int, default=2)
    parser.add_argument("--shards", help="comma/range subset for the throughput benchmark; e.g. 0-7")
    parser.add_argument("--config-limit-per-shard", type=int, help="pilot only; use a separate output root")
    parser.add_argument("--resume", action="store_true", help="resume matching atomic config checkpoints")
    args = parser.parse_args()
    if not 1 <= args.workers <= 16 or not 1 <= args.threads_per_worker <= 8:
        parser.error("workers must be 1..16; threads per worker must be 1..8")
    THREADS_PER_WORKER = args.threads_per_worker
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    fingerprints = input_fingerprints()
    identity = digest("qepr.matched-control-run.v1", {"inputs": fingerprints, "protocol_sha256": PROTOCOL_HASH, "contract_sha256": sha_file(Path("research/contracts/qepr-simulation-artifact-v1.md"))})
    method_path = out / "methodology.json"
    method_obj = {"schema": "qepr.matched-control-methodology.v1", "input_identity": identity, "inputs": fingerprints, "methodology": PROTOCOL, "matching_protocol_sha256": PROTOCOL_HASH, "shard_count": SHARD_COUNT}
    if method_path.exists():
        if not args.resume or json.loads(method_path.read_text()) != method_obj:
            raise SystemExit(f"output exists; use --resume only with the exact same inputs/protocol: {out}")
    else:
        if any(out.iterdir()):
            raise SystemExit(f"output directory contains unrelated data: {out}")
        atomic_json(method_path, method_obj)
    start = time.monotonic()
    SHARED = load_immutable_inputs()  # exactly one source-ledger scan before workers fork
    shard_ids = parse_shard_range(args.shards)
    if args.shards and not args.resume:
        # A bounded benchmark is intentionally not published as a complete run.
        pass
    reports = []
    with ProcessPoolExecutor(max_workers=args.workers, mp_context=get_context("fork")) as pool:
        futures = {pool.submit(run_shard, shard_id, out, identity, fingerprints, args.config_limit_per_shard): shard_id for shard_id in shard_ids}
        for future in as_completed(futures):
            reports.append(future.result())
    reports.sort(key=lambda x: x["shard_id"])
    if len(shard_ids) < SHARD_COUNT or args.config_limit_per_shard is not None:
        print(json.dumps({"status": "benchmark_shards_complete_not_published", "output_root": str(out), "workers": args.workers, "threads_per_worker": args.threads_per_worker, "completed_shards": [x["shard_id"] for x in reports], "shard_reports": reports}, indent=2, sort_keys=True))
        return
    manifest = build_run_manifest(out, fingerprints, identity, reports, start, args.workers)
    print(json.dumps({"status": manifest["status"], "output_root": str(out), "workers": args.workers, "threads_per_worker": args.threads_per_worker, "configurations": manifest["totals"].get("configurations"), "actual_opportunities": manifest["totals"].get("actual_opportunities"), "controls_simulated": manifest["totals"].get("strict_controls_simulated", 0) + manifest["totals"].get("relaxed_controls_simulated", 0), "run_manifest_sha256": sha_file(out / "run_manifest.json")}, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
