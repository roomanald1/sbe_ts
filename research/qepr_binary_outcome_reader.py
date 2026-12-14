"""Read the frozen QEPR run's fixed-width outcomes without materializing shards.

The dtype is imported from Agent 1's authoritative producer/reader script; this
module adds read-only streaming and handover checks, not a new file schema.
"""
from __future__ import annotations

from collections import Counter
from dataclasses import dataclass
import hashlib
import importlib.util
import argparse
import json
import os
from pathlib import Path
import sqlite3
from typing import Iterator

import numpy as np


RUN_ROOT = Path("/home/ronnie/qepr/runs/historical-simulation-v1")
AUTHORITATIVE_SCRIPT = Path("/home/ronnie/qepr/scripts/qepr_full_sim_v1.py")
CONTRACT_SHA256 = "13fb834a6a82cfc836f7065a66bd09e2b8004ef848f6c434d48191b42dd3c937"
DEFAULT_BATCH_RECORDS = 1_000_000


def authoritative_dtype() -> np.dtype:
    """Return the producer's exact dtype and fail closed if its size changes."""
    spec = importlib.util.spec_from_file_location("qepr_authoritative_sim", AUTHORITATIVE_SCRIPT)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load authoritative simulation schema: {AUTHORITATIVE_SCRIPT}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    dtype = module.OUT_DTYPE
    if dtype.itemsize != 42:
        raise ValueError(f"unexpected authoritative outcome record size: {dtype.itemsize}")
    return dtype


OUT_DTYPE = authoritative_dtype()


def sha256_file(path: Path, chunk_bytes: int = 4 << 20) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(chunk_bytes), b""):
            h.update(block)
    return h.hexdigest()


def iter_record_batches(
    path: Path, *, batch_records: int = DEFAULT_BATCH_RECORDS, dtype: np.dtype = OUT_DTYPE
) -> Iterator[np.ndarray]:
    """Yield read-only mmap slices; memory is bounded by batch_records * 42."""
    if batch_records < 1:
        raise ValueError("batch_records must be positive")
    size = path.stat().st_size
    if size % dtype.itemsize:
        raise ValueError(f"binary shard size {size} is not divisible by record size {dtype.itemsize}")
    count = size // dtype.itemsize
    if count == 0:
        return
    mapped = np.memmap(path, mode="r", dtype=dtype, shape=(count,))
    for offset in range(0, count, batch_records):
        yield mapped[offset : min(offset + batch_records, count)]
    del mapped


@dataclass
class ShardSummary:
    records: int = 0
    status_counts: Counter[int] | None = None
    finite_net_returns: int = 0

    def __post_init__(self) -> None:
        if self.status_counts is None:
            self.status_counts = Counter()


def summarize_shard(path: Path, *, batch_records: int = DEFAULT_BATCH_RECORDS) -> ShardSummary:
    summary = ShardSummary()
    for batch in iter_record_batches(path, batch_records=batch_records):
        summary.records += len(batch)
        statuses, counts = np.unique(batch["status"], return_counts=True)
        summary.status_counts.update({int(k): int(v) for k, v in zip(statuses, counts)})
        summary.finite_net_returns += int(np.count_nonzero(np.isfinite(batch["net_return"])))
    return summary


def validate_handover(root: Path = RUN_ROOT) -> dict[str, object]:
    """Validate cheap authoritative census, catalog, checkpoint and byte-size gates.

    This intentionally does not hash the ~114 GB outcome set. It reports that
    output-fingerprint gate separately and awaits Agent 1's authoritative
    checksum/registry handover instead of duplicating that scan.
    """
    run = json.loads((root / "run_manifest.json").read_text())
    universe_path = root / "universe_manifest.json"
    universe = json.loads(universe_path.read_text())
    completion = json.loads((root / "completion.json").read_text())
    progress = json.loads((root / "progress.json").read_text())
    checks: dict[str, bool] = {}
    checks["universe_manifest_hash"] = sha256_file(universe_path) == run.get("universe_manifest_sha256") == completion.get("universe_manifest_sha256")
    checks["contract_hash"] = run.get("contract_sha256") == CONTRACT_SHA256
    checks["complete_zero_failures"] = (
        completion.get("status") == "complete"
        and progress.get("percentage_complete") == 100.0
        and not progress.get("failed_shard_ids")
        and progress.get("remaining_simulations") == 0
    )
    checks["completion_totals"] = (
        completion.get("simulations") == universe.get("total_simulations") == progress.get("completed_simulations")
        and completion.get("outcome_records") == universe.get("total_outcome_records") == progress.get("completed_outcome_records")
    )
    checks["record_layout"] = (
        run.get("artifact_format", {}).get("name") == "fixed-width little-endian binary records"
        and run.get("artifact_format", {}).get("record_bytes") == universe.get("record_bytes") == OUT_DTYPE.itemsize
        and list(map(tuple, run.get("artifact_format", {}).get("record_dtype", []))) == list(OUT_DTYPE.descr)
    )

    catalog = Path(run["catalog_path"])
    checks["catalog_hash"] = sha256_file(catalog) == run.get("catalog_sha256")
    db = sqlite3.connect(f"file:{catalog.resolve()}?mode=ro", uri=True)
    try:
        db.execute("PRAGMA query_only=ON")
        configs = db.execute(
            "SELECT COUNT(*), SUM(eligible), "
            "SUM(CASE WHEN eligible=1 THEN candidate_count ELSE 0 END), "
            "SUM(CASE WHEN eligible=1 THEN valid_count ELSE 0 END) FROM configurations"
        ).fetchone()
        groups = db.execute("SELECT COUNT(*), SUM(eligible) FROM groups").fetchone()
        checks["catalog_universe_counts"] = (
            tuple(configs[:2]) == (universe.get("candidate_configurations"), universe.get("eligible_configurations"))
            and tuple(groups) == (universe.get("groups"), universe.get("eligible_groups"))
            and configs[2] == universe.get("total_outcome_records")
            and configs[3] == universe.get("total_simulations")
        )
        by_shard = db.execute(
            "SELECT shard_idx, COUNT(*), SUM(candidate_count), SUM(valid_count) "
            "FROM configurations WHERE eligible=1 GROUP BY shard_idx ORDER BY shard_idx"
        ).fetchall()
    finally:
        db.close()

    shard_dir = root / "results" / "shards"
    per_shard_ok = len(by_shard) == len(universe["symbols"]) * universe["shards_per_symbol"]
    shard_summaries = []
    for shard_id, config_count, expected_records, expected_simulations in by_shard:
        prefix = f"part-{shard_id:04d}"
        checkpoint = json.loads((shard_dir / f"{prefix}.checkpoint.json").read_text())
        output = shard_dir / f"{prefix}.bin"
        byte_count = output.stat().st_size
        ok = (
            checkpoint.get("completed_configs") == config_count
            and checkpoint.get("completed_outcomes") == expected_records
            and checkpoint.get("completed_simulations") == expected_simulations
            and checkpoint.get("byte_offset") == byte_count == expected_records * OUT_DTYPE.itemsize
        )
        per_shard_ok &= ok
        shard_summaries.append({
            "shard_id": shard_id,
            "ok": ok,
            "expected_configs": config_count,
            "checkpoint_configs": checkpoint.get("completed_configs"),
            "expected_records": expected_records,
            "checkpoint_records": checkpoint.get("completed_outcomes"),
            "expected_simulations": expected_simulations,
            "checkpoint_simulations": checkpoint.get("completed_simulations"),
            "checkpoint_byte_offset": checkpoint.get("byte_offset"),
            "actual_file_bytes": byte_count,
        })
    checks["shard_checkpoint_catalog_and_byte_counts"] = per_shard_ok
    checks["output_fingerprints_published"] = bool(run.get("output_shards_sha256") or run.get("shard_manifest_sha256"))
    checks["registry_published"] = run.get("registry_publication", {}).get("status") not in {
        None, "", "run-local immutable manifests and dependencies frozen; shared-registry publication deferred until shard completion"
    }
    return {
        "schema": "qepr.agent2.binary-handover-preflight.v1",
        "run_manifest_sha256": sha256_file(root / "run_manifest.json"),
        "universe_manifest_sha256": sha256_file(universe_path),
        "completion_sha256": sha256_file(root / "completion.json"),
        "checks": checks,
        "metadata_census_valid": all(v for k, v in checks.items() if k not in {"output_fingerprints_published", "registry_published"}),
        "handover_complete": all(checks.values()),
        "outcome_format": run.get("artifact_format", {}).get("name"),
        "record_bytes": OUT_DTYPE.itemsize,
        "shards": shard_summaries,
        "projection": {k: universe.get(k) for k in (
            "groups", "eligible_groups", "candidate_configurations", "eligible_configurations",
            "total_simulations", "total_outcome_records", "projected_output_bytes"
        )},
        "unresolved_handover_items": [k for k, v in checks.items() if not v],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=RUN_ROOT)
    parser.add_argument("--batch-records", type=int, default=DEFAULT_BATCH_RECORDS)
    parser.add_argument("--scan-shard", type=int, help="optional full read-only status scan of one shard")
    parser.add_argument("--report", type=Path, help="write the compact preflight report to this separate path")
    args = parser.parse_args()
    report = validate_handover(args.root)
    if args.scan_shard is not None:
        if not report["handover_complete"]:
            raise SystemExit(
                "outcome scan blocked: combined base-plus-delta census, output fingerprints, "
                "and registry lineage have not passed handover validation"
            )
        shard = args.root / "results" / "shards" / f"part-{args.scan_shard:04d}.bin"
        summary = summarize_shard(shard, batch_records=args.batch_records)
        report["selected_shard_scan"] = {
            "shard_id": args.scan_shard,
            "records": summary.records,
            "status_counts": dict(summary.status_counts or {}),
            "finite_net_returns": summary.finite_net_returns,
            "batch_records_limit": args.batch_records,
        }
    encoded = json.dumps(report, sort_keys=True, indent=2)
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        temporary = args.report.with_suffix(args.report.suffix + ".partial")
        with temporary.open("w") as stream:
            stream.write(encoded + "\n")
            stream.flush()
            os.fsync(stream.fileno())
        temporary.replace(args.report)
    print(encoded)
    return 0 if report["metadata_census_valid"] else 2


if __name__ == "__main__":
    raise SystemExit(main())

