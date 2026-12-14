"""Memory-bounded Arrow/Parquet reader and vectorized QEPR outcome adapter.

The consumer reads explicit manifest-listed files in bounded record batches;
it never materializes a complete shard or converts the run to JSONL. Nullable
legacy outcome timestamps are normalized only for rows explicitly marked
unresolved, with a schema warning retained in the summary.
"""
from __future__ import annotations

from collections import Counter
from dataclasses import dataclass, field
from hashlib import sha256
import argparse
import json
from pathlib import Path
import sqlite3
from typing import Callable, Iterable, Mapping, Sequence

import numpy as np


CONTRACT_SHA256 = "13fb834a6a82cfc836f7065a66bd09e2b8004ef848f6c434d48191b42dd3c937"
DEFAULT_BATCH_SIZE = 65_536
UNRESOLVED = frozenset({"unresolved", "unresolved_gap", "unresolved_tail"})
RESOLVED = frozenset({"resolved", "simulated"})


@dataclass
class ConsumeSummary:
    batch_count: int = 0
    row_count: int = 0
    resolved_rows: int = 0
    unresolved_rows: int = 0
    status_counts: Counter[str] = field(default_factory=Counter)
    schema_warnings: Counter[str] = field(default_factory=Counter)
    maximum_batch_rows: int = 0


@dataclass(frozen=True)
class DailyPartial:
    """Compact batch partials for trade-weighted net expectancy only.

    These are not marked portfolio returns and must not be used for Sharpe or
    portfolio-risk inference when positions overlap.
    """

    config_ids: np.ndarray
    utc_day: np.ndarray
    net_pnl_sum: np.ndarray
    entry_notional_sum: np.ndarray
    resolved_trade_count: np.ndarray


def sha256_file(path: Path, chunk_bytes: int = 4 * 1024 * 1024) -> str:
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(chunk_bytes), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_manifest_binding(
    manifest_path: Path,
    *,
    registry_binding_path: Path | None = None,
    registry_path: Path | None = None,
    expected_contract_sha256: str = CONTRACT_SHA256,
) -> dict[str, object]:
    """Verify immutable metadata before scanning any outcome column.

    This checks the manifest and its compact trial/trade file entries. It does
    not silently bless a missing registry binding when one is required by the
    run contract; callers supply that path for registry-published artifacts.
    """
    raw_manifest = manifest_path.read_bytes()
    manifest = json.loads(raw_manifest)
    if manifest.get("markdown_contract_sha256") != expected_contract_sha256:
        raise ValueError("frozen QEPR contract hash mismatch")
    manifest_sha = sha256(raw_manifest).hexdigest()
    if registry_binding_path is None:
        default_binding = manifest_path.parent / "registry-binding.json"
        if default_binding.is_file():
            registry_binding_path = default_binding
        elif manifest.get("registry_lineage"):
            raise ValueError("registry-published manifest lacks registry-binding.json")
    if registry_binding_path is not None:
        binding = json.loads(registry_binding_path.read_text())
        if binding.get("manifest_sha256") != manifest_sha:
            raise ValueError("registry binding does not match manifest bytes")
        if binding.get("immutable") is not True:
            raise ValueError("registry binding is not immutable")
        if registry_path is not None:
            connection = sqlite3.connect(f"file:{registry_path.resolve()}?mode=ro", uri=True)
            try:
                artifact = connection.execute(
                    "SELECT content_hash, path, validation_status FROM artifacts WHERE id = ?",
                    (binding.get("registry_entry_id"),),
                ).fetchone()
                if artifact is None or artifact[0] != manifest_sha:
                    raise ValueError("registry artifact hash does not match manifest")
                if Path(artifact[1]).resolve() != manifest_path.resolve() or artifact[2] != "validated":
                    raise ValueError("registry path or validation status disagrees with manifest")
                linked = connection.execute(
                    "SELECT 1 FROM experiment_artifacts WHERE experiment_id = ? AND artifact_id = ?",
                    (binding.get("experiment_id"), binding.get("registry_entry_id")),
                ).fetchone()
                if linked is None:
                    raise ValueError("registry artifact is not linked to its experiment")
            finally:
                connection.close()

    base = manifest_path.parent
    files: list[tuple[str, str, int | None, int | None]] = []
    for kind in ("trial", "trade"):
        relative = manifest.get(f"{kind}_file")
        expected_hash = manifest.get(f"{kind}_sha256")
        if not relative or not expected_hash:
            continue
        path = (base / relative).resolve()
        if base.resolve() not in path.parents:
            raise ValueError("artifact path escapes manifest directory")
        if sha256_file(path) != expected_hash:
            raise ValueError(f"{kind} artifact content hash mismatch")
        expected_bytes = manifest.get(f"{kind}_bytes")
        if expected_bytes is not None and path.stat().st_size != expected_bytes:
            raise ValueError(f"{kind} artifact byte count mismatch")
        files.append((kind, str(path), manifest.get(f"{kind}_count"), expected_bytes))
    if not files:
        raise ValueError("manifest has no verifiable trial/trade file entries")
    return {
        "manifest_sha256": manifest_sha,
        "contract_sha256": expected_contract_sha256,
        "schema_versions": manifest.get("artifact_schema_versions", []),
        "verified_files": files,
        "evidence_class": manifest.get("evidence_class"),
        "selection_performed": manifest.get("selection_performed"),
    }


def iter_arrow_batches(
    files: Sequence[Path],
    *,
    format: str,
    columns: Sequence[str],
    batch_size: int = DEFAULT_BATCH_SIZE,
) -> Iterable[object]:
    """Yield bounded Parquet/Arrow IPC batches with scanner threading disabled.

    PyArrow is an optional runtime dependency. Import lazily so the validated
    NumPy fixtures can run in the QEPR environment even when only the batch
    kernel, not the columnar backend, is installed.
    """
    if not files or batch_size <= 0:
        raise ValueError("explicit files and a positive batch_size are required")
    try:
        import pyarrow.dataset as ds
    except ImportError as exc:
        raise RuntimeError("install PyArrow in the QEPR venv to scan columnar artifacts") from exc
    dataset = ds.dataset([str(path) for path in files], format=format)
    scanner = dataset.scanner(
        columns=list(columns),
        batch_size=batch_size,
        batch_readahead=1,
        fragment_readahead=1,
        use_threads=False,
    )
    yield from scanner.to_batches()


def arrow_batch_to_numpy(batch: object, columns: Sequence[str]) -> dict[str, np.ndarray]:
    """Convert only the selected, bounded Arrow columns to NumPy arrays."""
    schema = batch.schema
    result: dict[str, np.ndarray] = {}
    for name in columns:
        index = schema.get_field_index(name)
        if index < 0:
            continue
        array = batch.column(index)
        try:
            result[name] = np.asarray(array.to_numpy(zero_copy_only=False))
        except (AttributeError, TypeError, ValueError):
            # String/dictionary arrays are bounded by the current record batch.
            result[name] = np.asarray(array.to_pylist(), dtype=object)
    return result


def _array(columns: Mapping[str, np.ndarray], *names: str) -> np.ndarray | None:
    for name in names:
        if name in columns:
            return np.asarray(columns[name])
    return None


def _string_array(values: np.ndarray) -> np.ndarray:
    return np.asarray(["" if v is None else str(v) for v in values], dtype=str)


def _numeric_array(values: np.ndarray) -> np.ndarray:
    return np.asarray(values, dtype=np.float64)


def normalize_and_validate_batch(
    columns: Mapping[str, np.ndarray],
    *,
    record_kind: str,
) -> tuple[dict[str, np.ndarray], Counter[str]]:
    """Normalize only explicit unresolved nullable omissions and validate causality."""
    if record_kind not in {"trial", "trade"}:
        raise ValueError("record_kind must be trial or trade")
    if not columns:
        return {}, Counter()
    lengths = {len(value) for value in columns.values()}
    if len(lengths) != 1:
        raise ValueError("column lengths differ within record batch")
    n = lengths.pop()
    status_source = _array(columns, "status", "trial_disposition")
    if status_source is None:
        raise ValueError("status is required")
    status = _string_array(status_source)
    unresolved = np.isin(status, list(UNRESOLVED))
    resolved = np.isin(status, list(RESOLVED))
    warnings: Counter[str] = Counter()

    normalized = {name: np.asarray(value) for name, value in columns.items()}
    normalized["status"] = status
    decision_source = _array(columns, "decision_time_ms", "decision_available_time_ms")
    feature_source = _array(columns, "max_feature_available_time_ms", "available_time_ms", "decision_available_time_ms")
    if decision_source is None or feature_source is None:
        raise ValueError("decision and feature availability timestamps are required")
    decision = _numeric_array(decision_source)
    feature_available = _numeric_array(feature_source)
    if np.isnan(decision).any() or np.isnan(feature_available).any():
        raise ValueError("decision/feature timestamps may not be missing")
    if np.any(feature_available > decision):
        raise ValueError("feature was not available at decision time")
    normalized["decision_time_ms"] = decision
    normalized["max_feature_available_time_ms"] = feature_available

    # Historical schema omission is an adapter warning only when every affected
    # row is unresolved. A resolved outcome cannot be reconstructed as null.
    for timestamp in ("outcome_available_time_ms", "outcome_resolved_at_ms"):
        if timestamp not in columns:
            if record_kind == "trade" and np.any(resolved):
                raise ValueError(f"{timestamp} absent on a batch containing resolved outcomes")
            normalized[timestamp] = np.full(n, np.nan, dtype=np.float64)
            warnings[f"legacy_absent_nullable:{timestamp}"] += n
        else:
            normalized[timestamp] = _numeric_array(columns[timestamp])

    if record_kind == "trade":
        returns = _array(columns, "net_return", "net_pnl")
        if returns is None:
            if np.any(resolved):
                raise ValueError("resolved trade batch is missing net return/accounting")
        else:
            return_values = _numeric_array(returns)
            if np.any(unresolved & np.isfinite(return_values)):
                raise ValueError("unresolved outcome contains a fabricated finite return")
            normalized["net_return_or_pnl"] = return_values
        if np.any(resolved):
            for timestamp in ("outcome_available_time_ms", "outcome_resolved_at_ms"):
                values = normalized[timestamp]
                if np.any(resolved & ~np.isfinite(values)):
                    raise ValueError(f"resolved trade is missing {timestamp}")
                if np.any(resolved & (values < decision)):
                    raise ValueError(f"{timestamp} precedes decision time")
            pnl = _array(columns, "net_pnl")
            notional = _array(columns, "entry_notional")
            if pnl is None or notional is None:
                raise ValueError("resolved trade batch requires net_pnl and entry_notional")
            if np.any(resolved & ~np.isfinite(_numeric_array(pnl))):
                raise ValueError("resolved trade has non-finite net_pnl")
            if np.any(resolved & (~np.isfinite(_numeric_array(notional)) | (_numeric_array(notional) <= 0))):
                raise ValueError("resolved trade has invalid entry_notional")

    return normalized, warnings


def daily_trade_partial(batch: Mapping[str, np.ndarray]) -> DailyPartial:
    """Vectorize one batch into UTC-day/config numerator-denominator partials."""
    config = _array(batch, "config_id")
    exit_time = _array(batch, "outcome_resolved_at_ms", "exit_time_ms", "exit_fill_ms")
    pnl = _array(batch, "net_pnl")
    notional = _array(batch, "entry_notional")
    status = _array(batch, "status")
    if any(value is None for value in (config, exit_time, pnl, notional, status)):
        raise ValueError("daily trade aggregation requires config, outcome, PnL, notional and status")
    status_text = _string_array(status)
    resolved = np.isin(status_text, list(RESOLVED))
    time_values = _numeric_array(exit_time)
    pnl_values = _numeric_array(pnl)
    notional_values = _numeric_array(notional)
    keep = resolved & np.isfinite(time_values) & np.isfinite(pnl_values) & np.isfinite(notional_values)
    if np.any(resolved & ~keep):
        raise ValueError("resolved trade cannot be silently omitted from daily partials")
    if not np.any(keep):
        empty_str = np.asarray([], dtype=str)
        empty_i = np.asarray([], dtype=np.int64)
        empty_f = np.asarray([], dtype=np.float64)
        return DailyPartial(empty_str, empty_i, empty_f, empty_f, empty_i)
    day = np.floor_divide(time_values[keep].astype(np.int64), 86_400_000)
    config_text = _string_array(config[keep])
    keys = np.rec.fromarrays([config_text, day], names=("config_id", "utc_day"))
    unique, inverse = np.unique(keys, return_inverse=True)
    pnl_sum = np.bincount(inverse, weights=pnl_values[keep])
    notional_sum = np.bincount(inverse, weights=notional_values[keep])
    count = np.bincount(inverse).astype(np.int64, copy=False)
    return DailyPartial(
        unique["config_id"], unique["utc_day"].astype(np.int64, copy=False),
        pnl_sum, notional_sum, count,
    )


def consume_batches(
    batches: Iterable[object],
    *,
    columns: Sequence[str],
    record_kind: str,
    emit: Callable[[DailyPartial], None] | None = None,
) -> ConsumeSummary:
    """Validate and immediately emit each batch's compact daily partials."""
    summary = ConsumeSummary()
    for source in batches:
        mapped = source if isinstance(source, Mapping) else arrow_batch_to_numpy(source, columns)
        normalized, warnings = normalize_and_validate_batch(mapped, record_kind=record_kind)
        if not normalized:
            continue
        size = len(normalized["status"])
        status = normalized["status"]
        unresolved = np.isin(status, list(UNRESOLVED))
        resolved = np.isin(status, list(RESOLVED))
        summary.batch_count += 1
        summary.row_count += size
        summary.resolved_rows += int(np.count_nonzero(resolved))
        summary.unresolved_rows += int(np.count_nonzero(unresolved))
        summary.maximum_batch_rows = max(summary.maximum_batch_rows, size)
        summary.status_counts.update(dict(zip(*np.unique(status, return_counts=True))))
        summary.schema_warnings.update(warnings)
        if record_kind == "trade" and emit is not None:
            emit(daily_trade_partial(normalized))
    return summary


class DailyPartialParquetSink:
    """Append bounded per-batch daily numerator/denominator row groups atomically."""

    def __init__(self, output_path: Path) -> None:
        try:
            import pyarrow as pa
            import pyarrow.parquet as pq
        except ImportError as exc:
            raise RuntimeError("install PyArrow in the QEPR venv to write compact partials") from exc
        self._pa = pa
        self._output = output_path
        self._output.parent.mkdir(parents=True, exist_ok=True)
        self._staging = output_path.with_suffix(output_path.suffix + ".partial")
        if self._output.exists() or self._staging.exists():
            raise FileExistsError("refusing to overwrite daily partial output or stale staging file")
        self._schema = pa.schema([
            pa.field("config_id", pa.string(), nullable=False),
            pa.field("utc_day", pa.int64(), nullable=False),
            pa.field("net_pnl_sum", pa.float64(), nullable=False),
            pa.field("entry_notional_sum", pa.float64(), nullable=False),
            pa.field("resolved_trade_count", pa.int64(), nullable=False),
        ], metadata={b"qepr.partial_schema": b"qepr.daily-trade-partial.v1"})
        self._writer = pq.ParquetWriter(
            str(self._staging), self._schema, compression="zstd", use_dictionary=["config_id"]
        )
        self._closed = False

    def __call__(self, partial: DailyPartial) -> None:
        if len(partial.utc_day) == 0:
            return
        arrays = [
            self._pa.array(partial.config_ids, type=self._pa.string()),
            self._pa.array(partial.utc_day, type=self._pa.int64()),
            self._pa.array(partial.net_pnl_sum, type=self._pa.float64()),
            self._pa.array(partial.entry_notional_sum, type=self._pa.float64()),
            self._pa.array(partial.resolved_trade_count, type=self._pa.int64()),
        ]
        table = self._pa.Table.from_arrays(arrays, schema=self._schema)
        self._writer.write_table(table, row_group_size=table.num_rows)

    def close(self, *, commit: bool) -> None:
        if self._closed:
            return
        self._writer.close()
        self._closed = True
        if commit:
            with self._staging.open("rb") as stream:
                import os
                os.fsync(stream.fileno())
            self._staging.replace(self._output)
        else:
            self._staging.unlink(missing_ok=True)


def _columns_for(record_kind: str) -> list[str]:
    common = [
        "status", "trial_disposition", "decision_time_ms", "decision_available_time_ms",
        "available_time_ms", "max_feature_available_time_ms", "outcome_available_time_ms",
        "outcome_resolved_at_ms", "reason_code", "trial_id", "opportunity_id",
    ]
    if record_kind == "trial":
        return common
    return common + [
        "config_id", "trade_id", "net_pnl", "net_return", "entry_notional", "exit_time_ms",
        "exit_fill_ms", "exit_reason", "instrument", "timeframe", "segment_id",
    ]


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--registry-binding", type=Path)
    parser.add_argument("--registry", type=Path,
                        help="optional SQLite registry; opened read-only for entry verification")
    parser.add_argument("--record-kind", choices=("trial", "trade"), required=True)
    parser.add_argument("--format", choices=("parquet", "ipc"), required=True)
    parser.add_argument("--batch-size", type=int, default=DEFAULT_BATCH_SIZE)
    parser.add_argument("--daily-partials", type=Path,
                        help="separate Agent2 Parquet output for batch-level daily trade sums")
    args = parser.parse_args(argv)

    verification = verify_manifest_binding(
        args.manifest, registry_binding_path=args.registry_binding, registry_path=args.registry
    )
    manifest = json.loads(args.manifest.read_text())
    relative = manifest.get(f"{args.record_kind}_file")
    if not relative:
        raise SystemExit(f"manifest lacks {args.record_kind}_file")
    input_path = (args.manifest.parent / relative).resolve()
    if input_path.suffix.lower() in {".jsonl", ".json"}:
        raise SystemExit("large-run CLI accepts compact Parquet/IPC only; JSONL is sample-only")
    sink = DailyPartialParquetSink(args.daily_partials) if args.daily_partials else None
    try:
        batches = iter_arrow_batches(
            [input_path], format=args.format, columns=_columns_for(args.record_kind),
            batch_size=args.batch_size,
        )
        summary = consume_batches(
            batches, columns=_columns_for(args.record_kind), record_kind=args.record_kind,
            emit=sink if args.record_kind == "trade" else None,
        )
        expected_count = manifest.get(f"{args.record_kind}_count")
        if expected_count is not None and summary.row_count != expected_count:
            raise ValueError(
                f"{args.record_kind} census mismatch: expected {expected_count}, read {summary.row_count}"
            )
        if sink:
            sink.close(commit=True)
    except BaseException:
        if sink:
            sink.close(commit=False)
        raise
    report = {
        "schema": "qepr.agent2.batch-consumption.v1",
        "manifest_sha256": verification["manifest_sha256"],
        "contract_sha256": verification["contract_sha256"],
        "record_kind": args.record_kind,
        "batch_size_limit": args.batch_size,
        "arrow_threads": 0,
        "batch_count": summary.batch_count,
        "row_count": summary.row_count,
        "resolved_rows": summary.resolved_rows,
        "unresolved_rows": summary.unresolved_rows,
        "status_counts": dict(summary.status_counts),
        "schema_warnings": dict(summary.schema_warnings),
        "maximum_batch_rows": summary.maximum_batch_rows,
        "daily_trade_partials": str(args.daily_partials) if args.daily_partials else None,
        "daily_partial_semantics": "trade-weighted numerator/denominator only; not portfolio marks or Sharpe input",
    }
    print(json.dumps(report, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
