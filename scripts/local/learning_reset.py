#!/usr/bin/env python3
"""Back up and reset Learning-owned state and durable Learning delivery queues.

Default mode is a read-only preflight. Execute only with ``--execute`` (the
Justfile exposes this as ``just learning-reset true``).
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import time
from typing import Any

import paper_account_reset as paper_reset


REPO_ROOT = Path(__file__).resolve().parents[2]
COMPOSE_FILE = "system/compose.yml"
RESET_SCRIPT = r'''
import glob, hashlib, json, os, sqlite3, sys

def db(path):
    return sqlite3.connect(path, timeout=30)
def tables(c):
    return [r[0] for r in c.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")]
def digest_rows(c, excluded):
    h=hashlib.sha256()
    for table in sorted(tables(c)):
        if table in excluded: continue
        h.update(table.encode())
        cols=[r[1] for r in c.execute('PRAGMA table_info("'+table+'")')]
        query='SELECT '+','.join('"'+x+'"' for x in cols)+' FROM "'+table+'" ORDER BY '+','.join('"'+x+'"' for x in cols)
        for row in c.execute(query): h.update(json.dumps(row, sort_keys=True, default=str).encode())
    return h.hexdigest()

learn_path='/learning/'+sys.argv[1]
learn=db(learn_path)
learn_tables=tables(learn)
unknown=[t for t in learn_tables if not t.startswith('learning_')]
if unknown: raise RuntimeError('unrecognized Learning database tables: '+repr(unknown))
before={t:learn.execute('SELECT COUNT(*) FROM "'+t+'"').fetchone()[0] for t in learn_tables}
preserved_config={}
if 'learning_config' in learn_tables:
    preserved_config={k:v for k,v in learn.execute('SELECT key,value FROM learning_config') if k in {'minimum_live_scout_parameter_samples'}}
learn.execute('BEGIN IMMEDIATE')
for table in learn_tables:
    if table == 'learning_config':
        learn.execute("DELETE FROM learning_config")
        learn.executemany('INSERT INTO learning_config(key,value) VALUES(?,?)', preserved_config.items())
    else:
        learn.execute('DELETE FROM "'+table+'"')
learn.commit()
learn.execute('PRAGMA wal_checkpoint(TRUNCATE)')
learn_after={t:learn.execute('SELECT COUNT(*) FROM "'+t+'"').fetchone()[0] for t in learn_tables}
if any(n for t,n in learn_after.items() if t != 'learning_config'):
    raise RuntimeError('Learning state did not clear: '+repr(learn_after))
if learn.execute('PRAGMA integrity_check').fetchone()[0] != 'ok': raise RuntimeError('Learning database integrity check failed after reset')

# AutoTrader mirrors Learning/Scout-derived models and delivery state in both
# legacy and epoch-selected state databases. Clear only those persisted mirrors;
# strategy definitions, configuration, and financial/trading state are retained.
at_learning_state={
 'setting_active_live_strategy_profiles':'{}',
 'setting_contextual_stop_loss_percents':'{}',
 'setting_execution_learning':'{}',
 'setting_execution_learning_imported':'false',
 'setting_execution_learning_order_ids':'[]',
 'setting_execution_feedback_outbox':'[]',
 'setting_exit_timing_feedback_outbox':'[]',
 'setting_feedback_outbox':'[]',
 'setting_learned_context_stats':'{}',
 'setting_learned_context_thresholds':'{}',
 'setting_learned_execution_stats':'{}',
 'setting_learned_exit_policy_assessments':'{}',
 'setting_learned_exit_protection_policies':'{}',
 'setting_learned_profiles':'{}',
 'setting_learned_scout_parameter_variants':'[]',
 'setting_learned_strategy_size_multipliers':'{}',
 'setting_learned_structure_policies':'{}',
 'setting_learned_walk_forward_evidence':'{}',
 'setting_learning':'{}',
 'setting_learning_feedback_stats':'{}',
 'setting_paper_learning_exploration_until_ms':'0',
 'setting_post_exit_adaptation_history':'[]',
 'setting_post_exit_observations':'[]',
 'setting_profile_registration_enqueued_at_ms':'{}',
 'setting_profile_registration_outbox':'[]',
 'setting_recent_profile_context_returns':'{}',
 'setting_registered_profile_ids':'[]',
 'setting_scout_execution_assignments':'{}',
}
at_paths=sorted(glob.glob('/position/auto_trader_state*.sqlite'))
if not at_paths: raise RuntimeError('no AutoTrader state databases found; cannot prove delivery sources were cleared')
at_results=[]
for at_path in at_paths:
    at=db(at_path)
    at_tables=set(tables(at))
    required={'setting_learned_profiles','setting_feedback_outbox','setting_execution_feedback_outbox'}
    missing=required-at_tables
    if missing: raise RuntimeError('required AutoTrader Learning state tables missing from '+at_path+': '+repr(sorted(missing)))
    present={table:empty for table,empty in at_learning_state.items() if table in at_tables}
    for table in present:
        if at.execute('SELECT COUNT(*) FROM "'+table+'" WHERE id=1').fetchone()[0] != 1:
            raise RuntimeError('AutoTrader Learning state row missing or duplicated in '+at_path+': '+table)
    at_before=digest_rows(at, set(present))
    at.execute('BEGIN IMMEDIATE')
    for table, empty in sorted(present.items()):
        at.execute('UPDATE "'+table+'" SET value=? WHERE id=1', (empty,))
    at.commit()
    at_after=digest_rows(at, set(present))
    if at_before != at_after: raise RuntimeError('non-Learning AutoTrader state changed during Learning mirror reset: '+at_path)
    for table, empty in present.items():
        raw=at.execute('SELECT value FROM "'+table+'" WHERE id=1').fetchone()
        if not raw or raw[0] != empty: raise RuntimeError('AutoTrader Learning mirror did not clear: '+at_path+':'+table)
    at.execute('PRAGMA wal_checkpoint(TRUNCATE)')
    at_results.append({'file':os.path.basename(at_path),'integrity':at.execute('PRAGMA integrity_check').fetchone()[0]})
    if at_results[-1]['integrity']!='ok': raise RuntimeError('AutoTrader database integrity check failed: '+at_path)

# Scout workers share one named volume. Clear accumulated evidence/results and
# delivery queues. Configuration (including strategy definitions) is retained.
scout_dbs=sorted(glob.glob('/scouts/workers/*.sqlite'))
if not scout_dbs: raise RuntimeError('no Scout worker databases found; cannot prove replay sources were cleared')
scout_results=[]
for path in scout_dbs:
    c=db(path); names=set(tables(c)); excluded=set()
    c.execute('BEGIN IMMEDIATE')
    if 'scout_records' in names:
        c.execute('DELETE FROM scout_records')
        excluded.add('scout_records')
    if 'scout_learning_candidate_batches' in names:
        c.execute('DELETE FROM scout_learning_candidate_batches')
        excluded.add('scout_learning_candidate_batches')
    if 'scout_worker_results' in names:
        c.execute('DELETE FROM scout_worker_results')
        excluded.add('scout_worker_results')
    if 'scout_metadata' in names:
        c.execute('UPDATE scout_metadata SET variant_rotation_cursor=0, lifecycle_updated_at_ms=0 WHERE id=1')
        excluded.add('scout_metadata')
    c.commit()
    c.execute('PRAGMA wal_checkpoint(TRUNCATE)')
    if 'scout_records' in names and c.execute('SELECT COUNT(*) FROM scout_records').fetchone()[0]:
        raise RuntimeError('Scout accumulated records did not clear: '+path)
    if 'scout_learning_candidate_batches' in names and c.execute('SELECT COUNT(*) FROM scout_learning_candidate_batches').fetchone()[0]:
        raise RuntimeError('Scout candidate batch outbox did not clear: '+path)
    if 'scout_worker_results' in names and c.execute('SELECT COUNT(*) FROM scout_worker_results').fetchone()[0]:
        raise RuntimeError('Scout worker result evidence did not clear: '+path)
    scout_results.append({'file':os.path.basename(path),'tables':sorted(excluded),'integrity':c.execute('PRAGMA integrity_check').fetchone()[0]})
    if scout_results[-1]['integrity']!='ok': raise RuntimeError('Scout database integrity check failed: '+path)

print(json.dumps({'learning_tables_before':before,'learning_tables_after':learn_after,
 'preserved_learning_config':preserved_config,'autotrader_non_queue_state_unchanged':at_results,
 'scout_queue_databases':scout_results,'learning_integrity':'ok'}))
'''


class LearningResetError(RuntimeError):
    pass


def parse_environment(raw: Any) -> dict[str, str]:
    return paper_reset.parse_environment(raw)


def verify_volume_archive(path: Path) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="learning-reset-verify-") as temporary:
        root = Path(temporary).resolve()
        with tarfile.open(path, "r:gz") as archive:
            members = archive.getmembers()
            if not members:
                raise LearningResetError(f"empty backup archive: {path}")
            for member in members:
                p = Path(member.name)
                if p.is_absolute() or ".." in p.parts or not (member.isfile() or member.isdir()):
                    raise LearningResetError(f"unsafe entry in backup archive {path.name}: {member.name}")
            archive.extractall(root)
        integrity = paper_reset.verify_sqlite_files(root)
        if not integrity:
            raise LearningResetError(f"backup contains no verifiable SQLite state: {path.name}")
    return {"archive": path.name, "sha256": paper_reset.sha256_file(path), "sqlite_integrity": integrity}


def sidecar_reset(volumes: dict[str, str], learning_database: str) -> dict[str, Any]:
    command = ["docker", "run", "--rm", "--pull=missing",
               "-v", f"{volumes['learning']}:/learning",
               "-v", f"{volumes['position-management']}:/position",
               "-v", f"{volumes['strategy']}:/scouts",
               "python:3.12-alpine", "python", "-c", RESET_SCRIPT, learning_database]
    try:
        raw = paper_reset.run(command)
        return json.loads(raw)
    except (paper_reset.ResetError, json.JSONDecodeError) as error:
        raise LearningResetError(f"could not reset and verify Learning state: {error}") from error


def learning_reset(execute: bool, backup_dir: str) -> dict[str, Any]:
    environment = os.environ.copy()
    environment["COMPOSE_PROFILES"] = "scout-workers"
    config = paper_reset.compose_config(environment)
    services = config.get("services", {})
    if config.get("name") != "sbe-system":
        raise LearningResetError("Compose project is not the expected sbe-system deployment")
    if not {"learning", "auto-trader", "position-management"}.issubset(services):
        raise LearningResetError("Compose is missing required Learning/AutoTrader/paper services")
    cash = parse_environment(services["learning"].get("environment")).get("PAPER_ACCOUNT_INITIAL_CASH")
    try:
        balance = float(cash)
    except (TypeError, ValueError) as error:
        raise LearningResetError("Learning has no valid paper-account identity") from error
    try:
        volumes = paper_reset.validate_compose_identity(config, balance)
        containers = paper_reset.inspect_compose_containers()
        services_to_stop = paper_reset.verify_runtime_identity(containers, volumes, balance)
    except paper_reset.ResetError as error:
        raise LearningResetError(str(error)) from error
    strategy_volume = paper_reset.volume_name(config, "strategy-scout-live-momentum") if "strategy-scout-live-momentum" in services else None
    if not strategy_volume:
        raise LearningResetError("Scout worker service and shared state volume are missing")
    scoped_volumes = {
        "learning": volumes["learning"],
        "position-management": volumes["position-management"],
        "paper-exchange": volumes["paper-exchange"],
        "strategy": strategy_volume,
    }
    markers = {
        key: paper_reset.read_current_epoch(volumes[key])
        for key in ("learning", "position-management", "paper-exchange")
    }
    marker_ids = {value.get("epoch_id") if value else None for value in markers.values()}
    if len(marker_ids) != 1:
        raise LearningResetError(f"paper state volume epoch markers disagree: {markers}")
    active_epoch = next(iter(marker_ids))
    active_learning_database = paper_reset.active_database_filename("learning_state.sqlite", active_epoch)
    if not paper_reset.volume_has_files(volumes["learning"], (active_learning_database,)):
        raise LearningResetError(f"active Learning database is missing: {active_learning_database}")
    # Include any stopped/running Scout worker so no durable sender can race
    # the queue purge. The paper reset identity checker returns the running set.
    learning_env = parse_environment(services["learning"].get("environment"))
    if learning_env.get("LEARNING_STATE_FILE") != "/data/learning_state.sqlite":
        raise LearningResetError("Learning state path is not the expected persistent SQLite file")
    if not execute:
        return {
            "status": "preflight_ok",
            "services_to_quiesce": services_to_stop,
            "state_volumes": scoped_volumes,
            "learning_observation_only": learning_env.get("LEARNING_OBSERVATION_ONLY", "false"),
            "clears": ["all Learning database records except minimum sample configuration",
                       "AutoTrader feedback and execution-feedback outboxes",
                       "Scout feedback and candidate-batch outboxes"],
            "preserves": ["paper-account financial databases and settings",
                          "AutoTrader state outside Learning queues", "Scout state outside Learning queues",
                          "Learning observation-only/configuration mode", "strategy definitions"],
        }

    # Build before service quiescence; a build failure must not cause an outage.
    paper_reset.run(["docker", "compose", "-f", COMPOSE_FILE, "build", "learning"], env=environment)
    destination_root = Path(backup_dir).expanduser().resolve()
    destination_root.mkdir(parents=True, exist_ok=True)
    destination = destination_root / f"learning-reset-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}"
    destination.mkdir(exist_ok=False)
    compose_args = ["docker", "compose", "-p", "sbe-system", "-f", COMPOSE_FILE]
    stopped = False
    mutated = False
    try:
        if services_to_stop:
            paper_reset.run([*compose_args, "stop", *services_to_stop])
            stopped = True
        backups = {}
        for key, volume in scoped_volumes.items():
            archive = destination / f"{key}.tar.gz"
            paper_reset.stream_volume_backup(volume, archive)
            backups[key] = verify_volume_archive(archive)
        manifest = {"status": "backups_verified", "backup_location": str(destination),
                    "state_volumes": scoped_volumes, "backups": backups,
                    "learning_observation_only": learning_env.get("LEARNING_OBSERVATION_ONLY", "false")}
        (destination / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
        mutated = True
        result = sidecar_reset(scoped_volumes, active_learning_database)
        manifest["reset_verification"] = result
        if services_to_stop:
            # Learning must initialize from its cleaned DB before replay senders resume.
            for service in ["learning", *[s for s in services_to_stop if s != "learning"]]:
                paper_reset.run([*compose_args, "up", "-d", "--no-deps", "--force-recreate", service], env=environment)
                paper_reset.wait_for_healthy([service])
        manifest["status"] = "reset_verified_and_services_restarted"
        (destination / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
        return manifest
    except Exception as error:
        if stopped and not mutated:
            # Backup/preflight failure is non-destructive; restore the exact
            # previously-running set so verification failure does not strand
            # an otherwise untouched deployment.
            try:
                for service in services_to_stop:
                    paper_reset.run([*compose_args, "up", "-d", "--no-deps", service], env=environment)
                    paper_reset.wait_for_healthy([service])
            except Exception as restart_error:
                raise LearningResetError(
                    f"reset aborted before mutation but prior services could not be restored; "
                    f"backup location: {destination}; {restart_error}"
                ) from error
        elif stopped:
            # A partially reset environment is deliberately left quiesced.
            try:
                paper_reset.run([*compose_args, "stop", *services_to_stop])
            except Exception as stop_error:
                raise LearningResetError(f"reset failed and services could not be held stopped; backup: {destination}; {stop_error}") from error
        phase = "after state mutation" if mutated else "before state mutation"
        raise LearningResetError(f"reset failed {phase}; recover from verified backup at {destination}: {error}") from error


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execute", action="store_true", help="perform the reset; default is preflight only")
    parser.add_argument("--backup-dir", default="backups/learning-reset")
    args = parser.parse_args()
    try:
        result = learning_reset(args.execute, args.backup_dir)
    except LearningResetError as error:
        print(f"BLOCKED: {error}", file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
