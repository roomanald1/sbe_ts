"""Independent, bounded-memory consumer checks for QEPR matched-control v2.

This validates a producer artifact; it does not generate controls, certify
inference, or establish production equivalence. JSONL and JSONL.GZ are the
initial streaming formats supported by this consumer.
"""
from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
import calendar
import gzip
import hashlib
import json
import math
import argparse
from dataclasses import asdict
from pathlib import Path
import tempfile
import sqlite3
from typing import Any, Iterator, Mapping

CONTRACT_SHA256 = "c7df7507ad87fdefbee1a0dac1bcc61a9c2264bc01bf8abe83f8de4d5ab3c3ed"
FOLD_PROTOCOL_SHA256 = "bfb08c27adbca3c35c31dbe30df100975e3b16c1a5b8f389fcaa38723f97e55f"
RUN_SCHEMA = "qepr.matched-control-global-run.v2"
IDENTITY_ENCODING = "sha256-canonical-domain-preimage-wrapper.v1"
RELATION_SCHEMA = {
    "assignment": "qepr.matched-control-assignment.v2",
    "outcome": "qepr.matched-control-outcome.v2",
    "pair": "qepr.matched-control-pair.v2",
    "fold_eligibility": "qepr.matched-control-fold-eligibility.v2",
    "catalog_crosswalk": "qepr.configuration-catalog-crosswalk.v1",
    "identity_preimages": "qepr.identity-preimage.v1",
}
RELATION_REQUIRED = {
    "assignment": set("run_id opportunity_universe_id actual_opportunity_id control_opportunity_id assignment_id reuse_group_id protocol_id protocol_sha256 control_family family_method_version eligible_pool_id pool_size pool_sha256 segment_id stratum_id draw_index seed nested_rank requested_n assigned_n assignment_status assignment_reason geometry_provenance actual_geometry_id control_geometry_id source_references".split()),
    "outcome": set("outcome_id opportunity_id assignment_id reuse_group_id simulation_key configuration_id instrument timeframe detector_id direction control_family geometry_provenance actual_geometry_id control_geometry_id engine_fingerprint dataset_fingerprint cost_fingerprint decision_time_ms max_feature_available_time_ms entry_decision_time_ms entry_time_ms exit_decision_time_ms exit_time_ms outcome_available_time_ms outcome_status unresolved_reason net_return holding_bars exit_geometry_id segment_id source_row event_id".split()),
    "pair": set("pair_id assignment_id actual_outcome_id control_outcome_id control_family nested_rank pair_status pair_reason actual_outcome_available_time_ms control_outcome_available_time_ms signed_return_delta absolute_return_delta lineage_ids".split()),
    "fold_eligibility": set("fold_id fold_scheme eval_year window_months training_window_start_ms purge_cutoff_ms purge_rule_id embargo_rule embargo_duration_ms evaluation_start_ms evaluation_end_ms fold_protocol_id fold_protocol_sha256 outcome_id pair_id assignment_id reuse_group_id role config_idx source_row decision_ms feature_available_ms entry_ms causal_exit_ms outcome_available_ms causal_outcome_available_ms causal_net_return regime_state source_stop_risk_fraction eligibility_status eligibility_reason".split()),
    "catalog_crosswalk": set("configuration_id config_idx catalog_id catalog_sha256".split()),
    "identity_preimages": {"identity_id", "identity_domain", "canonical_preimage"},
}
ASSIGNMENT_STATES = {"assigned", "shortfall", "excluded_actual", "ineligible_candidate", "not_attempted"}
RESOLVED = {"resolved", "complete"}
UNRESOLVED = {"unresolved", "invalid", "missing_input", "missing_data", "not_resolved"}


def canonical_bytes(value: Any) -> bytes:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False).encode("utf-8")


def stable_digest(domain: str, preimage: Mapping[str, Any]) -> str:
    """Producer-compatible identity: SHA256(canonical {domain, preimage} wrapper)."""
    if not domain or "\0" in domain:
        raise ValueError("identity domain must be nonempty and contain no NUL")
    return hashlib.sha256(canonical_bytes({"domain": domain, "preimage": preimage})).hexdigest()


def _sha256(path: Path) -> tuple[str, int]:
    h = hashlib.sha256(); size = 0
    with path.open("rb") as f:
        for block in iter(lambda: f.read(4 << 20), b""):
            h.update(block); size += len(block)
    return h.hexdigest(), size


def _safe_path(root: Path, raw: str) -> Path:
    p = Path(raw)
    if p.is_absolute() or ".." in p.parts:
        raise ValueError(f"artifact path must be relative and contained: {raw}")
    result = (root / p).resolve()
    if not result.is_relative_to(root.resolve()):
        raise ValueError(f"artifact path escapes run root: {raw}")
    return result


def _records(path: Path) -> Iterator[dict[str, Any]]:
    opener = gzip.open if path.suffix == ".gz" else open
    with opener(path, "rt", encoding="utf-8") as f:
        for line_no, line in enumerate(f, 1):
            if not line.strip():
                continue
            try:
                row = json.loads(line, parse_constant=lambda x: (_ for _ in ()).throw(ValueError(x)))
            except Exception as e:
                raise ValueError(f"invalid JSONL at {path}:{line_no}: {e}") from e
            if not isinstance(row, dict):
                raise ValueError(f"record at {path}:{line_no} is not an object")
            yield row


@dataclass
class ConsumerReport:
    run_id: str
    manifest_sha256: str
    contract_sha256: str
    coverage_kind: str = "unknown"
    relation_rows: dict[str, int] = field(default_factory=dict)
    verified_artifacts: int = 0
    identity_checks: int = 0
    reuse_group_count: int = 0
    groups_with_reused_outcomes: int = 0
    reused_outcome_excess: int = 0
    issues: "IssueExamples" = field(default_factory=lambda: IssueExamples())

    @property
    def accepted(self) -> bool:
        return self.issues.total_count == 0

    @property
    def issue_count(self) -> int:
        return self.issues.total_count

    @property
    def formal_inference_accepted(self) -> bool:
        return False

    @property
    def production_equivalence_accepted(self) -> bool:
        return False


class IssueExamples(list[str]):
    """Bound diagnostic memory while counting every validation failure."""
    MAX_EXAMPLES = 100

    def __init__(self, iterable=()):
        super().__init__()
        self.total_count = 0
        for item in iterable:
            self.append(item)

    def append(self, item: str) -> None:
        self.total_count += 1
        if len(self) < self.MAX_EXAMPLES:
            super().append(item)


def _identity_check(row: Mapping[str, Any], field: str, report: ConsumerReport) -> None:
    """Check optional canonical preimage; digest-only identities need a manifest-bound collision table."""
    pre = row.get(field + "_preimage")
    if pre is not None:
        if not isinstance(pre, dict) or stable_digest(str(row.get(field + "_domain", "")), pre) != row.get(field):
            report.issues.append(f"{field}: canonical preimage digest mismatch")
        report.identity_checks += 1


def _required(row: Mapping[str, Any], relation: str, report: ConsumerReport, n: int) -> None:
    missing = RELATION_REQUIRED[relation] - row.keys()
    if missing:
        report.issues.append(f"{relation}[{n}]: missing fields {','.join(sorted(missing))}")
    identities = {
        "assignment": ("run_id", "opportunity_universe_id", "actual_opportunity_id", "assignment_id", "reuse_group_id", "protocol_id", "protocol_sha256", "control_family", "family_method_version", "eligible_pool_id", "pool_sha256", "segment_id", "stratum_id"),
        "outcome": ("outcome_id", "opportunity_id", "simulation_key", "configuration_id", "instrument", "timeframe", "detector_id", "engine_fingerprint", "dataset_fingerprint", "cost_fingerprint", "segment_id"),
        "pair": ("pair_id", "assignment_id", "actual_outcome_id", "control_family", "pair_status"),
        "fold_eligibility": ("fold_id", "fold_protocol_id", "fold_protocol_sha256", "outcome_id", "role", "eligibility_status"),
        "catalog_crosswalk": ("configuration_id", "catalog_id", "catalog_sha256"),
        "identity_preimages": ("identity_id", "identity_domain"),
    }[relation]
    for key in identities:
        if row.get(key) in (None, ""):
            report.issues.append(f"{relation}[{n}]: identity/lineage field {key} is null or empty")
    if relation == "assignment" and row.get("assignment_status") == "assigned" and not row.get("control_opportunity_id"):
        report.issues.append(f"{relation}[{n}]: assigned control identity is null")
    if relation == "pair" and row.get("pair_status") in {"resolved", "paired_resolved"} and not row.get("control_outcome_id"):
        report.issues.append(f"{relation}[{n}]: resolved pair lacks control outcome ID")


def _time(value: Any, label: str, report: ConsumerReport, where: str) -> int | None:
    if value is None:
        return None
    if not isinstance(value, int) or isinstance(value, bool) or value < 0:
        report.issues.append(f"{where}: {label} must be null or nonnegative integer epoch-ms")
        return None
    return value


def _valid_outcome(row: Mapping[str, Any], report: ConsumerReport, where: str) -> None:
    status = row.get("outcome_status")
    available = _time(row.get("outcome_available_time_ms"), "outcome_available_time_ms", report, where)
    decision = _time(row.get("decision_time_ms"), "decision_time_ms", report, where)
    feat = _time(row.get("max_feature_available_time_ms"), "max_feature_available_time_ms", report, where)
    entry_decision = _time(row.get("entry_decision_time_ms"), "entry_decision_time_ms", report, where)
    entry = _time(row.get("entry_time_ms"), "entry_time_ms", report, where)
    exit_decision = _time(row.get("exit_decision_time_ms"), "exit_decision_time_ms", report, where)
    exit_time = _time(row.get("exit_time_ms"), "exit_time_ms", report, where)
    if decision is not None and feat is not None and feat > decision:
        report.issues.append(f"{where}: feature availability is after decision")
    if entry_decision is not None and decision is not None and entry_decision < decision:
        report.issues.append(f"{where}: entry decision precedes signal decision")
    if entry is not None and entry_decision is not None and entry < entry_decision:
        report.issues.append(f"{where}: entry occurs before entry decision")
    if exit_decision is not None and entry is not None and exit_decision < entry:
        report.issues.append(f"{where}: exit decision precedes entry")
    if exit_time is not None and entry is not None and exit_time < entry:
        report.issues.append(f"{where}: exit precedes entry")
    if status in RESOLVED:
        if available is None or exit_time is None or not isinstance(row.get("net_return"), (int, float)) or isinstance(row.get("net_return"), bool) or not math.isfinite(float(row["net_return"])):
            report.issues.append(f"{where}: resolved outcome needs finite return, exit and availability")
        elif str(row.get("timeframe", "")).lower() in {"15m", "15min", "900s"} and available != exit_time + 900_000:
            report.issues.append(f"{where}: 15m availability must be exit candle open + 900000ms")
        if row.get("unresolved_reason") not in (None, ""):
            report.issues.append(f"{where}: resolved outcome has unresolved_reason")
    elif status in UNRESOLVED:
        if available is not None or row.get("net_return") is not None:
            report.issues.append(f"{where}: unresolved/invalid/missing outcome must have null availability and return")
        if not row.get("unresolved_reason"):
            report.issues.append(f"{where}: unresolved/invalid/missing outcome needs reason")
    else:
        report.issues.append(f"{where}: unknown outcome_status {status!r}")


def _family_provenance(row: Mapping[str, Any], report: ConsumerReport, where: str) -> None:
    """Validate family-specific geometry/recipe evidence without inventing it."""
    refs = row.get("source_references")
    evidence = row.get("family_evidence")
    if evidence is None and isinstance(refs, dict):
        evidence = refs.get("family_evidence")
    family = row.get("control_family")
    provenance = row.get("geometry_provenance")
    if not isinstance(evidence, dict):
        # A transferred control may reuse the exact immutable geometry object.
        # This is sufficient only when both sides bind the same geometry ID;
        # distinct transferred IDs still require explicit mapping evidence.
        if (family == "transferred_actual_geometry" and provenance == "transferred"
                and row.get("actual_geometry_id")
                and row.get("actual_geometry_id") == row.get("control_geometry_id")):
            return
        report.issues.append(f"{where}: family-specific geometry/recipe evidence absent")
        return
    def need(*keys):
        return all(evidence.get(k) is not None for k in keys)
    if family == "transferred_actual_geometry":
        valid = provenance == "transferred" and need("actual_geometry_id", "transfer_method_id")
        if valid and evidence.get("actual_geometry_id") != row.get("actual_geometry_id"):
            valid = False
        if not valid: report.issues.append(f"{where}: transferred geometry mapping/lineage invalid")
    elif family == "independent_control_geometry":
        valid = provenance == "independent" and need("control_geometry_id", "geometry_available_ms", "control_decision_ms", "construction_recipe_id")
        try: valid = valid and int(evidence["geometry_available_ms"]) <= int(evidence["control_decision_ms"])
        except (KeyError, TypeError, ValueError): valid = False
        if valid and evidence.get("control_geometry_id") != row.get("control_geometry_id"):
            valid = False
        if not valid: report.issues.append(f"{where}: independent control geometry is missing or noncausal")
    elif family == "delayed_entry":
        valid = need("delay_bars", "candidate_entry_idx", "delayed_entry_idx", "segment_start_idx", "segment_end_idx", "delayed_entry_available_ms", "control_decision_ms", "family_method_version")
        try:
            valid = valid and int(evidence["delay_bars"]) >= 1 and int(evidence["delayed_entry_idx"]) == int(evidence["candidate_entry_idx"]) + int(evidence["delay_bars"])
            valid = valid and int(evidence["segment_start_idx"]) <= int(evidence["candidate_entry_idx"]) <= int(evidence["delayed_entry_idx"]) < int(evidence["segment_end_idx"])
            valid = valid and int(evidence["delayed_entry_available_ms"]) >= int(evidence["control_decision_ms"])
        except (KeyError, TypeError, ValueError): valid = False
        if not valid: report.issues.append(f"{where}: delayed-entry rule/segment/availability invalid")
    elif family == "inverted_direction":
        try: valid = int(evidence["control_direction"]) == -int(evidence["actual_direction"])
        except (KeyError, TypeError, ValueError): valid = False
        valid = valid and provenance in {"independent", "transferred"} and bool(evidence.get("family_method_version"))
        if not valid: report.issues.append(f"{where}: inverted-direction evidence/provenance invalid")
    elif family == "randomized":
        valid = need("rng_algorithm", "rng_seed", "sampling_domain_id", "segment_id", "control_segment_id", "family_method_version")
        valid = valid and evidence.get("segment_id") == row.get("segment_id") == evidence.get("control_segment_id")
        if not valid: report.issues.append(f"{where}: randomized recipe crosses/omits segment provenance")
    elif family == "placebo":
        valid = need("placebo_recipe_id", "placebo_recipe_sha256", "max_feature_available_ms", "control_decision_ms", "family_method_version")
        try: valid = valid and int(evidence["max_feature_available_ms"]) <= int(evidence["control_decision_ms"])
        except (KeyError, TypeError, ValueError): valid = False
        if not valid: report.issues.append(f"{where}: placebo recipe or causal availability invalid")
    else:
        report.issues.append(f"{where}: unsupported control family {family!r}")


def validate_run(run_root: str | Path, *, expected_manifest_sha256: str | None = None,
                 contract_path: str | Path | None = None,
                 expected_contract_sha256: str = CONTRACT_SHA256,
                 expected_source_identity_crosswalk_sha256: str | None = None) -> ConsumerReport:
    """Stream and validate one immutable v2 artifact run; SQLite bounds RAM use."""
    root = Path(run_root).resolve()
    contract = Path(contract_path) if contract_path else Path(__file__).with_name("contracts") / "qepr-matched-control-global-v2.md"
    contract_hash, _ = _sha256(contract)
    if contract_hash != expected_contract_sha256 or expected_contract_sha256 != CONTRACT_SHA256:
        raise ValueError("consumer supports only its pinned v2 contract hash")
    manifest_path = root / "run_manifest.json"
    manifest_hash, _ = _sha256(manifest_path)
    if expected_manifest_sha256 and manifest_hash != expected_manifest_sha256:
        raise ValueError("run manifest hash does not match handoff")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    report = ConsumerReport(str(manifest.get("run_id", "")), manifest_hash, contract_hash)
    if manifest.get("schema") != RUN_SCHEMA or manifest.get("status") != "complete":
        report.issues.append("unsupported/incomplete run manifest schema/status")
    binding = manifest.get("contract", {})
    if binding.get("sha256") != contract_hash:
        report.issues.append("manifest contract binding mismatch")
    if not report.run_id:
        report.issues.append("manifest run_id absent")
    coverage = manifest.get("coverage", {})
    report.coverage_kind = str(coverage.get("kind", "unknown"))
    if coverage.get("kind") not in {"full_census", "exact_subset", "sampled"}:
        report.issues.append("coverage.kind must explicitly declare full_census/exact_subset/sampled")
    if coverage.get("kind") != "full_census" and not coverage.get("selection_recipe_sha256"):
        report.issues.append("subset/sample lacks deterministic selection recipe fingerprint")
    for key in ("opportunity_universe_id", "global_universe_manifest_sha256", "source_data_fingerprints", "source_causal_identity_crosswalk_sha256", "engine_fingerprint", "protocol_sha256", "fold_protocol_sha256", "code_revision", "dirty_state"):
        if key not in manifest:
            report.issues.append(f"manifest missing {key}")
    crosswalk_hash = manifest.get("source_causal_identity_crosswalk_sha256")
    if not isinstance(crosswalk_hash, str) or len(crosswalk_hash) != 64 or any(c not in "0123456789abcdef" for c in crosswalk_hash):
        report.issues.append("source-causal identity crosswalk must be bound by a full lowercase SHA-256")
    if expected_source_identity_crosswalk_sha256 and crosswalk_hash != expected_source_identity_crosswalk_sha256:
        report.issues.append("source-causal identity crosswalk differs from expected validated dependency")
    if manifest.get("fold_protocol_sha256") != FOLD_PROTOCOL_SHA256:
        report.issues.append("manifest fold protocol does not bind Agent4 source-causal v2 protocol")
    # Producer manifests name this field assignment_identity_encoding; accept
    # that explicit spelling (or the generic alias) only when its value
    # unambiguously declares the tested canonical wrapper encoding.
    identity_encoding = manifest.get("identity_encoding", manifest.get("assignment_identity_encoding"))
    accepted_identity_encodings = {
        IDENTITY_ENCODING,
        "sha256(canonical_json({domain,preimage})); producer and Agent2 consumer are aligned",
    }
    if identity_encoding not in accepted_identity_encodings:
        report.issues.append("manifest assignment identity encoding must bind the tested canonical domain/preimage wrapper")
    artifacts = manifest.get("artifacts")
    if not isinstance(artifacts, dict):
        report.issues.append("manifest artifacts map absent")
        return report
    required_names = set(RELATION_SCHEMA)
    if required_names - artifacts.keys():
        report.issues.append(f"manifest missing artifacts: {','.join(sorted(required_names-artifacts.keys()))}")
        return report
    for name in required_names:
        desc = artifacts[name]
        if not isinstance(desc, dict):
            report.issues.append(f"artifact {name} descriptor invalid"); continue
        if desc.get("schema") != RELATION_SCHEMA[name]:
            report.issues.append(f"artifact {name} schema mismatch")
        if desc.get("format") not in {"jsonl", "jsonl.gz"}:
            report.issues.append(f"artifact {name} format unsupported by streaming consumer")
        path = _safe_path(root, str(desc.get("path", "")))
        if not path.is_file():
            report.issues.append(f"artifact {name} missing: {path}"); continue
        digest, size = _sha256(path)
        if digest != desc.get("sha256") or size != desc.get("size_bytes"):
            report.issues.append(f"artifact {name} size/hash mismatch"); continue
        report.verified_artifacts += 1
    if report.issues:
        return report

    # Validation scratch is outside the immutable producer run directory.
    tmp = tempfile.TemporaryDirectory(prefix="qepr-v2-consumer-")
    db_path = Path(tmp.name) / "validation.sqlite"
    db = sqlite3.connect(db_path)
    try:
        db.executescript("""
          PRAGMA journal_mode=OFF;
          PRAGMA synchronous=OFF;
          CREATE TABLE assignment(row_id INTEGER PRIMARY KEY, id TEXT, actual TEXT, control TEXT, family TEXT, family_method TEXT, protocol TEXT, segment TEXT, stratum TEXT, pool TEXT, pool_hash TEXT, seed INTEGER, rank INTEGER, requested INTEGER, draw INTEGER, status TEXT, reuse TEXT, geometry TEXT);
          CREATE TABLE outcome(id TEXT PRIMARY KEY, opportunity TEXT, status TEXT, available INTEGER, ret REAL, config TEXT, simulation_key TEXT, reuse TEXT, decision INTEGER, feature_available INTEGER, entry INTEGER, exit_time INTEGER);
          CREATE TABLE pair(id TEXT PRIMARY KEY, assignment TEXT, actual_outcome TEXT, control_outcome TEXT, rank INTEGER, family TEXT, actual_available INTEGER, control_available INTEGER, delta REAL, abs_delta REAL, status TEXT, reason TEXT);
          CREATE TABLE crosswalk(configuration TEXT PRIMARY KEY, config_idx INTEGER UNIQUE);
          CREATE TABLE fold_seen(outcome TEXT, fold TEXT, role TEXT, pair TEXT, assignment TEXT, config_idx INTEGER, decision INTEGER, feature_available INTEGER, entry INTEGER, exit_time INTEGER, available INTEGER, net REAL, PRIMARY KEY(outcome,fold,role));
          CREATE TABLE identity_preimages(id TEXT PRIMARY KEY, domain TEXT, preimage TEXT);
          CREATE UNIQUE INDEX assignment_nested_slot ON assignment(actual,protocol,family,family_method,segment,stratum,seed,requested,rank);
        """)
        counts = {}
        for relation in RELATION_SCHEMA:
            desc = artifacts[relation]; path = _safe_path(root, desc["path"])
            count = 0
            for count, row in enumerate(_records(path), 1):
                where = f"{relation}[{count}]"
                _required(row, relation, report, count)
                if relation == "assignment":
                    state = row.get("assignment_status"); control = row.get("control_opportunity_id")
                    if state not in ASSIGNMENT_STATES:
                        report.issues.append(f"{where}: invalid assignment status")
                    if (state == "assigned") != (control is not None):
                        report.issues.append(f"{where}: only assigned rows may carry control ID; shortfall stays assignment disposition")
                    if state == "assigned" and (row.get("assigned_n", 0) < 1 or row.get("pool_size", 0) < 1):
                        report.issues.append(f"{where}: assigned row has empty pool/count")
                    if row.get("requested_n") not in (5, 20, 50) or not isinstance(row.get("nested_rank"), int) or not 1 <= row["nested_rank"] <= row.get("requested_n", 0):
                        report.issues.append(f"{where}: request must be 5/20/50 and draw rank within request")
                    if row.get("geometry_provenance") not in {"transferred", "independent", "randomized", "placebo"}:
                        report.issues.append(f"{where}: invalid geometry provenance")
                    if row.get("protocol_sha256") != manifest.get("protocol_sha256"):
                        report.issues.append(f"{where}: assignment protocol fingerprint differs from manifest")
                    if state == "shortfall" and not row.get("assignment_reason"):
                        report.issues.append(f"{where}: shortfall requires explicit reason")
                    _family_provenance(row, report, where)
                    refs = row.get("source_references")
                    if not isinstance(refs, dict) or not isinstance(refs.get("actual"), dict) or not isinstance(refs.get("control"), dict):
                        report.issues.append(f"{where}: immutable actual/control source references are required")
                    elif refs.get("identity_crosswalk_sha256") not in (None, crosswalk_hash):
                        report.issues.append(f"{where}: source reference crosswalk differs from manifest-bound identity crosswalk")
                    try:
                        db.execute("INSERT INTO assignment(id,actual,control,family,family_method,protocol,segment,stratum,pool,pool_hash,seed,rank,requested,draw,status,reuse,geometry) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)", (row.get("assignment_id"), row.get("actual_opportunity_id"), control, row.get("control_family"), row.get("family_method_version"), row.get("protocol_sha256"), row.get("segment_id"), row.get("stratum_id"), row.get("eligible_pool_id"), row.get("pool_sha256"), row.get("seed"), row.get("nested_rank"), row.get("requested_n"), row.get("draw_index"), state, row.get("reuse_group_id"), row.get("geometry_provenance")))
                    except sqlite3.IntegrityError:
                        report.issues.append(f"{where}: duplicate assignment slot")
                    _identity_check(row, "assignment_id", report)
                elif relation == "outcome":
                    _valid_outcome(row, report, where)
                    if row.get("engine_fingerprint") != manifest.get("engine_fingerprint"):
                        report.issues.append(f"{where}: engine fingerprint differs from manifest")
                    try:
                        db.execute("INSERT INTO outcome VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", (row.get("outcome_id"), row.get("opportunity_id"), row.get("outcome_status"), row.get("outcome_available_time_ms"), row.get("net_return"), row.get("configuration_id"), row.get("simulation_key"), row.get("reuse_group_id"), row.get("decision_time_ms"), row.get("max_feature_available_time_ms"), row.get("entry_time_ms"), row.get("exit_time_ms")))
                    except sqlite3.IntegrityError:
                        report.issues.append(f"{where}: duplicate outcome_id")
                    _identity_check(row, "outcome_id", report); _identity_check(row, "simulation_key", report)
                elif relation == "pair":
                    try:
                        db.execute("INSERT INTO pair VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", (row.get("pair_id"), row.get("assignment_id"), row.get("actual_outcome_id"), row.get("control_outcome_id"), row.get("nested_rank"), row.get("control_family"), row.get("actual_outcome_available_time_ms"), row.get("control_outcome_available_time_ms"), row.get("signed_return_delta"), row.get("absolute_return_delta"), row.get("pair_status"), row.get("pair_reason")))
                    except sqlite3.IntegrityError:
                        report.issues.append(f"{where}: duplicate pair_id")
                    if not isinstance(row.get("pair_status"), str) or not row["pair_status"]:
                        report.issues.append(f"{where}: pair disposition missing")
                    _identity_check(row, "pair_id", report)
                elif relation == "catalog_crosswalk":
                    if not isinstance(row.get("config_idx"), int) or row["config_idx"] < 0:
                        report.issues.append(f"{where}: config_idx must be nonnegative integer")
                    try: db.execute("INSERT INTO crosswalk VALUES(?,?)", (row.get("configuration_id"), row.get("config_idx")))
                    except sqlite3.IntegrityError: report.issues.append(f"{where}: duplicate/non-bijective catalog mapping")
                    if row.get("catalog_sha256") != manifest.get("catalog_sha256"):
                        report.issues.append(f"{where}: catalog fingerprint mismatch")
                elif relation == "identity_preimages":
                    pre = row.get("canonical_preimage")
                    domain = row.get("identity_domain")
                    digest = stable_digest(domain, pre) if isinstance(domain, str) and isinstance(pre, dict) else None
                    if digest != row.get("identity_id"):
                        report.issues.append(f"{where}: identity digest does not match canonical preimage")
                    try: db.execute("INSERT INTO identity_preimages VALUES(?,?,?)", (row.get("identity_id"), domain, canonical_bytes(pre).decode("utf-8")))
                    except sqlite3.IntegrityError: report.issues.append(f"{where}: duplicate identity-table key")
                elif relation == "fold_eligibility":
                    try: db.execute("INSERT INTO fold_seen VALUES(?,?,?,?,?,?,?,?,?,?,?,?)", (row.get("outcome_id"), row.get("fold_id"), row.get("role"), row.get("pair_id"), row.get("assignment_id"), row.get("config_idx"), row.get("decision_ms"), row.get("feature_available_ms"), row.get("entry_ms"), row.get("causal_exit_ms"), row.get("causal_outcome_available_ms"), row.get("causal_net_return")))
                    except sqlite3.IntegrityError: report.issues.append(f"{where}: duplicate outcome/fold/role eligibility")
                    if row.get("fold_protocol_sha256") != FOLD_PROTOCOL_SHA256:
                        report.issues.append(f"{where}: fold protocol hash mismatch")
                    year = row.get("eval_year")
                    try:
                        cutoff = int(datetime(int(year),1,1,tzinfo=timezone.utc).timestamp()*1000)
                        end = int(datetime(int(year)+1,1,1,tzinfo=timezone.utc).timestamp()*1000)
                    except Exception:
                        report.issues.append(f"{where}: invalid eval_year"); continue
                    if row.get("purge_cutoff_ms") != cutoff or row.get("purge_rule_id") != "exit_candle_close_available_before_eval_year_v1":
                        report.issues.append(f"{where}: purge cutoff/rule mismatch")
                    if row.get("embargo_rule") != "none_in_source_protocol" or row.get("embargo_duration_ms") is not None:
                        report.issues.append(f"{where}: embargo must be explicitly none/null per frozen protocol")
                    if row.get("evaluation_start_ms") != cutoff or row.get("evaluation_end_ms") != end:
                        report.issues.append(f"{where}: evaluation bounds must be UTC decision-year interval")
                    months = row.get("window_months")
                    if months not in (0,12,24,36):
                        report.issues.append(f"{where}: window_months is outside frozen Agent4 grid")
                    elif months:
                        month_index = int(year) * 12 - months
                        start_year, month0 = divmod(month_index, 12)
                        expected_start = int(datetime(start_year, month0+1, 1, tzinfo=timezone.utc).timestamp()*1000)
                        if row.get("training_window_start_ms") != expected_start:
                            report.issues.append(f"{where}: rolling training-window start differs from frozen month window")
                    decision = row.get("decision_ms"); fa = row.get("feature_available_ms"); oa = row.get("causal_outcome_available_ms")
                    if fa is not None and decision is not None and fa > decision:
                        report.issues.append(f"{where}: feature availability after decision")
                    if row.get("role") not in {"actual", "control"}:
                        report.issues.append(f"{where}: role must identify actual or control")
                    is_training = decision is not None and decision < cutoff
                    is_evaluation = decision is not None and cutoff <= decision < end
                    if is_training:
                        eligible = str(row.get("eligibility_status", "")).startswith("eligible")
                        if eligible and (oa is None or oa >= cutoff or row.get("causal_net_return") is None):
                            report.issues.append(f"{where}: training label is unresolved or not strictly before purge cutoff")
                        if not eligible and oa is not None and oa < cutoff and row.get("eligibility_status") in {"unresolved", "invalid", "missing_input"}:
                            report.issues.append(f"{where}: resolved training outcome marked unresolved/ineligible disposition")
                    elif is_evaluation:
                        if str(row.get("eligibility_status", "")).startswith("eligible") and oa is None:
                            report.issues.append(f"{where}: eligible evaluation outcome lacks availability")
                    else:
                        report.issues.append(f"{where}: decision is outside fold training/evaluation windows")
                    _identity_check(row, "outcome_id", report)
            counts[relation] = count
            if count != desc.get("row_count"):
                report.issues.append(f"{relation}: row count {count} != manifest {desc.get('row_count')}")
        db.commit()
        # Validate no-replacement draws and exact nested prefixes, grouping only one
        # actual/pool/family context at a time (at most the frozen 50-rank vector).
        pool_conflict = db.execute("""SELECT COUNT(*) FROM (
          SELECT actual,protocol,family,family_method,segment,stratum,seed
          FROM assignment GROUP BY actual,protocol,family,family_method,segment,stratum,seed
          HAVING COUNT(DISTINCT pool_hash)>1 OR COUNT(DISTINCT pool)>1)""").fetchone()[0]
        if pool_conflict: report.issues.append("same assignment context uses multiple pools (fallback or unstable pool identity)")
        repeats = db.execute("""SELECT COUNT(*) FROM (
          SELECT actual,protocol,family,family_method,segment,stratum,seed,requested,control
          FROM assignment WHERE status='assigned' GROUP BY actual,protocol,family,family_method,segment,stratum,seed,requested,control
          HAVING COUNT(*)>1)""").fetchone()[0]
        if repeats: report.issues.append("control repeated within no-replacement draw")
        cursor = db.execute("""SELECT actual,protocol,family,family_method,segment,stratum,seed,requested,rank,control,id
          FROM assignment ORDER BY actual,protocol,family,family_method,segment,stratum,seed,requested,rank""")
        current = None; vectors = {}
        def check_nested(vectors):
            requests = sorted(vectors)
            for small_i, small_n in enumerate(requests):
                small = vectors[small_n]
                for large_n in requests[small_i+1:]:
                    large = vectors[large_n]
                    for rank in set(small) & set(large):
                        if small[rank][0] != large[rank][0]:
                            report.issues.append("nested 5/20/50 control prefix differs across requested sizes")
                        elif small[rank][0] is not None and small[rank][1] != large[rank][1]:
                            report.issues.append("stable assignment identity changes across nested requested sizes")
        for actual,protocol,family,method,segment,stratum,seed,requested,rank,control,assignment_id in cursor:
            key=(actual,protocol,family,method,segment,stratum,seed)
            if current is not None and current != key:
                check_nested(vectors); vectors={}
            current=key; vectors.setdefault(requested,{})[rank]=(control,assignment_id)
        if vectors: check_nested(vectors)
        # Cross-relation integrity in bounded-memory SQL.
        for message, query in [
            ("pair references absent assignment", "SELECT COUNT(*) FROM pair p LEFT JOIN assignment a ON a.id=p.assignment WHERE a.id IS NULL"),
            ("pair references absent actual outcome", "SELECT COUNT(*) FROM pair p LEFT JOIN outcome o ON o.id=p.actual_outcome WHERE o.id IS NULL AND p.actual_outcome IS NOT NULL"),
            ("pair references absent control outcome", "SELECT COUNT(*) FROM pair p LEFT JOIN outcome o ON o.id=p.control_outcome WHERE o.id IS NULL AND p.control_outcome IS NOT NULL"),
        ]:
            if db.execute(query).fetchone()[0]: report.issues.append(message)
        mismatch = db.execute("""SELECT COUNT(*) FROM pair p JOIN assignment a ON a.id=p.assignment
             WHERE p.rank != a.rank OR p.family != a.family""").fetchone()[0]
        if mismatch: report.issues.append("pair family/nested rank differs from assignment")
        # Assignment status and pair status must not conflate pool attrition with unresolved outcomes.
        mismatch = db.execute("""SELECT COUNT(*) FROM pair p JOIN assignment a ON a.id=p.assignment
             WHERE (a.status='shortfall' AND p.control_outcome IS NOT NULL)
                OR (a.status='assigned' AND p.control_outcome IS NULL)""").fetchone()[0]
        if mismatch: report.issues.append("pair/control assignment disposition mismatch")
        # Pair references must resolve to the assignment's exact actual/control opportunities.
        mismatch = db.execute("""SELECT COUNT(*) FROM pair p JOIN assignment a ON a.id=p.assignment
            JOIN outcome ao ON ao.id=p.actual_outcome
            WHERE ao.opportunity != a.actual""").fetchone()[0]
        if mismatch: report.issues.append("pair actual outcome does not match assigned actual opportunity")
        mismatch = db.execute("""SELECT COUNT(*) FROM pair p JOIN assignment a ON a.id=p.assignment
            JOIN outcome co ON co.id=p.control_outcome
            WHERE co.opportunity != a.control""").fetchone()[0]
        if mismatch: report.issues.append("pair control outcome does not match assigned control opportunity")
        # Check ID/outcome/pair cross-links, dispositions and exact paired deltas.
        missing = db.execute("""SELECT COUNT(*) FROM (
          SELECT actual AS id FROM assignment UNION SELECT control FROM assignment
          UNION SELECT opportunity FROM outcome) x LEFT JOIN outcome o ON o.opportunity=x.id
          WHERE x.id IS NOT NULL AND o.id IS NULL""").fetchone()[0]
        if missing: report.issues.append(f"{missing} assigned/actual opportunities lack any outcome record")
        mismatch = db.execute("""SELECT COUNT(*) FROM pair p JOIN assignment a ON a.id=p.assignment
            JOIN outcome ao ON ao.id=p.actual_outcome
            LEFT JOIN outcome co ON co.id=p.control_outcome
            WHERE (ao.available IS NOT p.actual_available)
               OR (co.available IS NOT p.control_available)
               OR (p.status IN ('resolved','paired_resolved') AND (ao.status NOT IN ('resolved','complete') OR co.status NOT IN ('resolved','complete')))
               OR (ao.status IN ('resolved','complete') AND co.status IN ('resolved','complete') AND
                    (p.control_outcome IS NULL OR p.delta IS NULL OR p.abs_delta IS NULL OR
                     ABS(p.delta-(ao.ret-co.ret))>1e-12 OR ABS(p.abs_delta-ABS(ao.ret-co.ret))>1e-12))
               OR (ao.reuse != a.reuse OR (co.id IS NOT NULL AND co.reuse != a.reuse))
               OR ((ao.status NOT IN ('resolved','complete') OR co.id IS NULL OR co.status NOT IN ('resolved','complete'))
                    AND (p.delta IS NOT NULL OR p.abs_delta IS NOT NULL))""").fetchone()[0]
        if mismatch: report.issues.append("pair availability/delta does not independently reconcile to outcomes")
        # Configuration identifiers used by outcomes must have an immutable catalog crosswalk.
        missing = db.execute("SELECT COUNT(*) FROM outcome o LEFT JOIN crosswalk c ON c.configuration=o.config WHERE c.configuration IS NULL").fetchone()[0]
        if missing: report.issues.append(f"{missing} outcomes lack catalog crosswalk")
        missing = db.execute("""SELECT COUNT(*) FROM fold_seen f LEFT JOIN outcome o ON o.id=f.outcome
            WHERE o.id IS NULL""").fetchone()[0]
        if missing: report.issues.append(f"{missing} fold rows reference unknown outcomes")
        mismatch = db.execute("""SELECT COUNT(*) FROM fold_seen f JOIN outcome o ON o.id=f.outcome
            LEFT JOIN crosswalk c ON c.configuration=o.config
            WHERE c.config_idx IS NULL OR c.config_idx != f.config_idx
               OR (o.available IS NOT f.available)
               OR (o.status IN ('resolved','complete') AND o.ret IS NOT f.net)""").fetchone()[0]
        if mismatch: report.issues.append("fold projection does not match crosswalk or immutable outcome")
        mismatch = db.execute("""SELECT COUNT(*) FROM fold_seen f LEFT JOIN pair p ON p.id=f.pair
            WHERE f.pair IS NOT NULL AND p.id IS NULL""").fetchone()[0]
        if mismatch: report.issues.append(f"{mismatch} fold rows reference unknown pairs")
        mismatch = db.execute("""SELECT COUNT(*) FROM fold_seen f LEFT JOIN assignment a ON a.id=f.assignment
            WHERE f.assignment IS NOT NULL AND a.id IS NULL""").fetchone()[0]
        if mismatch: report.issues.append(f"{mismatch} fold rows reference unknown assignments")
        mismatch = db.execute("""SELECT COUNT(*) FROM fold_seen f JOIN outcome o ON o.id=f.outcome
            WHERE f.decision IS NOT o.decision OR f.feature_available IS NOT o.feature_available
               OR f.entry IS NOT o.entry OR f.exit_time IS NOT o.exit_time""").fetchone()[0]
        if mismatch: report.issues.append("fold event timestamps differ from immutable outcome timestamps")
        report.reuse_group_count = db.execute("SELECT COUNT(DISTINCT reuse) FROM assignment WHERE reuse IS NOT NULL").fetchone()[0]
        reuse_counts = db.execute("""SELECT COALESCE(SUM(CASE WHEN n>1 THEN 1 ELSE 0 END),0),
            COALESCE(SUM(CASE WHEN n>1 THEN n-1 ELSE 0 END),0) FROM (
              SELECT reuse,COUNT(DISTINCT config) AS n FROM outcome
              WHERE reuse IS NOT NULL GROUP BY reuse)""").fetchone()
        report.groups_with_reused_outcomes = int(reuse_counts[0])
        report.reused_outcome_excess = int(reuse_counts[1])
        overlap = manifest.get("reuse_overlap_census", {})
        expected_reuse = {"reuse_group_count":report.reuse_group_count,
                          "groups_with_reused_outcomes":report.groups_with_reused_outcomes,
                          "reused_outcome_excess":report.reused_outcome_excess}
        for key,value in expected_reuse.items():
            if overlap.get(key) != value:
                report.issues.append(f"manifest reuse_overlap_census.{key} differs from recomputed count")
        missing = db.execute("""SELECT COUNT(*) FROM (
          SELECT id FROM assignment UNION SELECT actual FROM assignment UNION SELECT control FROM assignment
          UNION SELECT reuse FROM assignment UNION SELECT id FROM outcome UNION SELECT opportunity FROM outcome
          UNION SELECT simulation_key FROM outcome UNION SELECT id FROM pair
          ) x LEFT JOIN identity_preimages i ON i.id=x.id
          WHERE x.id IS NOT NULL AND i.id IS NULL""").fetchone()[0]
        if missing: report.issues.append(f"{missing} required stable identities lack collision-checked preimages")
        report.relation_rows = counts
        if manifest.get("complete_census") is True and coverage.get("kind") != "full_census":
            report.issues.append("manifest complete_census conflicts with declared coverage")
    finally:
        db.close()
        tmp.cleanup()
    return report


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_root", type=Path)
    parser.add_argument("--manifest-sha256")
    parser.add_argument("--source-identity-crosswalk-sha256")
    args = parser.parse_args(argv)
    try:
        report = validate_run(args.run_root,
            expected_manifest_sha256=args.manifest_sha256,
            expected_source_identity_crosswalk_sha256=args.source_identity_crosswalk_sha256)
        payload = asdict(report)
        payload["accepted"] = report.accepted
        payload["issue_count"] = report.issue_count
        payload["issues_truncated"] = report.issue_count > len(report.issues)
        payload["formal_inference_accepted"] = False
        payload["production_equivalence_accepted"] = False
        print(json.dumps(payload, sort_keys=True, separators=(",", ":")))
        return 0 if report.accepted else 2
    except Exception as e:
        print(json.dumps({"accepted":False,"error":str(e)},sort_keys=True,separators=(",",":")))
        return 2


if __name__ == "__main__":
    raise SystemExit(main())

