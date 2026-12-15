"""Bounded-memory adapter for QEPR matched-control fold-eligibility artifacts.

The adapter validates the immutable v2 producer run before projecting its
fold rows into explicit training, retrospective-evaluation, and excluded
partitions. Only ``eligible_training`` rows are exposed as fit/selection
labels. Evaluation rows are kept separate and can only be used for scoring.
This is exploratory data plumbing, not portfolio or inference acceptance.
"""
from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
from datetime import datetime, timezone
import gzip
import hashlib
import json
import math
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
from typing import Any, Mapping

CONTRACT_SHA256 = "c7df7507ad87fdefbee1a0dac1bcc61a9c2264bc01bf8abe83f8de4d5ab3c3ed"
FOLD_PROTOCOL_ID = "qepr-source-causal-walkforward-protocol-v2"
FOLD_PROTOCOL_SHA256 = "bfb08c27adbca3c35c31dbe30df100975e3b16c1a5b8f389fcaa38723f97e55f"
AGENT4_CROSSWALK_SHA256 = "d763bffe6fc2b95e16ed44bc59aac900130db237cc8c8a5422be78f6dc0199d7"
PURGE_RULE_ID = "exit_candle_close_available_before_eval_year_v1"
EMBARGO_RULE = "none_in_source_protocol"
ARTIFACT_RELATION = "fold_eligibility"
PARTITION_SCHEMA = "qepr.agent4-fold-ingestion-row.v1"
_HEX = frozenset("0123456789abcdef")


def _sha256(path: Path) -> tuple[str, int]:
    h = hashlib.sha256()
    size = 0
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(4 << 20), b""):
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def _atomic_json(path: Path, value: Mapping[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    payload = (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()
    tmp = path.with_name(path.name + ".tmp")
    with tmp.open("wb") as stream:
        stream.write(payload)
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(tmp, path)


def _safe_component(raw: str) -> str:
    if not raw or any(c not in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_.-" for c in raw):
        raise ValueError(f"unsafe fold_id path component: {raw!r}")
    return raw


def _utc_year_start_ms(year: int) -> int:
    return int(datetime(year, 1, 1, tzinfo=timezone.utc).timestamp() * 1000)


def _finite_number(value: object) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(float(value))


@dataclass(frozen=True)
class RowDisposition:
    partition: str
    reason: str


def classify_fold_row(row: Mapping[str, Any]) -> RowDisposition:
    """Validate row chronology and return its non-overlapping consumer lane."""
    try:
        year = int(row["eval_year"])
        cutoff = _utc_year_start_ms(year)
        end = _utc_year_start_ms(year + 1)
        start = int(row["training_window_start_ms"])
        evaluation_start = int(row["evaluation_start_ms"])
        evaluation_end = int(row["evaluation_end_ms"])
        stated_cutoff = int(row["purge_cutoff_ms"])
        decision = int(row["decision_ms"])
    except (KeyError, TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"missing or invalid fold timestamp/key: {exc}") from exc

    if row.get("fold_protocol_id") != FOLD_PROTOCOL_ID or row.get("fold_protocol_sha256") != FOLD_PROTOCOL_SHA256:
        raise ValueError("fold protocol identity/hash mismatch")
    if row.get("purge_rule_id") != PURGE_RULE_ID or stated_cutoff != cutoff:
        raise ValueError("purge rule/cutoff differs from frozen UTC Jan-1 protocol")
    if row.get("embargo_rule") != EMBARGO_RULE or row.get("embargo_duration_ms") is not None:
        raise ValueError("embargo must be explicitly none/null under frozen protocol")
    if evaluation_start != cutoff or evaluation_end != end:
        raise ValueError("evaluation interval is not the declared UTC decision year")
    months = row.get("window_months")
    if isinstance(months, bool) or not isinstance(months, int) or months not in (0, 12, 24, 36):
        raise ValueError("window_months is outside the frozen {0,12,24,36} grid")
    expected_scheme = "expanding" if months == 0 else "rolling"
    if row.get("fold_scheme") != expected_scheme:
        raise ValueError("fold scheme disagrees with window_months")
    if months == 0:
        expected_start = _utc_year_start_ms(2019)
    else:
        month_index = year * 12 - months
        start_year, month0 = divmod(month_index, 12)
        expected_start = int(datetime(start_year, month0 + 1, 1, tzinfo=timezone.utc).timestamp() * 1000)
    # The expanding start is protocol-defined as 2019-01-01 UTC.
    if start != expected_start:
        raise ValueError("training window start differs from frozen fold grid")
    if row.get("role") not in ("actual", "control"):
        raise ValueError("role must be actual or control")
    if not isinstance(row.get("outcome_id"), str) or len(row["outcome_id"]) != 64:
        raise ValueError("outcome_id must be a durable SHA-256 identity")
    if not isinstance(row.get("config_idx"), int) or isinstance(row.get("config_idx"), bool) or row["config_idx"] < 0:
        raise ValueError("config_idx must be a nonnegative catalog index")

    feature_available = row.get("feature_available_ms")
    if feature_available is not None:
        if not isinstance(feature_available, int) or feature_available > decision:
            raise ValueError("feature availability is after its decision")
    elif str(row.get("eligibility_status", "")).startswith("eligible"):
        raise ValueError("eligible row lacks feature availability")

    entry = row.get("entry_ms")
    exit_ms = row.get("causal_exit_ms")
    available = row.get("causal_outcome_available_ms")
    outcome_available = row.get("outcome_available_ms")
    net_return = row.get("causal_net_return")
    status = row.get("eligibility_status")
    if entry is not None and (not isinstance(entry, int) or entry < decision):
        raise ValueError("entry precedes its decision")
    if exit_ms is not None and entry is not None and exit_ms < entry:
        raise ValueError("exit precedes entry")
    if outcome_available != available:
        raise ValueError("causal and ordinary outcome availability disagree")

    before_training_window = decision < start
    in_training_decision = start <= decision < cutoff
    in_evaluation_decision = cutoff <= decision < end
    if not before_training_window and not in_training_decision and not in_evaluation_decision:
        raise ValueError("decision is outside both declared fold windows")

    if before_training_window:
        if status == "eligible_training":
            raise ValueError("out-of-window decision is marked eligible for training")
        if status not in ("resolved", "unresolved", "invalid", "missing_input", "missing_timestamp", "outside_training_window"):
            raise ValueError(f"unsupported pre-window disposition: {status!r}")
        if status in ("unresolved", "invalid", "missing_input", "missing_timestamp") and (available is not None or net_return is not None):
            raise ValueError("unresolved/invalid pre-window row carries an outcome label")
        return RowDisposition("excluded", str(row.get("eligibility_reason") or "outside_training_window"))

    if in_training_decision:
        is_training_label = status == "eligible_training"
        if is_training_label:
            if available is None or available >= cutoff or not _finite_number(net_return):
                raise ValueError("training label lacks resolved own outcome strictly before cutoff")
            if exit_ms is None or exit_ms + 900_000 != available:
                raise ValueError("training outcome availability is not causal 15m exit close")
            return RowDisposition("training", "eligible_training_strict_cutoff")
        if status == "eligible_evaluation":
            raise ValueError("evaluation disposition assigned to a pre-evaluation decision")
        if status == "outside_training_window":
            raise ValueError("in-window training decision is incorrectly marked outside_training_window")
        if status == "resolved":
            if available is None or not _finite_number(net_return) or exit_ms is None:
                raise ValueError("resolved in-window training row lacks its own complete outcome")
            if exit_ms < decision or exit_ms + 900_000 != available:
                raise ValueError("resolved in-window training outcome has invalid exit/availability chronology")
            if available < cutoff:
                raise ValueError("resolved pre-cutoff training outcome is not marked eligible_training")
            return RowDisposition("excluded", "outcome_available_at_or_after_purge_cutoff")
        if status in ("unresolved", "invalid", "missing_input", "missing_timestamp"):
            if available is not None or net_return is not None:
                raise ValueError("unresolved/invalid row carries an outcome label")
        else:
            raise ValueError(f"unsupported training disposition: {status!r}")
        if available is not None and available < cutoff and status in ("unresolved", "invalid", "missing_input", "missing_timestamp"):
            raise ValueError("resolved pre-cutoff outcome is marked unresolved/invalid")
        return RowDisposition("excluded", str(row.get("eligibility_reason") or status or "not_training_eligible"))

    if status == "eligible_training":
        raise ValueError("training disposition assigned to an evaluation decision")
    if status == "eligible_evaluation":
        if available is None or not _finite_number(net_return) or exit_ms is None:
            raise ValueError("evaluation score lacks resolved causal outcome")
        if exit_ms < decision or exit_ms + 900_000 != available:
            raise ValueError("evaluation exit/availability chronology is invalid")
        if exit_ms >= end or available > end:
            raise ValueError("evaluation outcome is not contained by the declared evaluation interval")
        return RowDisposition("evaluation", "eligible_evaluation_retrospective_only")
    if available is None and net_return is not None:
        raise ValueError("unavailable evaluation outcome carries a return")
    if status in ("unresolved", "invalid", "missing_input", "missing_timestamp") and (available is not None or net_return is not None):
        raise ValueError("unresolved/invalid evaluation row carries an outcome label")
    if status not in ("resolved", "unresolved", "invalid", "missing_input", "missing_timestamp", "outside_training_window"):
        raise ValueError(f"unsupported evaluation disposition: {status!r}")
    return RowDisposition("excluded", str(row.get("eligibility_reason") or status or "not_evaluation_eligible"))


def _validate_crosswalk(path: Path, expected_sha: str, source_catalog_sha: str,
                        global_manifest_sha: str) -> dict[str, Any]:
    digest, _ = _sha256(path)
    if digest != expected_sha:
        raise ValueError("validated Agent4 identity crosswalk hash mismatch")
    data = json.loads(path.read_text(encoding="utf-8"))
    if data.get("schema") != "qepr.catalog-crosswalk.identity-v1":
        raise ValueError("unsupported Agent4 catalog crosswalk schema")
    if data.get("source_catalog_sha256") != source_catalog_sha or data.get("target_catalog_sha256") != source_catalog_sha:
        raise ValueError("identity crosswalk catalogs do not match producer catalog fingerprint")
    if data.get("source_global_manifest_sha256") != global_manifest_sha:
        raise ValueError("identity crosswalk is bound to a different global universe manifest")
    if data.get("agent4_fold_protocol_sha256") != FOLD_PROTOCOL_SHA256:
        raise ValueError("identity crosswalk is bound to a different Agent4 fold protocol")
    if data.get("agent4_selected_config_ids_all_eligible") is not True:
        raise ValueError("crosswalk does not attest that selected config IDs are catalog eligible")
    if data.get("mapping") != "source.configurations.config_idx -> agent4.config_idx (identity; catalogs byte-identical by SHA-256)":
        raise ValueError("crosswalk does not declare the validated config_idx identity mapping")
    if data.get("eligible_catalog_rows") != data.get("unique_config_idx") or data.get("eligible_catalog_rows") != data.get("unique_config_id"):
        raise ValueError("crosswalk eligible catalog cardinality/uniqueness is not validated")
    validation = str(data.get("validation", ""))
    if not validation.startswith("PASS:") or not data.get("agent4_selected_rows_verified") or not data.get("agent4_selected_shards_verified"):
        raise ValueError("crosswalk lacks a successful selected-catalog validation")
    return data


def _consumer_validate(run_root: Path, manifest_sha: str, crosswalk_sha: str) -> dict[str, Any]:
    import importlib.util
    consumer_path = Path(__file__).with_name("qepr_control_global_v2_consumer.py")
    spec = importlib.util.spec_from_file_location("qepr_control_global_v2_consumer_for_fold_adapter", consumer_path)
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load pinned QEPR v2 artifact consumer")
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    report = module.validate_run(
        run_root,
        expected_manifest_sha256=manifest_sha,
        expected_contract_sha256=CONTRACT_SHA256,
        expected_source_identity_crosswalk_sha256=crosswalk_sha,
    )
    payload = asdict(report)
    payload["accepted"] = report.accepted
    if not report.accepted:
        raise ValueError("pinned v2 artifact consumer rejected input: " + "; ".join(report.issues[:8]))
    return payload


def _ensure_output_disjoint(run_root: Path, output_root: Path) -> None:
    """Prevent adapter outputs from mutating any part of immutable producer input."""
    if output_root == run_root or output_root.is_relative_to(run_root) or run_root.is_relative_to(output_root):
        raise ValueError("output_root must be a disjoint path tree from producer run_root")


def ingest_fold_artifact(
    run_root: str | Path,
    output_root: str | Path,
    *,
    expected_manifest_sha256: str,
    agent4_crosswalk_path: str | Path,
    expected_crosswalk_sha256: str,
    batch_rows: int = 50_000,
) -> dict[str, Any]:
    """Validate and resumably stage fold rows, then atomically emit fold JSONL.

    The SQLite stage is disk-backed and commits its source byte offset in the
    same transaction as each batch. An interrupted run resumes from that
    committed offset; final per-fold outputs are deterministic and replaced
    atomically. Producer inputs are read-only.
    """
    if batch_rows < 1:
        raise ValueError("batch_rows must be positive")
    root = Path(run_root).resolve()
    out = Path(output_root).resolve()
    _ensure_output_disjoint(root, out)
    out.mkdir(parents=True, exist_ok=True)
    manifest_path = root / "run_manifest.json"
    manifest_hash, _ = _sha256(manifest_path)
    if manifest_hash != expected_manifest_sha256:
        raise ValueError("run manifest SHA-256 differs from requested immutable input")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("contract_sha256") != CONTRACT_SHA256 or manifest.get("fold_protocol_sha256") != FOLD_PROTOCOL_SHA256:
        raise ValueError("producer manifest is not bound to the frozen contract/fold protocol")
    crosswalk_hash = str(manifest.get("source_causal_identity_crosswalk_sha256", ""))
    if expected_crosswalk_sha256 != AGENT4_CROSSWALK_SHA256 or crosswalk_hash != expected_crosswalk_sha256:
        raise ValueError("producer manifest does not bind the supplied identity crosswalk")
    crosswalk = _validate_crosswalk(
        Path(agent4_crosswalk_path).resolve(), expected_crosswalk_sha256,
        str(manifest.get("catalog_sha256", "")),
        str(manifest.get("global_universe_manifest_sha256", "")),
    )
    consumer_report = _consumer_validate(root, expected_manifest_sha256, expected_crosswalk_sha256)

    desc = manifest.get("artifacts", {}).get(ARTIFACT_RELATION)
    if not isinstance(desc, dict) or desc.get("schema") != "qepr.matched-control-fold-eligibility.v2":
        raise ValueError("manifest has no supported fold_eligibility relation")
    artifact_format = desc.get("format")
    if artifact_format not in ("jsonl", "jsonl.gz"):
        raise ValueError(f"unsupported fold_eligibility format: {artifact_format!r}")
    src = (root / str(desc.get("path", ""))).resolve()
    if not src.is_relative_to(root) or not src.is_file():
        raise ValueError("fold_eligibility path is missing or escapes producer run")
    free = os.statvfs(out)
    free_bytes = free.f_bavail * free.f_frsize
    if free_bytes < max(64 << 20, int(desc.get("size_bytes", 0)) * 2):
        raise OSError("insufficient disk for bounded SQLite staging (requires >=2x fold artifact bytes)")

    stage_path = out / ".fold-ingestion-stage.sqlite"
    checkpoint_path = out / "checkpoint.json"
    db = sqlite3.connect(stage_path)
    try:
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA synchronous=FULL")
        db.executescript("""
          CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS staged(line_no INTEGER PRIMARY KEY, fold_id TEXT NOT NULL, partition TEXT NOT NULL, row_json TEXT NOT NULL);
          CREATE INDEX IF NOT EXISTS staged_fold_order ON staged(fold_id,line_no);
        """)
        binding = {
            "manifest_sha256": expected_manifest_sha256,
            "fold_artifact_sha256": desc.get("sha256"),
            "crosswalk_sha256": expected_crosswalk_sha256,
            "adapter_schema": PARTITION_SCHEMA,
        }
        existing = db.execute("SELECT value FROM meta WHERE key='binding'").fetchone()
        if existing and json.loads(existing[0]) != binding:
            raise ValueError("staging DB is bound to different immutable inputs; refusing reuse")
        if not existing:
            if db.execute("SELECT COUNT(*) FROM staged").fetchone()[0]:
                raise ValueError("staging rows exist without a binding checkpoint")
            db.execute("INSERT INTO meta VALUES('binding',?)", (json.dumps(binding, sort_keys=True),))
            db.execute("INSERT INTO meta VALUES('offset','0')")
            db.execute("INSERT INTO meta VALUES('rows','0')")
            db.commit()
        offset = int(db.execute("SELECT value FROM meta WHERE key='offset'").fetchone()[0])
        count = int(db.execute("SELECT value FROM meta WHERE key='rows'").fetchone()[0])
        staged_count = int(db.execute("SELECT COUNT(*) FROM staged").fetchone()[0])
        if count != staged_count:
            raise ValueError("staging row count differs from durable checkpoint")

        pending: list[tuple[int, str, str, str]] = []
        line_no = count
        stream_factory = gzip.open if artifact_format == "jsonl.gz" else open
        with stream_factory(src, "rb") as stream:
            stream.seek(offset)
            while True:
                start = stream.tell()
                raw = stream.readline()
                if not raw:
                    break
                end_offset = stream.tell()
                if not raw.strip():
                    # Empty lines are invalid in a canonical producer relation.
                    raise ValueError(f"blank fold eligibility line at byte {start}")
                try:
                    row = json.loads(raw)
                except Exception as exc:
                    raise ValueError(f"invalid fold JSON at byte {start}: {exc}") from exc
                if not isinstance(row, dict):
                    raise ValueError(f"fold JSON at byte {start} is not an object")
                disposition = classify_fold_row(row)
                fold_id = _safe_component(str(row["fold_id"]))
                projected = {
                    "schema": PARTITION_SCHEMA,
                    "record_type": disposition.partition,
                    "record_reason": disposition.reason,
                    "outcome_id": row["outcome_id"],
                    "pair_id": row.get("pair_id"),
                    "assignment_id": row.get("assignment_id"),
                    "reuse_group_id": row.get("reuse_group_id"),
                    "role": row["role"],
                    "config_idx": row["config_idx"],
                    "source_row": row.get("source_row"),
                    "decision_ms": row["decision_ms"],
                    "feature_available_ms": row.get("feature_available_ms"),
                    "entry_ms": row.get("entry_ms"),
                    "causal_exit_ms": row.get("causal_exit_ms"),
                    "outcome_available_ms": row.get("causal_outcome_available_ms"),
                    "causal_net_return": row.get("causal_net_return") if disposition.partition != "excluded" else None,
                    "regime_state": row.get("regime_state"),
                    "source_stop_risk_fraction": row.get("source_stop_risk_fraction"),
                    "fold_id": fold_id,
                    "fold_scheme": row["fold_scheme"],
                    "eval_year": row["eval_year"],
                    "window_months": row["window_months"],
                    "training_window_start_ms": row["training_window_start_ms"],
                    "purge_cutoff_ms": row["purge_cutoff_ms"],
                    "evaluation_start_ms": row["evaluation_start_ms"],
                    "evaluation_end_ms": row["evaluation_end_ms"],
                    "fold_protocol_id": row["fold_protocol_id"],
                    "fold_protocol_sha256": row["fold_protocol_sha256"],
                    "eligibility_status": row["eligibility_status"],
                    "eligibility_reason": row.get("eligibility_reason"),
                }
                line_no += 1
                pending.append((line_no, fold_id, disposition.partition, json.dumps(projected, sort_keys=True, separators=(",", ":"), allow_nan=False)))
                if len(pending) >= batch_rows:
                    db.execute("BEGIN IMMEDIATE")
                    db.executemany("INSERT INTO staged VALUES(?,?,?,?)", pending)
                    db.execute("UPDATE meta SET value=? WHERE key='offset'", (str(end_offset),))
                    db.execute("UPDATE meta SET value=? WHERE key='rows'", (str(line_no),))
                    db.commit()
                    offset = end_offset
                    count = line_no
                    pending.clear()
                    _atomic_json(checkpoint_path, {**binding, "source_byte_offset": offset, "rows_committed": count})
            if pending:
                db.execute("BEGIN IMMEDIATE")
                db.executemany("INSERT INTO staged VALUES(?,?,?,?)", pending)
                db.execute("UPDATE meta SET value=? WHERE key='offset'", (str(stream.tell()),))
                db.execute("UPDATE meta SET value=? WHERE key='rows'", (str(line_no),))
                db.commit()
                offset = stream.tell()
                count = line_no
                pending.clear()
                _atomic_json(checkpoint_path, {**binding, "source_byte_offset": offset, "rows_committed": count})
        if count != int(desc.get("row_count", -1)):
            raise ValueError(f"staged rows {count} != manifest fold row_count {desc.get('row_count')}")
        if artifact_format == "jsonl" and offset != src.stat().st_size:
            raise ValueError("checkpoint byte offset does not reach end of immutable fold relation")

        # Deterministic, atomic per-fold partition materialization from disk.
        folds = [r[0] for r in db.execute("SELECT DISTINCT fold_id FROM staged ORDER BY fold_id")]
        fold_summaries = []
        all_counts = {k: 0 for k in ("training", "evaluation", "excluded")}
        for fold_id in folds:
            fold_id = _safe_component(fold_id)
            target = out / f"{fold_id}.jsonl"
            tmp = target.with_name(target.name + ".tmp")
            digest = hashlib.sha256()
            fold_counts = {k: 0 for k in all_counts}
            with tmp.open("wb") as stream:
                cursor = db.execute("SELECT partition,row_json FROM staged WHERE fold_id=? ORDER BY line_no", (fold_id,))
                for partition, row_json in cursor:
                    encoded = (row_json + "\n").encode("utf-8")
                    stream.write(encoded)
                    digest.update(encoded)
                    fold_counts[partition] += 1
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(tmp, target)
            for key, value in fold_counts.items():
                all_counts[key] += value
            fold_summaries.append({"fold_id": fold_id, "path": target.name, "rows": sum(fold_counts.values()),
                                   "partition_rows": fold_counts, "sha256": digest.hexdigest()})

        result = {
            "schema": "qepr.agent4-fold-ingestion-manifest.v1",
            "classification": "exploratory schema/identity/chronology adapter output; not strategy or inference acceptance",
            "producer_run_id": manifest.get("run_id"),
            "producer_coverage": manifest.get("coverage", {}).get("kind"),
            "complete_census": manifest.get("complete_census") is True,
            "producer_manifest_sha256": manifest_hash,
            "fold_eligibility_sha256": desc.get("sha256"),
            "contract_sha256": CONTRACT_SHA256,
            "fold_protocol_sha256": FOLD_PROTOCOL_SHA256,
            "agent4_crosswalk_sha256": expected_crosswalk_sha256,
            "agent4_eligible_catalog_rows": crosswalk["eligible_catalog_rows"],
            "consumer_validation": {"accepted": consumer_report["accepted"], "issues": consumer_report.get("issues", [])},
            "rows": all_counts,
            "folds": fold_summaries,
            "formal_inference_accepted": False,
            "portfolio_acceptance": False,
        }
        _atomic_json(out / "manifest.json", result)
        _atomic_json(checkpoint_path, {**binding, "source_byte_offset": offset, "rows_committed": count,
                                       "complete": True, "output_manifest_sha256": _sha256(out / "manifest.json")[0]})
        return result
    finally:
        db.close()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_root", type=Path)
    parser.add_argument("output_root", type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--crosswalk", type=Path, required=True)
    parser.add_argument("--crosswalk-sha256", required=True)
    parser.add_argument("--batch-rows", type=int, default=50_000)
    args = parser.parse_args(argv)
    try:
        result = ingest_fold_artifact(args.run_root, args.output_root,
            expected_manifest_sha256=args.manifest_sha256,
            agent4_crosswalk_path=args.crosswalk,
            expected_crosswalk_sha256=args.crosswalk_sha256,
            batch_rows=args.batch_rows)
        print(json.dumps(result, sort_keys=True))
        return 0
    except Exception as exc:
        print(json.dumps({"accepted": False, "error": str(exc)}, sort_keys=True))
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
