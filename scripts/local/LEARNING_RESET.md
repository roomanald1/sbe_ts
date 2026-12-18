# Learning reset recovery

`just learning-reset` is a read-only preflight. `just learning-reset true` backs
up the Learning, AutoTrader/Position Management, and Scout volumes, verifies
each archive's SQLite integrity, quiesces Learning and its durable senders,
clears Learning database records and Learning-delivery outboxes, then rebuilds
and restarts only services that were running. It preserves the Learning
minimum-sample configuration, observation-only mode, strategy definitions,
AutoTrader state outside its Learning queues, and all account/position/order
databases.

The command writes a timestamped backup directory beneath
`backups/learning-reset/` with a manifest and SHA-256 hashes. Keep that directory
until the reset has been reviewed. If execution reports a failure after the
backup, affected services are left stopped to prevent partial state from
continuing to publish or replay. Restore the entire named-volume archive(s)
listed in the manifest while all listed services are stopped, then start the
same previously-running services. Do not restore only `learning_state.sqlite`
without its matching WAL files; the archive is the recovery unit. A failed
backup verification aborts before state mutation.

The reset clears Learning-owned tables (including accumulated observations,
statistics, profiles/models, and promotion/replay jobs), AutoTrader's
Learning-derived model/statistics mirrors and delivery queues from both legacy
and epoch-specific AutoTrader databases, plus Scout records, worker result
evidence, and pending candidate batches. Scout configuration/strategy
definitions and financial execution state are not reset. The reset is
repeatable; running it again after a completed reset only
creates another recoverable backup and leaves the same clean Learning state.

Offline regression coverage: `python3 scripts/local/test_learning_reset.py -v`.
