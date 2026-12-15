"""Synthetic end-to-end consumer fixtures; not historical producer acceptance."""
from __future__ import annotations

import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from qepr_control_global_v2_consumer import (
    CONTRACT_SHA256, FOLD_PROTOCOL_SHA256, RELATION_SCHEMA, RUN_SCHEMA, ConsumerReport,
    canonical_bytes, stable_digest, validate_run,
)

PRODUCER_CORE = Path("/home/ronnie/qepr/scripts/qepr_control_assignment_v2.py")


def _identity(domain, value):
    pre = {"fixture": value}
    return stable_digest(domain, pre), domain, pre


def _jsonl(path, rows):
    data = b"".join(canonical_bytes(row) + b"\n" for row in rows)
    path.write_bytes(data)
    return {"path": path.name, "schema": RELATION_SCHEMA[path.stem], "format": "jsonl",
            "row_count": len(rows), "size_bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def build_run(root: Path):
    contract = Path(__file__).with_name("contracts") / "qepr-matched-control-global-v2.md"
    contract_sha = hashlib.sha256(contract.read_bytes()).hexdigest()
    ids = {}
    def ident(domain, name):
        digest, d, pre = _identity(domain, name)
        ids[digest] = {"identity_id": digest, "identity_domain": d, "canonical_preimage": pre}
        return digest

    actual = ident("fixture.opportunity", "actual")
    control = ident("fixture.opportunity", "control")
    reuse = ident("fixture.reuse", "reuse")
    assignment_id = ident("fixture.assignment", "assignment")
    actual_outcome = ident("fixture.outcome", "actual-outcome")
    control_outcome = ident("fixture.outcome", "control-outcome")
    actual_sim = ident("fixture.sim", "actual")
    control_sim = ident("fixture.sim", "control")
    pair_id = ident("fixture.pair", "pair")
    cfg = ident("qepr.configuration.v2", "cfg-0001")
    protocol = "a" * 64
    cutoff = 1609459200000
    exit_open = 1590969600000
    avail = exit_open + 900000
    assignment = {
        "run_id":"run-fixture", "opportunity_universe_id":"universe-fixture",
        "actual_opportunity_id":actual, "control_opportunity_id":control,
        "assignment_id":assignment_id, "reuse_group_id":reuse,
        "protocol_id":"qepr-control-primary", "protocol_sha256":protocol,
        "control_family":"transferred_actual_geometry", "family_method_version":"v1",
        "eligible_pool_id":"pool-1", "pool_size":5, "pool_sha256":"b"*64,
        "segment_id":"segment-1", "stratum_id":"stratum-1", "draw_index":0,
        "seed":13904, "nested_rank":1, "requested_n":5, "assigned_n":5,
        "assignment_status":"assigned", "assignment_reason":None,
        "geometry_provenance":"transferred", "actual_geometry_id":"geom-a",
        "control_geometry_id":"geom-c", "source_references":{"actual":{"source_row":1,"event_id":"evt-a"},"control":{"dataset_fingerprint":"d"*64,"event_id":"evt-c"},"identity_crosswalk_sha256":"9"*64,
            "family_evidence":{"geometry_provenance":"transferred","actual_geometry_id":"geom-a","transfer_method_id":"risk-fraction-v1"}},
    }
    outcomes = []
    for oid, opportunity, sim, ret in ((actual_outcome, actual, actual_sim, .03), (control_outcome, control, control_sim, .01)):
        outcomes.append({
            "outcome_id":oid,"opportunity_id":opportunity,"assignment_id":assignment_id,
            "reuse_group_id":reuse,"simulation_key":sim,"configuration_id":cfg,
            "instrument":"BTCUSDT","timeframe":"15m","detector_id":"det-a","direction":1,
            "control_family":"transferred_actual_geometry","geometry_provenance":"transferred",
            "actual_geometry_id":"geom-a","control_geometry_id":"geom-c",
            "engine_fingerprint":"c"*64,"dataset_fingerprint":"d"*64,"cost_fingerprint":"e"*64,
            "decision_time_ms":1577836800000,"max_feature_available_time_ms":1577836800000,
            "entry_decision_time_ms":1577837700000,"entry_time_ms":1577837700000,
            "exit_decision_time_ms":exit_open,"exit_time_ms":exit_open,
            "outcome_available_time_ms":avail,"outcome_status":"resolved","unresolved_reason":None,
            "net_return":ret,"holding_bars":12,"exit_geometry_id":"geom-x","segment_id":"segment-1",
            "source_row":10,"event_id":"evt-a"})
    pair = {"pair_id":pair_id,"assignment_id":assignment_id,"actual_outcome_id":actual_outcome,
            "control_outcome_id":control_outcome,"control_family":"transferred_actual_geometry",
            "nested_rank":1,"pair_status":"resolved","pair_reason":None,
            "actual_outcome_available_time_ms":avail,"control_outcome_available_time_ms":avail,
            "signed_return_delta":.02,"absolute_return_delta":.02,"lineage_ids":{"reuse_group_id":reuse}}
    folds=[]
    for outcome, role, ret in ((actual_outcome,"actual",.03),(control_outcome,"control",.01)):
        folds.append({"fold_id":"2021-expanding","fold_scheme":"expanding","eval_year":2021,
            "window_months":0,"training_window_start_ms":0,"purge_cutoff_ms":cutoff,
            "purge_rule_id":"exit_candle_close_available_before_eval_year_v1",
            "embargo_rule":"none_in_source_protocol","embargo_duration_ms":None,
            "evaluation_start_ms":cutoff,"evaluation_end_ms":1640995200000,
            "fold_protocol_id":"qepr-source-causal-walkforward-protocol-v2",
            "fold_protocol_sha256":FOLD_PROTOCOL_SHA256,"outcome_id":outcome,"pair_id":pair_id,
            "assignment_id":assignment_id,"reuse_group_id":reuse,"role":role,"config_idx":3,
            "source_row":10,"decision_ms":1577836800000,"feature_available_ms":1577836800000,
            "entry_ms":1577837700000,"causal_exit_ms":exit_open,"outcome_available_ms":avail,
            "causal_outcome_available_ms":avail,"causal_net_return":ret,"regime_state":None,
            "source_stop_risk_fraction":None,"eligibility_status":"eligible_training","eligibility_reason":None})
    crosswalk=[{"configuration_id":cfg,"config_idx":3,"catalog_id":"catalog-1","catalog_sha256":"f"*64}]
    preimages=list(ids.values())
    rows={"assignment":[assignment],"outcome":outcomes,"pair":[pair],
          "fold_eligibility":folds,"catalog_crosswalk":crosswalk,"identity_preimages":preimages}
    artifacts={}
    for name, data in rows.items():
        file=root/f"{name}.jsonl"; payload=b"".join(canonical_bytes(row)+b"\n" for row in data); file.write_bytes(payload)
        artifacts[name]={"path":file.name,"schema":RELATION_SCHEMA[name],"format":"jsonl",
            "row_count":len(data),"size_bytes":len(payload),"sha256":hashlib.sha256(payload).hexdigest()}
    manifest={"schema":RUN_SCHEMA,"status":"complete","run_id":"run-fixture",
        "contract":{"id":"qepr-matched-control-global-v2","sha256":contract_sha},
        "coverage":{"kind":"exact_subset","selection_recipe_sha256":"1"*64,
                    "opportunity_universe_id":"universe-fixture","configuration_count":1,"opportunity_count":1},
        "opportunity_universe_id":"universe-fixture","global_universe_manifest_sha256":"2"*64,
        "source_data_fingerprints":{"dataset":"d"*64},"source_causal_identity_crosswalk_sha256":"9"*64,"engine_fingerprint":"c"*64,
        "protocol_id":"qepr-control-primary","protocol_sha256":protocol,
        "fold_protocol_sha256":FOLD_PROTOCOL_SHA256,"code_revision":"test-revision","dirty_state":False,
        "catalog_sha256":"f"*64,"identity_encoding":"sha256-canonical-domain-preimage-wrapper.v1",
        "identity_binding":{"mode":"collision_checked_table"},"artifacts":artifacts}
    manifest["reuse_overlap_census"]={"reuse_group_count":1,"groups_with_reused_outcomes":0,"reused_outcome_excess":0}
    (root/"run_manifest.json").write_bytes(canonical_bytes(manifest))


class GlobalV2ConsumerTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix="qepr-v2-fixture-")
        self.root=Path(self.tmp.name); build_run(self.root)

    def tearDown(self): self.tmp.cleanup()

    def rows(self, name):
        p=self.root/f"{name}.jsonl"
        return [json.loads(line) for line in p.read_text().splitlines()]

    def write_rows(self, name, rows):
        p=self.root/f"{name}.jsonl"; payload=b"".join(canonical_bytes(row)+b"\n" for row in rows); p.write_bytes(payload)
        manifest=json.loads((self.root/"run_manifest.json").read_text())
        d=manifest["artifacts"][name]; d.update(row_count=len(rows),size_bytes=len(payload),sha256=hashlib.sha256(payload).hexdigest())
        (self.root/"run_manifest.json").write_bytes(canonical_bytes(manifest))

    def test_synthetic_reference_fixture_passes(self):
        report=validate_run(self.root)
        self.assertTrue(report.accepted, report.issues)
        self.assertEqual(report.relation_rows["outcome"],2)

    def test_cli_marks_subset_and_keeps_inference_closed(self):
        result=subprocess.run([sys.executable,str(Path(__file__).with_name("qepr_control_global_v2_consumer.py")),str(self.root)],
                              check=False,capture_output=True,text=True)
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
        summary=json.loads(result.stdout)
        self.assertTrue(summary["accepted"])
        self.assertEqual(summary["coverage_kind"],"exact_subset")
        self.assertFalse(summary["formal_inference_accepted"])
        self.assertFalse(summary["production_equivalence_accepted"])

    def test_issue_examples_are_bounded_but_all_failures_counted(self):
        report=ConsumerReport("run","a"*64,"b"*64)
        for i in range(1000): report.issues.append(f"bad-row-{i}")
        self.assertEqual(report.issue_count,1000)
        self.assertEqual(len(report.issues),100)
        self.assertFalse(report.accepted)

    @unittest.skipUnless(PRODUCER_CORE.is_file(), "producer assignment core not mounted")
    def test_identity_encoding_matches_producer_core(self):
        spec=importlib.util.spec_from_file_location("qepr_control_assignment_v2",PRODUCER_CORE)
        producer=importlib.util.module_from_spec(spec);spec.loader.exec_module(producer)
        preimage={"α":1,"z":["x",2]}
        producer_digest,_=producer.identity("qepr.identity.test.v1",preimage)
        self.assertEqual(stable_digest("qepr.identity.test.v1",preimage),producer_digest)

    def test_manifest_contract_hash_tamper_fails(self):
        m=json.loads((self.root/"run_manifest.json").read_text());m["contract"]["sha256"]="0"*64
        (self.root/"run_manifest.json").write_bytes(canonical_bytes(m))
        self.assertIn("manifest contract binding mismatch",validate_run(self.root).issues)

    def test_future_feature_availability_fails(self):
        rows=self.rows("outcome");rows[0]["max_feature_available_time_ms"]+=1;self.write_rows("outcome",rows)
        self.assertTrue(any("feature availability is after decision" in x for x in validate_run(self.root).issues))

    def test_15m_outcome_availability_mismatch_fails(self):
        rows=self.rows("outcome");rows[0]["outcome_available_time_ms"]+=1;self.write_rows("outcome",rows)
        self.assertTrue(any("exit candle open + 900000" in x for x in validate_run(self.root).issues))

    def test_unresolved_return_is_not_fabricated(self):
        rows=self.rows("outcome");rows[1].update(outcome_status="unresolved",unresolved_reason="tail_censored",net_return=0.0,outcome_available_time_ms=None);self.write_rows("outcome",rows)
        self.assertTrue(any("must have null availability and return" in x for x in validate_run(self.root).issues))

    def test_training_boundary_is_strict(self):
        rows=self.rows("fold_eligibility");rows[0]["causal_outcome_available_ms"]=rows[0]["purge_cutoff_ms"];self.write_rows("fold_eligibility",rows)
        self.assertTrue(any("strictly before purge cutoff" in x for x in validate_run(self.root).issues))

    def test_duplicate_control_crosswalk_fails(self):
        rows=self.rows("catalog_crosswalk");rows.append(dict(rows[0]));rows[-1]["configuration_id"]="cfg-2";self.write_rows("catalog_crosswalk",rows)
        self.assertTrue(any("duplicate/non-bijective" in x for x in validate_run(self.root).issues))

    def test_bad_identity_preimage_fails(self):
        rows=self.rows("identity_preimages");rows[0]["canonical_preimage"]={"wrong":1};self.write_rows("identity_preimages",rows)
        self.assertTrue(any("identity digest does not match" in x for x in validate_run(self.root).issues))

    def test_shortfall_cannot_silently_carry_control(self):
        rows=self.rows("assignment");rows[0]["assignment_status"]="shortfall";rows[0]["assignment_reason"]="pool_too_small";self.write_rows("assignment",rows)
        self.assertTrue(any("only assigned rows may carry control ID" in x for x in validate_run(self.root).issues))

    def test_explicit_insufficient_pool_shortfall_is_preserved(self):
        assignments=self.rows("assignment");assignments[0].update(control_opportunity_id=None,assigned_n=0,pool_size=0,assignment_status="shortfall",assignment_reason="empty_eligible_pool");self.write_rows("assignment",assignments)
        pairs=self.rows("pair");pairs[0].update(control_outcome_id=None,control_outcome_available_time_ms=None,signed_return_delta=None,absolute_return_delta=None,pair_status="assignment_shortfall",pair_reason="empty_eligible_pool");self.write_rows("pair",pairs)
        outcomes=self.rows("outcome");outcomes=[r for r in outcomes if r["outcome_id"]!=self._id_for("control-outcome")];self.write_rows("outcome",outcomes)
        folds=self.rows("fold_eligibility");folds=[r for r in folds if r["outcome_id"]!=self._id_for("control-outcome")];self.write_rows("fold_eligibility",folds)
        identities=self.rows("identity_preimages");identities=[r for r in identities if r["identity_id"] not in {self._id_for("control"),self._id_for("control-outcome"),self._id_for("control-sim")}];self.write_rows("identity_preimages",identities)
        report=validate_run(self.root)
        self.assertTrue(report.accepted,report.issues)
        self.assertEqual(report.relation_rows["pair"],1)

    @staticmethod
    def _id_for(value):
        domain="fixture.outcome" if value=="control-outcome" else ("fixture.sim" if value=="control-sim" else "fixture.opportunity")
        return stable_digest(domain,{"fixture":value})

    def test_geometry_provenance_is_explicit(self):
        rows=self.rows("assignment");rows[0]["geometry_provenance"]="unknown";self.write_rows("assignment",rows)
        self.assertTrue(any("invalid geometry provenance" in x for x in validate_run(self.root).issues))

    def test_independent_geometry_must_be_causal(self):
        rows=self.rows("assignment");rows[0]["control_family"]="independent_control_geometry";rows[0]["geometry_provenance"]="independent"
        rows[0]["source_references"]["family_evidence"]={"control_geometry_id":"geom-c","construction_recipe_id":"risk-v1","geometry_available_ms":20,"control_decision_ms":10}
        self.write_rows("assignment",rows)
        self.assertTrue(any("independent control geometry is missing or noncausal" in x for x in validate_run(self.root).issues))

    def test_pair_family_must_match_assignment(self):
        rows=self.rows("pair");rows[0]["control_family"]="randomized";self.write_rows("pair",rows)
        self.assertTrue(any("pair family/nested rank differs" in x for x in validate_run(self.root).issues))

    def test_reuse_accounting_is_reconciled(self):
        manifest=json.loads((self.root/"run_manifest.json").read_text())
        manifest["reuse_overlap_census"]["reuse_group_count"]=2
        (self.root/"run_manifest.json").write_bytes(canonical_bytes(manifest))
        self.assertTrue(any("reuse_overlap_census.reuse_group_count" in x for x in validate_run(self.root).issues))

    def test_pair_delta_recomputed(self):
        rows=self.rows("pair");rows[0]["signed_return_delta"]=0.5;self.write_rows("pair",rows)
        self.assertTrue(any("delta does not independently reconcile" in x for x in validate_run(self.root).issues))

    def test_nested_control_prefix_is_checked(self):
        rows=self.rows("assignment");copy=dict(rows[0]);copy["requested_n"]=20;rows.append(copy);self.write_rows("assignment",rows)
        self.assertTrue(validate_run(self.root).accepted)
        rows[1]["control_opportunity_id"]="different-control";self.write_rows("assignment",rows)
        self.assertTrue(any("nested 5/20/50 control prefix differs" in x for x in validate_run(self.root).issues))


if __name__=="__main__": unittest.main()
