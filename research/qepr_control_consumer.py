"""Read-only consumer validation for QEPR matched-control run artifacts."""
from __future__ import annotations

from dataclasses import dataclass, field
import gzip
import hashlib
import json
from pathlib import Path
from typing import Any, Iterator, Mapping


RUN_SCHEMA = "qepr.matched-control-run.v1"
PAIR_SCHEMA = "qepr.matched-control-pair.v1"


def sha256_file(path: Path) -> tuple[str, int]:
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(4 << 20), b""):
            size += len(chunk)
            digest.update(chunk)
    return digest.hexdigest(), size


@dataclass
class ConsumerReport:
    run_root: str
    manifest_sha256: str
    contract_sha256: str
    payload_files_verified: int = 0
    shard_manifests_verified: int = 0
    pair_rows_read: int = 0
    control_assignments_read: int = 0
    missing_actual_decision_times: int = 0
    missing_actual_feature_times: int = 0
    ambiguous_actual_dispositions: int = 0
    future_controls_vs_actual: int = 0
    issues: list[str] = field(default_factory=list)

    @property
    def import_accepted(self) -> bool:
        return not self.issues


def _safe_run_path(root: Path, raw: str, *, allow_absolute: bool = False) -> Path:
    path = Path(raw)
    if path.is_absolute():
        if not allow_absolute:
            raise ValueError(f"manifest path must be relative: {raw}")
        resolved = path.resolve()
    else:
        if ".." in path.parts:
            raise ValueError(f"manifest path escapes run root: {raw}")
        resolved = (root / path).resolve()
    if not resolved.is_relative_to(root.resolve()):
        raise ValueError(f"manifest path escapes run root: {raw}")
    return resolved


def load_bound_manifest(
    run_root: str | Path,
    *,
    expected_manifest_sha256: str,
    contract_path: str | Path,
    expected_contract_sha256: str,
    verify_payload_hashes: bool = True,
) -> tuple[dict[str, Any], ConsumerReport]:
    """Validate manifest and immutable file bindings without modifying inputs."""
    root = Path(run_root).resolve()
    manifest_path = root / "run_manifest.json"
    manifest_hash, _ = sha256_file(manifest_path)
    if manifest_hash != expected_manifest_sha256:
        raise ValueError("run manifest SHA-256 does not match accepted handover")
    contract_hash, _ = sha256_file(Path(contract_path).resolve())
    if contract_hash != expected_contract_sha256:
        raise ValueError("artifact contract SHA-256 does not match accepted handover")
    with manifest_path.open("r", encoding="utf-8") as stream:
        manifest = json.load(stream)
    if manifest.get("schema") != RUN_SCHEMA or manifest.get("status") != "complete":
        raise ValueError("unsupported or incomplete matched-control run manifest")
    contract_binding = manifest.get("artifact_contract", {})
    if contract_binding.get("sha256") != expected_contract_sha256:
        raise ValueError("run manifest is not bound to the expected artifact contract")
    if not isinstance(manifest.get("matching_protocol_sha256"), str):
        raise ValueError("manifest lacks matching protocol fingerprint")
    if len(manifest["matching_protocol_sha256"]) != 64:
        raise ValueError("matching protocol fingerprint must be SHA-256")
    protocol_bytes = json.dumps(
        manifest.get("methodology"), sort_keys=True, separators=(",", ":"),
        ensure_ascii=False, allow_nan=False,
    ).encode("utf-8")
    protocol_digest = hashlib.sha256(b"qepr.matching_protocol.v1\0" + protocol_bytes).hexdigest()
    if protocol_digest != manifest["matching_protocol_sha256"]:
        raise ValueError("matching protocol fingerprint does not bind serialized methodology")
    for name, dependency in manifest.get("inputs", {}).items():
        if (
            not isinstance(name, str)
            or not isinstance(dependency, dict)
            or not isinstance(dependency.get("path"), str)
            or not isinstance(dependency.get("bytes"), int)
            or not isinstance(dependency.get("sha256"), str)
            or len(dependency["sha256"]) != 64
        ):
            raise ValueError(f"invalid immutable input fingerprint: {name}")

    report = ConsumerReport(str(root), manifest_hash, contract_hash)
    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, list):
        raise ValueError("manifest artifacts must be a list")
    config_ids = [row.get("config_id") for row in artifacts]
    if len(set(config_ids)) != len(config_ids) or None in config_ids:
        raise ValueError("artifact config identities are absent or duplicated")
    if len(artifacts) != manifest.get("universe", {}).get("configuration_count"):
        raise ValueError("artifact catalog does not reconcile to declared configuration count")
    totals = manifest.get("totals", {})
    if sum(int(row.get("rows", -1)) for row in artifacts) != int(totals.get("strict_records", -1)) + int(totals.get("relaxed_records", -1)):
        raise ValueError("artifact row counts do not reconcile to strict/relaxed census totals")

    protocol = manifest["matching_protocol_sha256"]
    for artifact in artifacts:
        if not isinstance(artifact.get("rows"), int) or not isinstance(artifact.get("bytes"), int):
            raise ValueError("artifact manifest lacks row or byte count")
        path = _safe_run_path(root, artifact["path"])
        if verify_payload_hashes:
            digest, size = sha256_file(path)
            if digest != artifact.get("sha256") or size != artifact["bytes"]:
                raise ValueError(f"artifact hash/size mismatch: {artifact['path']}")
        if verify_payload_hashes:
            report.payload_files_verified += 1

    reuse = manifest.get("reuse_index", {})
    if not isinstance(reuse.get("rows"), int) or not isinstance(reuse.get("sha256"), str):
        raise ValueError("manifest lacks a bound control-reuse index")
    reuse_path = _safe_run_path(root, reuse["path"])
    if verify_payload_hashes:
        digest, size = sha256_file(reuse_path)
        if digest != reuse["sha256"] or size != reuse.get("bytes"):
            raise ValueError("control-reuse index hash/size mismatch")
    if verify_payload_hashes:
        report.payload_files_verified += 1

    for shard in manifest.get("shards", []):
        path = _safe_run_path(root, shard["manifest_path"], allow_absolute=True)
        digest, _ = sha256_file(path)
        if digest != shard.get("manifest_sha256"):
            raise ValueError(f"shard manifest hash mismatch: shard {shard.get('shard_id')}")
        report.shard_manifests_verified += 1

    geometry = manifest.get("simulation_policy", {})
    if not geometry.get("geometry") or not geometry.get("independent_risk_geometry"):
        raise ValueError("manifest lacks explicit control geometry provenance/limitation")
    if "transfer" not in geometry["geometry"].lower() or geometry["independent_risk_geometry"] != "unavailable; not substituted":
        raise ValueError("run geometry provenance is not explicit or claims unsupported independent geometry")
    if manifest.get("production_equivalence") is not False:
        report.issues.append("production equivalence must remain explicitly false for this legacy research run")
    return manifest, report


@dataclass
class PairArtifactAudit:
    rows: int = 0
    assignments: int = 0
    future_controls_vs_actual_entry: int = 0
    missing_actual_decision_time: int = 0
    missing_actual_feature_availability: int = 0
    ambiguous_actual_dispositions: int = 0
    errors: list[str] = field(default_factory=list)


def audit_pair_artifact(
    run_root: str | Path,
    manifest: Mapping[str, Any],
    artifact: Mapping[str, Any],
) -> PairArtifactAudit:
    """Stream one config artifact and validate its rows without retaining them."""
    result = PairArtifactAudit()
    seen_trials: set[str] = set()
    for row in iter_pair_records(run_root, artifact):
        result.rows += 1
        row_issues = validate_pair_record(row, manifest=manifest, config_id=str(artifact["config_id"]))
        fatal = [issue for issue in row_issues if not issue.startswith((
            "actual decision time unavailable", "actual feature availability unavailable"
        ))]
        result.errors.extend(fatal)
        if row.get("actual_decision_time_ms") is None:
            result.missing_actual_decision_time += 1
        if row.get("actual_max_feature_available_time_ms") is None:
            result.missing_actual_feature_availability += 1
        if row.get("actual_outcome_status") == "unresolved_or_invalid":
            result.ambiguous_actual_dispositions += 1
        trial_id = row.get("trial_id")
        if not isinstance(trial_id, str) or trial_id in seen_trials:
            result.errors.append("trial identity missing or duplicated within config artifact")
        else:
            seen_trials.add(trial_id)
        controls = row.get("control_assignments")
        if isinstance(controls, list):
            result.assignments += len(controls)
            actual_time = row.get("actual_decision_time_ms", row.get("actual_entry_time_ms"))
            result.future_controls_vs_actual_entry += sum(
                isinstance(control.get("control_decision_time_ms"), int)
                and isinstance(actual_time, int)
                and control["control_decision_time_ms"] > actual_time
                for control in controls
            )
    if result.rows != artifact.get("rows"):
        result.errors.append(f"row count {result.rows} != manifest count {artifact.get('rows')}")
    return result


def iter_pair_records(run_root: str | Path, artifact: Mapping[str, Any]) -> Iterator[dict[str, Any]]:
    root = Path(run_root).resolve()
    path = _safe_run_path(root, str(artifact["path"]))
    with gzip.open(path, "rt", encoding="utf-8") as stream:
        for line_number, line in enumerate(stream, 1):
            try:
                row = json.loads(line)
            except json.JSONDecodeError as exc:
                raise ValueError(f"invalid JSON at {path}:{line_number}") from exc
            if not isinstance(row, dict):
                raise ValueError(f"pair row is not an object at {path}:{line_number}")
            yield row


def validate_reuse_index(run_root: str | Path, manifest: Mapping[str, Any]) -> dict[str, int]:
    """Validate the compact reuse/overlap census and its assignment total."""
    root = Path(run_root).resolve()
    binding = manifest["reuse_index"]
    path = _safe_run_path(root, binding["path"])
    digest, size = sha256_file(path)
    if digest != binding.get("sha256") or size != binding.get("bytes"):
        raise ValueError("control reuse index hash/size mismatch")
    rows = 0
    total_uses = 0
    unique_keys: set[tuple[str, str]] = set()
    with gzip.open(path, "rt", encoding="utf-8") as stream:
        for line_number, line in enumerate(stream, 1):
            row = json.loads(line)
            mode = row.get("matching_mode")
            control_id = row.get("control_opportunity_id")
            uses = row.get("assignment_uses_across_config_trials")
            if mode not in ("strict", "relaxed") or not isinstance(control_id, str) or len(control_id) != 64:
                raise ValueError(f"invalid control reuse row at line {line_number}")
            if not isinstance(uses, int) or uses <= 0:
                raise ValueError(f"invalid control reuse count at line {line_number}")
            key = (mode, control_id)
            if key in unique_keys:
                raise ValueError(f"duplicate control reuse key at line {line_number}")
            unique_keys.add(key)
            rows += 1
            total_uses += uses
    expected_uses = int(manifest.get("totals", {}).get("strict_controls_simulated", 0)) + int(
        manifest.get("totals", {}).get("relaxed_controls_simulated", 0)
    )
    if rows != binding.get("rows") or total_uses != expected_uses:
        raise ValueError("control reuse index does not reconcile to manifest rows/assignment totals")
    return {"rows": rows, "assignment_uses": total_uses, "unique_control_mode_keys": len(unique_keys)}


def validate_pair_record(row: Mapping[str, Any], *, manifest: Mapping[str, Any], config_id: str) -> list[str]:
    """Validate one pair and retain explicit legacy-scope limitations as diagnostics."""
    issues: list[str] = []
    if row.get("schema") != PAIR_SCHEMA or row.get("config_id") != config_id:
        return ["pair schema/config binding mismatch"]
    for key in ("trial_id", "actual_opportunity_id", "event_id", "matching_protocol_sha256", "matching_mode", "assignment_status"):
        if row.get(key) is None:
            issues.append(f"missing required pair field {key}")
    if row.get("matching_protocol_sha256") != manifest.get("matching_protocol_sha256"):
        issues.append("pair matching protocol differs from bound manifest")
    if row.get("matching_mode") not in ("strict", "relaxed"):
        issues.append("unsupported matching mode")
    actual_status = row.get("actual_outcome_status")
    if actual_status == "resolved":
        if row.get("actual_net_return") is None or row.get("actual_outcome_available_time_ms") is None:
            issues.append("resolved actual lacks return or outcome availability")
    elif row.get("actual_net_return") is not None or row.get("actual_outcome_available_time_ms") is not None:
        issues.append("unresolved/invalid actual has fabricated return or outcome availability")
    if row.get("actual_decision_time_ms") is None:
        issues.append("actual decision time unavailable; causal actual-side timing cannot be validated")
    if row.get("actual_max_feature_available_time_ms") is None:
        issues.append("actual feature availability unavailable; causal actual-side timing cannot be validated")

    assignments = row.get("control_assignments")
    if not isinstance(assignments, list) or len(assignments) != row.get("assigned_control_count"):
        issues.append("control assignment count does not match embedded assignment rows")
        return issues
    seen_assignment: set[str] = set()
    seen_control: set[str] = set()
    for assignment in assignments:
        if not isinstance(assignment, Mapping):
            issues.append("control assignment must be an object")
            continue
        aid = assignment.get("control_assignment_id")
        cid = assignment.get("control_opportunity_id")
        if not isinstance(aid, str) or len(aid) != 64 or any(ch not in "0123456789abcdef" for ch in aid) or aid in seen_assignment:
            issues.append("control assignment identity missing, malformed, or duplicated")
        if not isinstance(cid, str) or len(cid) != 64 or any(ch not in "0123456789abcdef" for ch in cid) or cid in seen_control:
            issues.append("control opportunity identity missing or duplicated within draw")
        if isinstance(aid, str):
            seen_assignment.add(aid)
        if isinstance(cid, str):
            seen_control.add(cid)
        decision = assignment.get("control_decision_time_ms")
        available = assignment.get("control_max_feature_available_time_ms")
        if not isinstance(decision, int) or not isinstance(available, int) or available > decision:
            issues.append("control feature availability is missing or later than its own decision")
        actual_time = row.get("actual_decision_time_ms", row.get("actual_entry_time_ms"))
        if isinstance(decision, int) and isinstance(actual_time, int) and decision > actual_time:
            # C §7 allows this only in this run's explicitly retrospective scope.
            if not manifest.get("methodology", {}).get("retrospective_future_control_candidates_allowed"):
                issues.append("future-dated control not authorized by bound protocol")
        status = assignment.get("outcome_status")
        if not isinstance(status, str) or not status:
            issues.append("control outcome disposition missing")
        elif status == "resolved":
            if assignment.get("net_return") is None or assignment.get("outcome_available_time_ms") is None:
                issues.append("resolved control lacks return or outcome availability")
        elif assignment.get("net_return") is not None or assignment.get("outcome_available_time_ms") is not None:
            issues.append("unresolved control has fabricated return or outcome availability")
    return issues
