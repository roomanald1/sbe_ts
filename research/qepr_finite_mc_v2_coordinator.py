"""Resumable single-owner coordinator for finite-budget v2 calibration shards."""
from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

from qepr_finite_mc_calibration_v2 import (
    METHODOLOGY_SPEC, OUTER_LOOKS, method_fingerprint, sha256_file,
)


HERE = Path(__file__).resolve().parent
WORKER = HERE / "qepr_finite_mc_calibration_v2.py"
KERNEL = HERE / "qepr_stationary_bootstrap_v2.py"
METHODOLOGY = HERE / "qepr_finite_mc_v2_methodology.json"
BASE = Path("/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/wrc-finite-budget-v2")
SHIFTS = tuple(i / 10.0 for i in range(1, 11))
POSITIVE_CANDIDATES = (1, 5)


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def atomic(path: Path, payload: dict) -> None:
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload, sort_keys=True, separators=(",", ":")))
    os.replace(tmp, path)


def task_plan(phase: str) -> list[dict]:
    if phase not in {"pilot-null", "formal-null", "power"}:
        raise ValueError(f"unknown phase {phase}")
    tasks = []
    for cell in range(10):
        if phase == "power":
            for k in POSITIVE_CANDIDATES:
                for shift in SHIFTS:
                    tasks.append({"key": f"power:{cell}:{k}:{shift:.1f}", "cell": cell,
                                  "outer_limit": 500, "namespace": "qepr-wrc-finite-budget-v2-independent-power",
                                  "positive_candidates": k, "shift_sd": shift})
        else:
            tasks.append({"key": f"{phase}:{cell}", "cell": cell,
                          "outer_limit": 500 if phase == "pilot-null" else OUTER_LOOKS[-1],
                          "namespace": ("qepr-wrc-finite-budget-v2-diagnostic" if phase == "pilot-null"
                                        else "qepr-wrc-finite-budget-v2-formal-holdout"),
                          "positive_candidates": 0, "shift_sd": 0.0})
    return tasks


def result_path(root: Path, task: dict) -> Path:
    scenario = json.loads(Path("/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/wrc-robust-block-iut-v1.json").read_text())
    name = scenario["calibration"]["holdout_null_cells"][task["cell"]]["id"]
    if task["positive_candidates"] or task["shift_sd"]:
        name += f"-k{task['positive_candidates']}-shift{task['shift_sd']:g}"
    return root / f"{name}.result.json"


def result_is_compatible(result: dict, task: dict) -> bool:
    """Only reuse a result bound to this exact task and current source stack."""
    scenario_spec = json.loads(Path(
        "/home/ronnie/qepr/agent2-validation/v1/research-infra/stats/wrc-robust-block-iut-v1.json"
    ).read_text())
    scenario = scenario_spec["calibration"]["holdout_null_cells"][task["cell"]]
    alternative = {"positive_candidates": task["positive_candidates"],
                   "shift_innovation_sd": task["shift_sd"]}
    source_sha = sha(WORKER)
    kernel_sha = sha(KERNEL)
    methodology_sha = sha(METHODOLOGY)
    scenario_sha = hashlib.sha256(json.dumps(
        {"scenario": scenario, "alternative": alternative},
        sort_keys=True, separators=(",", ":")
    ).encode()).hexdigest()
    expected_method_sha = method_fingerprint(
        task["namespace"], alternative, methodology_sha, scenario_sha,
        source_sha, kernel_sha,
    )
    if result.get("schema") != "qepr-wrc-finite-budget-v2-cell-result":
        return False
    if result.get("scenario") != scenario or result.get("alternative") != alternative:
        return False
    if result.get("namespace") != task["namespace"]:
        return False
    if any(result.get(key) != value for key, value in (
        ("source_sha256", source_sha), ("kernel_sha256", kernel_sha),
        ("methodology_spec_sha256", methodology_sha), ("scenario_sha256", scenario_sha),
        ("method_sha256", expected_method_sha),
    )):
        return False
    rows = result.get("rows")
    n = result.get("outer_replicates")
    if not isinstance(rows, list) or not isinstance(n, int) or n != len(rows) or n <= 0:
        return False
    if any(row.get("replicate") != i for i, row in enumerate(rows)):
        return False
    if task["positive_candidates"] or task["shift_sd"]:
        return result.get("status") in {"power_diagnostic_only", "power_estimated"} and n == task["outer_limit"]
    if task["namespace"].endswith("formal-holdout"):
        return result.get("status") in {"size_controlled", "size_failure", "inconclusive_at_outer_cap"}
    return result.get("status") in {"diagnostic_only", "inconclusive_at_outer_cap"}


def run(phase: str, workers: int = 4) -> None:
    if not 1 <= workers <= 8:
        raise ValueError("worker count must be in 1..8")
    run_root = BASE / phase
    run_root.mkdir(parents=True, exist_ok=True)
    lock_path = run_root / "coordinator.lock"
    lock = lock_path.open("a+")
    try:
        fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError as exc:
        raise SystemExit(f"coordinator already owns {run_root}") from exc
    tasks = task_plan(phase)
    method = {
        "schema": "qepr-wrc-finite-budget-v2-run-manifest",
        "phase": phase,
        "worker_count": workers,
        "tasks": tasks,
        "kernel_sha256": sha(KERNEL),
        "worker_sha256": sha(WORKER),
        "methodology_spec_sha256": sha(METHODOLOGY),
        "outer_rule": "simultaneous 95% two-sided Hoeffding CS, 10 cells, anytime spending",
        "inner_cap": 1_000_000,
        "outer_cap": 10_000,
        "thread_limits": 1,
        "evidence_scope": "synthetic calibration only; no historical strategy performance",
    }
    manifest_path = run_root / "run_manifest.json"
    manifest_text = json.dumps(method, sort_keys=True, separators=(",", ":"))
    method["run_fingerprint"] = hashlib.sha256(manifest_text.encode()).hexdigest()
    if manifest_path.exists():
        old = json.loads(manifest_path.read_text())
        if old != method:
            raise SystemExit("run manifest mismatch; use a new versioned output directory")
    else:
        atomic(manifest_path, method)
    (run_root / "coordinator.pid.json").write_text(json.dumps({
        "pid": os.getpid(), "started_utc": datetime.now(timezone.utc).isoformat(),
        "run_fingerprint": method["run_fingerprint"],
    }, sort_keys=True))

    status_path = run_root / "status.json"
    statuses = {}
    active: dict[str, tuple[subprocess.Popen, dict, object]] = {}
    queue = tasks.copy()
    env = dict(os.environ)
    for key in ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS",
                "NUMEXPR_NUM_THREADS", "VECLIB_MAXIMUM_THREADS", "NUMBA_NUM_THREADS"):
        env[key] = "1"
    env["PYTHONUNBUFFERED"] = "1"
    started = time.time()
    while queue or active:
        while queue and len(active) < workers:
            task = queue.pop(0)
            out = result_path(run_root, task)
            if out.exists():
                existing = json.loads(out.read_text())
                if result_is_compatible(existing, task):
                    statuses[task["key"]] = {"status": "complete", "result_sha256": sha(out), "reused": True}
                    continue
                raise SystemExit(f"existing result is incompatible with current task: {out}")
            log_path = run_root / f"{task['key'].replace(':','_')}.log"
            command = [sys.executable, str(WORKER), "--cell", str(task["cell"]),
                       "--outer-limit", str(task["outer_limit"]), "--namespace", task["namespace"],
                       "--positive-candidates", str(task["positive_candidates"]),
                       "--shift-sd", str(task["shift_sd"]), "--output-dir", str(run_root)]
            log = log_path.open("ab")
            proc = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                                    env=env, start_new_session=True,
                                    preexec_fn=lambda: os.nice(8))
            active[task["key"]] = (proc, task, log)
            statuses[task["key"]] = {"status": "running", "pid": proc.pid, "log": str(log_path)}
        for key, (proc, task, log) in list(active.items()):
            code = proc.poll()
            if code is None:
                continue
            log.close()
            out = result_path(run_root, task)
            if code == 0 and out.exists():
                statuses[key] = {"status": "complete", "exit_code": code, "result_sha256": sha(out)}
            else:
                statuses[key] = {"status": "failed", "exit_code": code, "log": statuses[key].get("log")}
            del active[key]
        atomic(status_path, {
            "schema": "qepr-wrc-finite-budget-v2-coordinator-status",
            "run_fingerprint": method["run_fingerprint"],
            "phase": phase, "worker_count": workers,
            "task_count": len(tasks), "completed": sum(v["status"] == "complete" for v in statuses.values()),
            "failed": sum(v["status"] == "failed" for v in statuses.values()),
            "queued": len(queue), "active": {k: v["pid"] for k, v in statuses.items() if v["status"] == "running"},
            "elapsed_seconds": time.time() - started,
            "updated_utc": datetime.now(timezone.utc).isoformat(), "tasks": statuses,
        })
        time.sleep(2.0)
    atomic(status_path, {
        "schema": "qepr-wrc-finite-budget-v2-coordinator-status",
        "run_fingerprint": method["run_fingerprint"], "phase": phase,
        "worker_count": workers, "task_count": len(tasks),
        "completed": sum(v["status"] == "complete" for v in statuses.values()),
        "failed": sum(v["status"] == "failed" for v in statuses.values()),
        "queued": 0, "active": {}, "elapsed_seconds": time.time() - started,
        "updated_utc": datetime.now(timezone.utc).isoformat(), "tasks": statuses,
    })


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--phase", choices=("pilot-null", "formal-null", "power"), required=True)
    parser.add_argument("--workers", type=int, default=4)
    args = parser.parse_args()
    run(args.phase, args.workers)
