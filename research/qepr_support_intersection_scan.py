"""One-pass exact support intersections for frozen marked-panels-v3 groups.

Reads returns by bounded row batches, verifies the existing ragged-mask rows,
and emits common-calendar support diagnostics only. It never reads return
magnitudes into a strategy statistic or selects an inferential cohort.
"""
from __future__ import annotations

import argparse
import fcntl
import gzip
import hashlib
import json
import os
import tempfile
import time
from pathlib import Path

import numpy as np

from qepr_ragged_mask_index import PANEL_ROOT, OUTPUT_ROOT, load_row_mapping, sha256_file


def atomic_json(path: Path, payload: dict) -> None:
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", suffix=".tmp", dir=path.parent)
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump(payload, stream, sort_keys=True, separators=(",", ":"))
            stream.write("\n")
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(tmp_name, path)
        dir_fd = os.open(path.parent, os.O_DIRECTORY)
        try:
            os.fsync(dir_fd)
        finally:
            os.close(dir_fd)
    except BaseException:
        Path(tmp_name).unlink(missing_ok=True)
        raise


def intersect_packed(current: np.ndarray | None, mask: np.ndarray) -> np.ndarray:
    packed = np.packbits(np.asarray(mask, dtype=np.bool_), bitorder="little")
    if current is None:
        return packed
    np.bitwise_and(current, packed, out=current)
    return current


def summarize_packed(packed: np.ndarray, days: int) -> dict:
    bits = np.unpackbits(packed, bitorder="little")[:days].astype(bool, copy=False)
    valid = np.flatnonzero(bits)
    runs = int(np.count_nonzero(bits & ~np.r_[False, bits[:-1]]))
    return {
        "common_days": int(valid.size),
        "first_common_day_index": int(valid[0]) if valid.size else None,
        "last_common_day_index": int(valid[-1]) if valid.size else None,
        "common_segments": runs,
    }


def scan(panel_root: Path = PANEL_ROOT, index_root: Path = OUTPUT_ROOT,
         row_batch: int = 128) -> dict:
    if row_batch < 1:
        raise ValueError("row_batch must be positive")
    panel_path = panel_root / "panel_manifest.json"
    panel_sha = sha256_file(panel_path)
    validation_sha = sha256_file(panel_root / "final_panel_validation.json")
    panel = json.loads(panel_path.read_text())
    index_path = index_root / "mask-index-manifest.json"
    index_sha = sha256_file(index_path)
    index = json.loads(index_path.read_text())
    if index.get("panel_manifest_sha256") != panel_sha or index.get("config_rows") != panel.get("eligible_configurations"):
        raise RuntimeError("mask-index/panel binding mismatch")
    if len(index.get("shards", [])) != len(panel["shards"]):
        raise RuntimeError("mask-index shard census mismatch")

    index_root.mkdir(parents=True, exist_ok=True)
    lock_path = index_root / ".support-intersection-scan.lock"
    with lock_path.open("a+") as lock:
        try:
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as exc:
            raise RuntimeError("another support-intersection scanner owns this output") from exc

        source_sha = sha256_file(Path(__file__))
        identity = {"schema": "qepr-support-intersection-checkpoint-v1",
                    "panel_manifest_sha256": panel_sha,
                    "panel_validation_sha256": validation_sha,
                    "mask_index_manifest_sha256": index_sha,
                    "source_sha256": source_sha,
                    "calendar_days": int(panel["calendar_days"]),
                    "row_batch": row_batch}
        checkpoint_path = index_root / "support-intersection-checkpoint.json"
        progress_path = index_root / "support-intersection-progress.json"
        groups: dict[tuple, list] = {}
        completed_shards: list[dict] = []
        start_shard = 0
        if checkpoint_path.exists():
            checkpoint = json.loads(checkpoint_path.read_text())
            if any(checkpoint.get(k) != v for k, v in identity.items()):
                raise RuntimeError("support-intersection checkpoint fingerprint mismatch")
            start_shard = int(checkpoint.get("next_shard_index", -1))
            completed_shards = checkpoint.get("completed_shards", [])
            if start_shard != len(completed_shards) or not 0 <= start_shard <= len(panel["shards"]):
                raise RuntimeError("support-intersection checkpoint shard frontier is invalid")
            if checkpoint.get("configurations_processed") != sum(
                int(x["configurations"]) for x in completed_shards
            ):
                raise RuntimeError("support-intersection checkpoint row census mismatch")
            for sid, completed in enumerate(completed_shards):
                mask_file = index_root / f"shard-{sid:02d}-mask-signatures.jsonl.gz"
                manifest_file = index_root / f"shard-{sid:02d}-mask-manifest.json"
                shard = panel["shards"][sid]
                shard_dir = panel_root / f"shard-{sid:02d}"
                if (completed.get("shard_id") != sid
                        or completed.get("return_shard_sha256") != shard["return_sha256"]
                        or completed.get("configs_sha256") != shard["configs_sha256"]
                        or sha256_file(shard_dir / "returns.npy") != shard["return_sha256"]
                        or sha256_file(shard_dir / "configs.jsonl") != shard["configs_sha256"]
                        or completed.get("mask_manifest_sha256") != sha256_file(manifest_file)
                        or completed.get("mask_output_sha256") != sha256_file(mask_file)):
                    raise RuntimeError(f"completed shard input/output changed before resume: {sid}")
            packed_group_state = checkpoint.get("packed_groups", {})
            for group_key, payload in packed_group_state.items():
                groups[tuple(json.loads(group_key))] = [
                    np.frombuffer(bytes.fromhex(payload["packed_hex"]), dtype=np.uint8).copy(),
                    int(payload["configurations"]),
                ]

        rows_seen = sum(int(x["configurations"]) for x in completed_shards)
        for kind in ("source_family", "instrument_source_family"):
            if sum(int(value[1]) for key, value in groups.items() if key[0] == kind) != rows_seen:
                raise RuntimeError(f"resumed support-intersection group census mismatch: {kind}")
        started = time.time()
        for shard_index in range(start_shard, len(panel["shards"])):
            shard, index_shard = panel["shards"][shard_index], index["shards"][shard_index]
            sid = int(shard["shard_id"])
            if int(index_shard["shard_id"]) != sid:
                raise RuntimeError("mask-index shard order mismatch")
            shard_dir = panel_root / f"shard-{sid:02d}"
            meta = load_row_mapping(shard_dir / "configs.jsonl", shard["configs_sha256"], int(shard["config_count"]))
            matrix = np.load(shard_dir / "returns.npy", mmap_mode="r", allow_pickle=False)
            if matrix.shape != (int(shard["config_count"]), int(panel["calendar_days"])):
                raise RuntimeError(f"return matrix shape mismatch: shard {sid}")
            mask_file = index_root / f"shard-{sid:02d}-mask-signatures.jsonl.gz"
            mask_manifest = index_root / f"shard-{sid:02d}-mask-manifest.json"
            manifest = json.loads(mask_manifest.read_text())
            if (manifest.get("panel_manifest_sha256") != panel_sha
                    or manifest.get("return_shard_sha256") != shard["return_sha256"]
                    or manifest.get("metadata_sha256") != shard["configs_sha256"]
                    or manifest.get("output_sha256") != sha256_file(mask_file)):
                raise RuntimeError(f"mask-index shard dependency mismatch: {sid}")
            with gzip.open(mask_file, "rt", encoding="utf-8") as mask_stream:
                next_row = 0
                for first in range(0, matrix.shape[0], row_batch):
                    last = min(matrix.shape[0], first + row_batch)
                    valid_batch = np.isfinite(np.asarray(matrix[first:last]))
                    packed_batch = np.packbits(valid_batch, axis=1, bitorder="little")
                    for local in range(last - first):
                        row = first + local
                        record = json.loads(next(mask_stream))
                        if (record.get("schema") != "qepr-ragged-return-mask-row-v1"
                                or record.get("shard_id") != sid or record.get("row") != row
                                or record.get("panel_manifest_sha256") != panel_sha):
                            raise RuntimeError(f"mask row key/order mismatch: shard {sid} row {row}")
                        packed = packed_batch[local]
                        if hashlib.sha256(packed.tobytes()).hexdigest() != record.get("mask_sha256"):
                            raise RuntimeError(f"mask signature does not match returns: shard {sid} row {row}")
                        cfg = meta[row]
                        if (int(cfg["config_idx"]) != record.get("config_idx")
                                or cfg["config_id"] != record.get("config_id")
                                or int(valid_batch[local].sum()) != record.get("valid_days")):
                            raise RuntimeError(f"mask/config row crosswalk mismatch: shard {sid} row {row}")
                        global_key = (cfg["detector"], cfg["timeframe"], int(cfg["direction"]))
                        instrument_key = (cfg["symbol"], *global_key)
                        for kind, key in (("source_family", global_key), ("instrument_source_family", instrument_key)):
                            group_id = (kind, *key)
                            if group_id not in groups:
                                groups[group_id] = [packed.copy(), 0]
                            else:
                                intersect_packed(groups[group_id][0], valid_batch[local])
                            groups[group_id][1] += 1
                        rows_seen += 1
                        next_row += 1
                if next_row != int(shard["config_count"]) or mask_stream.read(1):
                    raise RuntimeError(f"mask row count mismatch for shard {sid}")

                completed_shards.append({
                    "shard_id": sid,
                    "return_shard_sha256": shard["return_sha256"],
                    "configs_sha256": shard["configs_sha256"],
                    "mask_manifest_sha256": sha256_file(mask_manifest),
                    "mask_output_sha256": sha256_file(mask_file),
                    "configurations": int(shard["config_count"]),
                })
                checkpoint = {
                    **identity,
                    "next_shard_index": shard_index + 1,
                    "configurations_processed": rows_seen,
                    "completed_shards": completed_shards,
                    "packed_groups": {
                        json.dumps(list(group_id), separators=(",", ":")): {
                            "packed_hex": packed.tobytes().hex(), "configurations": count,
                        }
                        for group_id, (packed, count) in groups.items()
                    },
                }
                atomic_json(checkpoint_path, checkpoint)
                progress = {
                    "schema": "qepr-support-intersection-progress-v1",
                    "panel_manifest_sha256": panel_sha,
                    "mask_index_manifest_sha256": index_sha,
                    "shards_completed": shard_index + 1,
                    "shards_total": len(panel["shards"]),
                    "configurations_processed": rows_seen,
                    "elapsed_seconds": time.time() - started,
                    "current_shard_id": sid,
                }
                atomic_json(progress_path, progress)

        if rows_seen != int(panel["eligible_configurations"]):
            raise RuntimeError(f"configuration census mismatch: {rows_seen}")
        days = int(panel["calendar_days"])
        support_groups = []
        for group_id, (packed, count) in sorted(groups.items()):
            kind, *key = group_id
            support_groups.append({"group_kind": kind, "group_key": list(key),
                                   "configurations": int(count), **summarize_packed(packed, days)})
        summary = {
        "schema": "qepr-support-intersection-scan-v1",
        "classification": "exact availability-support diagnostic only; no returns, inference, or selection",
        "panel_manifest_sha256": panel_sha,
        "mask_index_manifest_sha256": index_sha,
        "calendar_sha256": panel["calendar_sha256"],
        "calendar_days": days,
        "configurations": rows_seen,
        "support_group_count": len(support_groups),
        "source_family_group_count": sum(x["group_kind"] == "source_family" for x in support_groups),
        "instrument_source_family_group_count": sum(x["group_kind"] == "instrument_source_family" for x in support_groups),
        "groups_with_zero_common_days": sum(x["common_days"] == 0 for x in support_groups),
        "groups_with_nonzero_common_days": sum(x["common_days"] > 0 for x in support_groups),
        "support_groups": support_groups,
        "elapsed_seconds": time.time() - started,
        "interpretation": [
            "Intersection is exact for every configuration in each metadata-defined group, not a missingness correction.",
            "A nonzero intersection does not establish missing-at-random, stationarity, sufficient effective sample size, or valid joint-bootstrap calibration.",
            "Groups are reported exhaustively without a performance-based threshold; cohort-specific inference remains unapproved.",
        ],
    }
        out = index_root / "support-intersection-scan-v1.json"
        atomic_json(out, summary)
        checkpoint["complete"] = True
        checkpoint["summary_sha256"] = sha256_file(out)
        atomic_json(checkpoint_path, checkpoint)
        return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--panel-root", type=Path, default=PANEL_ROOT)
    parser.add_argument("--index-root", type=Path, default=OUTPUT_ROOT)
    parser.add_argument("--row-batch", type=int, default=128)
    args = parser.parse_args()
    print(json.dumps(scan(args.panel_root, args.index_root, args.row_batch), sort_keys=True), flush=True)
