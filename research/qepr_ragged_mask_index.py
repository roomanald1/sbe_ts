"""Build a bounded-memory exact availability-mask index for marked-panel v3.

This is an inference-preparation artifact only. It neither imputes missing
returns nor treats invalid/unresolved dates as cash. Equal mask hashes identify
candidate rows with the same finite-return calendar for later groupwise method
research; they do not establish that observed-case inference is valid.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import os
import tempfile
import time
from collections import Counter, defaultdict
from pathlib import Path

import numpy as np


PANEL_ROOT = Path("/home/ronnie/qepr/agent2-validation/v1/marked-panels-v3")
OUTPUT_ROOT = Path("/home/ronnie/qepr/agent2-validation/v1/ragged-mask-index-v1")
EXPECTED_PANEL_MANIFEST_SHA256 = "277fa54685ef14f37e5efd1a69d1b57e6c39532b7d4a274ab1bbb0dff9e7f691"
EXPECTED_RUN_FINAL_VALIDATION_SHA256 = "6c32c3918b4dda07aac1bfe919993a9448ba63002ae785368d19ca2ffa991223"
EXPECTED_PANEL_VALIDATION_SHA256 = "6cdde36ef9fd022e32b557c13d810e0b512ac82a7b3ab3f1eed4b59290aa2d2d"
RUN_FINAL_VALIDATION = Path("/home/ronnie/qepr/runs/historical-simulation-v1/final_validation.json")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def signature(mask: np.ndarray) -> tuple[str, int, int | None, int | None, int]:
    """Return exact bit-mask hash and compact coverage geometry."""
    m = np.asarray(mask, dtype=np.bool_)
    packed = np.packbits(m, bitorder="little")
    idx = np.flatnonzero(m)
    runs = int(np.count_nonzero(m & ~np.r_[False, m[:-1]]))
    return (
        hashlib.sha256(packed.tobytes()).hexdigest(),
        int(m.sum()),
        int(idx[0]) if idx.size else None,
        int(idx[-1]) if idx.size else None,
        runs,
    )


def load_row_mapping(path: Path, expected_sha256: str, expected_rows: int) -> list[dict]:
    """Load explicit array row keys; metadata JSONL order is not array order."""
    rows: list[dict | None] = [None] * expected_rows
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for line in stream:
            digest.update(line)
            cfg = json.loads(line)
            row = int(cfg["row"])
            if row < 0 or row >= expected_rows or rows[row] is not None:
                raise RuntimeError(f"invalid or duplicate explicit row key {row}: {path}")
            rows[row] = cfg
    if digest.hexdigest() != expected_sha256:
        raise RuntimeError(f"config metadata hash mismatch: {path}")
    if any(cfg is None for cfg in rows):
        raise RuntimeError(f"config metadata row-key gap: {path}")
    return rows  # type: ignore[return-value]


def build(panel_root: Path = PANEL_ROOT, output_root: Path = OUTPUT_ROOT,
          row_batch: int = 128) -> dict:
    if row_batch < 1:
        raise ValueError("row_batch must be positive")
    manifest_path = panel_root / "panel_manifest.json"
    validation_path = panel_root / "final_panel_validation.json"
    manifest_sha = sha256_file(manifest_path)
    validation_sha = sha256_file(validation_path)
    run_validation_sha = sha256_file(RUN_FINAL_VALIDATION)
    if manifest_sha != EXPECTED_PANEL_MANIFEST_SHA256:
        raise RuntimeError("panel manifest fingerprint mismatch")
    if validation_sha != EXPECTED_PANEL_VALIDATION_SHA256:
        raise RuntimeError("panel final-validation fingerprint mismatch")
    if run_validation_sha != EXPECTED_RUN_FINAL_VALIDATION_SHA256:
        raise RuntimeError("historical simulation acceptance fingerprint mismatch")
    panel_manifest = json.loads(manifest_path.read_text())
    validation = json.loads(validation_path.read_text())
    builder_sha = sha256_file(Path(__file__))
    if (panel_manifest.get("schema") != "qepr-standalone-daily-return-panel-manifest-v3"
            or panel_manifest.get("classification") != "exploratory_historical_reconstruction"
            or validation.get("panel_manifest_sha256") != manifest_sha
            or panel_manifest.get("final_validation_sha256") != run_validation_sha
            or panel_manifest.get("eligible_configurations") != 727_931
            or panel_manifest.get("calendar_days") != 2_934):
        raise RuntimeError("panel contract or final validation is incompatible")

    output_root.mkdir(parents=True, exist_ok=True)
    mask_counts: Counter[str] = Counter()
    group_counts: dict[str, Counter[str]] = defaultdict(Counter)
    source_counts: Counter[str] = Counter()
    records = 0
    shard_output_manifests = []
    started = time.time()
    progress_path = output_root / "progress.json"

    def include_records(path: Path, expected_shard: dict) -> int:
        count = 0
        with gzip.open(path, "rt", encoding="utf-8") as stream:
            for line in stream:
                record = json.loads(line)
                if (record.get("schema") != "qepr-ragged-return-mask-row-v1"
                        or record.get("panel_manifest_sha256") != manifest_sha
                        or record.get("return_shard_sha256") != expected_shard["return_sha256"]
                        or record.get("shard_id") != expected_shard["shard_id"]):
                    raise RuntimeError(f"stale or mismatched mask row in {path}")
                mask_hash = record["mask_sha256"]
                key = f"{record['detector']}|{record['timeframe']}|{record['direction']}"
                mask_counts[mask_hash] += 1
                group_counts[key][mask_hash] += 1
                source_counts[str(record["detector"])] += 1
                count += 1
        if count != int(expected_shard["config_count"]):
            raise RuntimeError(f"row count mismatch for {path}: {count}")
        return count

    for shard_index, shard in enumerate(panel_manifest["shards"]):
        shard_id = int(shard["shard_id"])
        shard_dir = panel_root / f"shard-{shard_id:02d}"
        meta_path = shard_dir / "configs.jsonl"
        return_path = shard_dir / "returns.npy"
        target = output_root / f"shard-{shard_id:02d}-mask-signatures.jsonl.gz"
        shard_manifest_path = output_root / f"shard-{shard_id:02d}-mask-manifest.json"
        reusable = False
        if target.exists() and shard_manifest_path.exists():
            old = json.loads(shard_manifest_path.read_text())
            reusable = (
                old.get("schema") == "qepr-ragged-mask-shard-v1"
                and old.get("panel_manifest_sha256") == manifest_sha
                and old.get("return_shard_sha256") == shard["return_sha256"]
                and old.get("metadata_sha256") == shard["configs_sha256"]
                and old.get("builder_source_sha256") == builder_sha
                and old.get("rows") == int(shard["config_count"])
                and old.get("output_sha256") == sha256_file(target)
            )
        if reusable:
            rows = include_records(target, shard)
            shard_output_manifests.append({
                "shard_id": shard_id,
                "manifest_sha256": sha256_file(shard_manifest_path),
                "output_sha256": sha256_file(target),
                "rows": rows,
                "reused": True,
            })
        else:
            matrix = np.load(return_path, mmap_mode="r", allow_pickle=False)
            if (matrix.ndim != 2 or matrix.dtype != np.dtype("<f8")
                    or matrix.shape != (int(shard["config_count"]), int(panel_manifest["calendar_days"]))):
                raise RuntimeError(f"return shard shape/dtype mismatch: {return_path}")
            if return_path.stat().st_size < matrix.nbytes:
                raise RuntimeError(f"truncated return shard: {return_path}")
            row_configs = load_row_mapping(
                meta_path, shard["configs_sha256"], int(shard["config_count"])
            )
            fd, tmp_name = tempfile.mkstemp(prefix=f".mask-{shard_id:02d}.", suffix=".tmp", dir=output_root)
            os.close(fd)
            tmp = Path(tmp_name)
            shard_rows = 0
            try:
                with tmp.open("wb") as raw:
                    with gzip.GzipFile(fileobj=raw, mode="wb", mtime=0, compresslevel=6) as compressed:
                        import io
                        text = io.TextIOWrapper(compressed, encoding="utf-8", newline="")
                        for first in range(0, matrix.shape[0], row_batch):
                            last = min(matrix.shape[0], first + row_batch)
                            valid = np.isfinite(np.asarray(matrix[first:last]))
                            for local, mask in enumerate(valid):
                                row = first + local
                                cfg = row_configs[row]
                                mask_hash, n_valid, first_valid, last_valid, runs = signature(mask)
                                record = {
                                    "schema": "qepr-ragged-return-mask-row-v1",
                                    "shard_id": shard_id,
                                    "row": row,
                                    "config_idx": int(cfg["config_idx"]),
                                    "config_id": cfg["config_id"],
                                    "instrument": cfg["symbol"],
                                    "timeframe": cfg["timeframe"],
                                    "detector": cfg["detector"],
                                    "direction": int(cfg["direction"]),
                                    "mask_sha256": mask_hash,
                                    "calendar_days": int(matrix.shape[1]),
                                    "valid_days": n_valid,
                                    "invalid_days": int(matrix.shape[1] - n_valid),
                                    "first_valid_day_index": first_valid,
                                    "last_valid_day_index": last_valid,
                                    "valid_segments": runs,
                                    "daily_mark_dispositions_aggregate": cfg.get("daily_mark_dispositions", {}),
                                    "outcome_status_counts": cfg.get("outcome_status_counts", {}),
                                    "panel_manifest_sha256": manifest_sha,
                                    "return_shard_sha256": shard["return_sha256"],
                                }
                                text.write(json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n")
                                shard_rows += 1
                        text.flush()
                        text.detach()
                if shard_rows != int(shard["config_count"]):
                    raise RuntimeError(f"shard row count mismatch: {shard_id}")
                os.replace(tmp, target)
            except BaseException:
                tmp.unlink(missing_ok=True)
                raise
            shard_manifest = {
                "schema": "qepr-ragged-mask-shard-v1",
                "shard_id": shard_id,
                "panel_manifest_sha256": manifest_sha,
                "return_shard_sha256": shard["return_sha256"],
                "metadata_sha256": shard["configs_sha256"],
                "builder_source_sha256": builder_sha,
                "rows": shard_rows,
                "output_sha256": sha256_file(target),
            }
            tmp_manifest = shard_manifest_path.with_suffix(".json.tmp")
            tmp_manifest.write_text(json.dumps(shard_manifest, sort_keys=True, separators=(",", ":")) + "\n")
            os.replace(tmp_manifest, shard_manifest_path)
            rows = include_records(target, shard)
            shard_output_manifests.append({
                "shard_id": shard_id,
                "manifest_sha256": sha256_file(shard_manifest_path),
                "output_sha256": shard_manifest["output_sha256"],
                "rows": rows,
                "reused": False,
            })
        records += rows
        progress = {
            "schema": "qepr-ragged-mask-index-progress-v1",
            "panel_manifest_sha256": manifest_sha,
            "shards_completed": shard_index + 1,
            "shards_total": len(panel_manifest["shards"]),
            "config_rows_completed": records,
            "elapsed_seconds": time.time() - started,
            "current_shard_id": shard_id,
            "mask_shard_manifests": shard_output_manifests,
        }
        tmp_progress = progress_path.with_suffix(".json.tmp")
        tmp_progress.write_text(json.dumps(progress, sort_keys=True, separators=(",", ":")) + "\n")
        os.replace(tmp_progress, progress_path)

    summary = {
        "schema": "qepr-ragged-return-mask-index-v1",
        "classification": "exploratory_inference_preparation_only",
        "panel_manifest_sha256": manifest_sha,
        "final_panel_validation_sha256": validation_sha,
        "historical_simulation_final_validation_sha256": run_validation_sha,
        "builder_source_sha256": builder_sha,
        "contract_hash": panel_manifest["contract_hash"],
        "config_rows": records,
        "unique_exact_masks": len(mask_counts),
        "mask_frequency_quantiles": {
            str(q): int(np.quantile(np.fromiter(mask_counts.values(), dtype=np.int64), q))
            for q in (0.0, 0.5, 0.9, 0.99, 1.0)
        },
        "configurations_by_detector": dict(source_counts),
        "family_mask_group_counts": {
            key: {"configurations": int(sum(counts.values())),
                  "unique_masks": len(counts),
                  "largest_identical_mask_group": int(max(counts.values()))}
            for key, counts in sorted(group_counts.items())
        },
        "shards": shard_output_manifests,
        "interpretation": (
            "Mask equality is an exact observation-calendar grouping aid only. "
            "It does not justify MAR, remove unresolved/missing outcomes, or "
            "establish a common full-family estimand. No inference or strategy "
            "selection is performed."
        ),
    }
    summary_path = output_root / "mask-index-manifest.json"
    payload = json.dumps(summary, sort_keys=True, separators=(",", ":")) + "\n"
    tmp_summary = summary_path.with_suffix(".json.tmp")
    tmp_summary.write_text(payload)
    os.replace(tmp_summary, summary_path)
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--panel-root", type=Path, default=PANEL_ROOT)
    parser.add_argument("--output-root", type=Path, default=OUTPUT_ROOT)
    parser.add_argument("--row-batch", type=int, default=128)
    args = parser.parse_args()
    print(json.dumps(build(args.panel_root, args.output_root, args.row_batch), sort_keys=True), flush=True)
