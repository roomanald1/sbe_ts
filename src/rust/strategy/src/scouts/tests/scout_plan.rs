#[cfg(test)]
mod scout_plan_tests {
    use super::*;

    fn service_with_state(path: std::path::PathBuf, persisted: PersistedState) -> ServiceState {
        let strategy_outcomes_by_profile = Arc::clone(&persisted.strategy_outcomes_by_profile);
        let portfolio_instances_by_group = Arc::clone(&persisted.portfolio_instances_by_group);
        ServiceState {
            learning_rsocket_url: "ws://127.0.0.1:10010".into(),
            insights_rsocket_url: "ws://127.0.0.1:10007".into(),
            strategy_outcomes_by_profile,
            portfolio_instances_by_group,
            strategy_outcome_profile_index_ready: Arc::new(std::sync::atomic::AtomicBool::new(
                false,
            )),
            live_scout_maximum_duration_ms: Arc::new(std::sync::RwLock::new(BTreeMap::new())),
            live_profile_snapshot_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
            scout: ScoutState {
                data: Arc::new(Mutex::new(persisted)),
                path,
                flush_lock: Arc::new(Mutex::new(())),
                flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            },
        }
    }

    fn service() -> ServiceState {
        let path = std::env::temp_dir().join(format!(
            "scouts-plan-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        service_with_state(path, PersistedState::default())
    }

    fn candidate(group: &str, profile: &str) -> ScoutPlanCandidate {
        ScoutPlanCandidate {
            generate_group_id: false,
            sample_group_id: group.into(),
            cooldown_key: group.into(),
            profile_key: profile.into(),
            eligible: true,
            parameter_variant: false,
            cooldown_ms: 300_000,
            audit_plans: vec![serde_json::json!({
                "decision_id": format!("{group}-decision"), "scout_exit_scenario": "strategy",
                "status": "scouted", "stage": "decision", "symbol": "BTC-USDT"
            })],
            audit_templates: Vec::new(),
            sample_payload: None,
            daily_policy: None,
            live_policy: None,
        }
    }

    fn soak_carry_payload(sample_id: &str, opened_at_ms: u64) -> ScoutSamplePayload {
        let parameter_key = "carry_minimum_days_to_expiry";
        let value = 6.0;
        let spec = ParameterSpec {
            key: parameter_key.into(),
            label: "Minimum days".into(),
            default: 7.0,
            min: 2.0,
            max: 30.0,
            step: 1.0,
            unit: "days".into(),
            learning_direction: -1.0,
        };
        let spot_ask = 100.0;
        let future_bid = 101.5;
        let basis_percent = (future_bid / spot_ask - 1.0) * 100.0;
        ScoutSamplePayload::DatedCarryProbe(DatedCarryProbe {
            sample_id: sample_id.into(),
            parameter_key: parameter_key.into(),
            parameter_value: value,
            comparison_role: None,
            comparison_id: None,
            comparison_ids: Vec::new(),
            opened_at_ms,
            candidate: strategies::DatedCarryEntryCandidate {
                spot_symbol: "BTCUSDT".into(),
                future_symbol: "BTCUSDT_20261231".into(),
                expiry_ms: opened_at_ms + 10 * 86_400_000,
                days_to_expiry: 10.0,
                quantity: 1.0,
                spot_ask,
                future_bid,
                spot_bid: 99.9,
                future_ask: 101.6,
                basis_percent,
                net_after_budget_percent: basis_percent
                    - strategies::DATED_CARRY_COST_BUDGET_PERCENT,
                eligible: true,
            },
            strategy: "dated-carry".into(),
            profile_symbol: "BTC-USDT".into(),
            parameters: BTreeMap::from([
                (parameter_key.into(), value),
                ("carry_cost_gate_percent".into(), 0.5),
            ]),
            tested_parameters: BTreeMap::from([(parameter_key.into(), value)]),
            parameter_specs: vec![spec],
            would_enter: false,
        })
    }

    #[tokio::test]
    async fn scouts_persists_its_own_configuration() {
        let service = service();
        let configuration = ScoutConfiguration {
            strategies: vec!["live-momentum".into()],
            max_active_samples: 5_000,
            max_active_positions: 10_000,
            ..ScoutConfiguration::default()
        };
        set_scout_configuration(State(service.clone()), Json(configuration))
            .await
            .unwrap();
        let returned = get_scout_configuration(State(service.clone())).await.0;
        assert_eq!(returned.strategies, vec!["live-momentum"]);
        assert_eq!(returned.max_active_samples, 5_000);
        assert_eq!(returned.max_active_positions, 10_000);
        let persisted = load_scout_state(&service.scout.path).unwrap();
        assert_eq!(
            persisted.scout_configuration.strategies,
            returned.strategies
        );
        let _ = std::fs::remove_file(&service.scout.path);
    }

    #[tokio::test]
    async fn plan_applies_batch_cap_cooldown_and_idempotent_retries() {
        let service = service();
        let request = ScoutPlanRequest {
            request_id: "batch-1".into(),
            now_ms: scout_now_ms(),
            max_active_batches: 1,
            max_active_variants_per_profile: 2,
            legacy_cooldowns: BTreeMap::new(),
            legacy_comparisons: Vec::new(),
            candidates: vec![
                candidate("group-a", "BTC:trend"),
                candidate("group-b", "ETH:trend"),
            ],
        };
        let first = create_scout_plan(State(service.clone()), Json(request.clone()))
            .await
            .unwrap()
            .0;
        assert_eq!(first.selected_groups.len(), 1);
        assert_eq!(first.audits[0]["scout"], true);
        assert_eq!(
            first.audits[0]["scout_sample_group_id"],
            first.selected_groups[0]
        );
        let retry = create_scout_plan(State(service.clone()), Json(request.clone()))
            .await
            .unwrap()
            .0;
        assert_eq!(retry.selected_groups, first.selected_groups);
        {
            let mut state = service.scout.data.lock().await;
            state.scout_sample_active_scenarios.clear();
        }
        let repeated_group = &first.selected_groups[0];
        let cooldown = create_scout_plan(
            State(service.clone()),
            Json(ScoutPlanRequest {
                request_id: "batch-2".into(),
                now_ms: request.now_ms + 1,
                max_active_batches: 5,
                legacy_cooldowns: BTreeMap::new(),
                legacy_comparisons: Vec::new(),
                candidates: vec![candidate(repeated_group, "BTC:trend")],
                ..request
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(cooldown.selected_groups.is_empty());
        let _ = std::fs::remove_file(&service.scout.path);
    }

    #[tokio::test]
    async fn production_plan_handler_soaks_five_thousand_durable_scout_instances() {
        use std::time::Instant;

        // This exercises the actual plan handler, SQLite persistence, bounded
        // in-memory cache and restart loader. Candidate identifiers are
        // deterministic test workload data; this is not market/alpha evidence.
        const SCOUTS: usize = 5_000;
        const BATCH: usize = 500; // Production API caps one request at 512.
        let service = service();
        let path = service.scout.path.clone();
        set_scout_configuration(
            State(service.clone()),
            Json(ScoutConfiguration {
                strategies: vec!["live-momentum".into()],
                max_active_samples: SCOUTS,
                max_active_positions: 10_000,
                ..ScoutConfiguration::default()
            }),
        )
        .await
        .unwrap();

        let started = Instant::now();
        let mut tasks = tokio::task::JoinSet::new();
        for batch_index in 0..(SCOUTS / BATCH) {
            let now_ms = scout_now_ms();
            let enqueued_at = Instant::now();
            let service_for_task = service.clone();
            let path_for_task = path.clone();
            let candidates = (0..BATCH)
                .map(|index| {
                    let ordinal = batch_index * BATCH + index;
                    let group = format!("soak-group-{ordinal:05}");
                    let mut candidate = candidate(&group, &format!("BTC:soak:{ordinal:05}"));
                    candidate.parameter_variant = true;
                    candidate.sample_payload = Some(soak_carry_payload(&group, now_ms));
                    candidate.audit_plans[0]["decision_id"] =
                        serde_json::json!(format!("soak-decision-{ordinal:05}"));
                    candidate
                })
                .collect();
            tasks.spawn(async move {
                let response = create_scout_plan(
                    State(service_for_task),
                    Json(ScoutPlanRequest {
                        request_id: format!("soak-request-{batch_index:02}"),
                        now_ms,
                        max_active_batches: SCOUTS,
                        max_active_variants_per_profile: 1,
                        legacy_cooldowns: BTreeMap::new(),
                        legacy_comparisons: Vec::new(),
                        candidates,
                    }),
                )
                .await
                .unwrap()
                .0;
                let db_bytes = std::fs::metadata(&path_for_task)
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                let wal_path = std::path::PathBuf::from(format!("{}-wal", path_for_task.display()));
                let wal_bytes = std::fs::metadata(wal_path)
                    .map(|metadata| metadata.len())
                    .unwrap_or(0);
                let db = rusqlite::Connection::open(&path_for_task).unwrap();
                let instance_rows: usize = db
                    .query_row(
                        "SELECT COUNT(*) FROM scout_records WHERE collection='scout_instances'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .map(usize::try_from)
                    .unwrap()
                    .unwrap();
                let bytes_per_instance =
                    (db_bytes + wal_bytes) as f64 / instance_rows.max(1) as f64;
                (
                    batch_index,
                    response,
                    enqueued_at.elapsed().as_secs_f64() * 1_000.0,
                    instance_rows,
                    db_bytes,
                    wal_bytes,
                    bytes_per_instance,
                )
            });
        }
        let mut selected_ids = BTreeSet::new();
        let mut request_age_ms = Vec::new();
        let mut storage_curve = Vec::new();
        let mut selected_groups_by_batch = BTreeMap::new();
        while let Some(result) = tasks.join_next().await {
            let (
                batch_index,
                response,
                age_ms,
                instance_rows,
                db_bytes,
                wal_bytes,
                bytes_per_instance,
            ) = result.unwrap();
            assert_eq!(response.selected_groups.len(), BATCH);
            selected_groups_by_batch.insert(batch_index, response.selected_groups.clone());
            selected_ids.extend(
                response
                    .audits
                    .iter()
                    .filter_map(|audit| audit["decision_id"].as_str().map(str::to_owned)),
            );
            request_age_ms.push(age_ms);

            storage_curve.push((instance_rows, db_bytes, wal_bytes, bytes_per_instance));
        }
        storage_curve.sort_by_key(|point| point.0);
        assert_eq!(selected_ids.len(), SCOUTS);
        let elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0;

        // Simulate process restart from the authoritative SQLite file and
        // prove oldest and newest instances survive cache eviction/reload.
        let recovered = load_scout_state(&path).unwrap();
        assert!(recovered.scout_instances.len() <= 4_096);
        assert_eq!(recovered.scout_pending_samples.len(), SCOUTS);
        assert_eq!(recovered.scout_sample_active_scenarios.len(), SCOUTS);
        let oldest_id = "soak-decision-00000";
        let newest_id = "soak-decision-04999";
        let oldest = load_scout_instance(&path, oldest_id).unwrap().unwrap();
        let newest = load_scout_instance(&path, newest_id).unwrap().unwrap();
        assert_eq!(oldest["decision_id"], oldest_id);
        assert_eq!(newest["decision_id"], newest_id);
        assert_eq!(selected_ids.len(), SCOUTS);

        let before_retry = recovered.scout_instances.len();
        let restarted_service = service_with_state(path.clone(), recovered);
        let retry = create_scout_plan(
            State(restarted_service.clone()),
            Json(ScoutPlanRequest {
                request_id: "soak-request-00".into(),
                now_ms: scout_now_ms(),
                max_active_batches: SCOUTS,
                max_active_variants_per_profile: 1,
                legacy_cooldowns: BTreeMap::new(),
                legacy_comparisons: Vec::new(),
                candidates: Vec::new(),
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(retry.selected_groups.len(), BATCH);
        assert_eq!(retry.selected_groups, selected_groups_by_batch[&0]);
        assert_eq!(
            before_retry,
            restarted_service
                .scout
                .data
                .lock()
                .await
                .scout_instances
                .len()
        );

        // Emit the measured curve for retained test logs. No absolute storage
        // budget is asserted because the project defines none for this gate.
        let max_request_age_ms = request_age_ms.iter().copied().fold(0.0, f64::max);
        let db = rusqlite::Connection::open(&path).unwrap();
        let persisted_instance_rows: usize = db
            .query_row(
                "SELECT COUNT(*) FROM scout_records WHERE collection='scout_instances'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(usize::try_from)
            .unwrap()
            .unwrap();
        assert_eq!(persisted_instance_rows, SCOUTS);
        let wal_checkpoint = db
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .unwrap();
        eprintln!(
            "SCOUT_5000_SOAK elapsed_ms={elapsed_ms:.3} max_in_flight={} max_enqueue_to_response_age_ms={max_request_age_ms:.3} persisted_instance_rows={persisted_instance_rows} db_wal_growth_bytes_and_bytes_per_instance={storage_curve:?} cache_after_restart={} wal_after_restart_bytes={} wal_checkpoint_busy_log_checkpointed={wal_checkpoint:?}",
            SCOUTS / BATCH,
            before_retry,
            std::fs::metadata(std::path::PathBuf::from(format!("{}-wal", path.display())))
                .map(|metadata| metadata.len())
                .unwrap_or(0)
        );
        drop(db);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(std::path::PathBuf::from(format!("{}-wal", path.display())));
        let _ = std::fs::remove_file(std::path::PathBuf::from(format!("{}-shm", path.display())));
    }

    #[tokio::test]
    async fn plan_prioritizes_the_cohort_with_the_larger_effective_sample_gap() {
        let service = service();
        service.live_profile_snapshot_cache.lock().await.insert(
            "BTC-USDT".into(),
            (
                std::time::Instant::now(),
                serde_json::json!({
                    "walk_forward_evidence": {
                        "BTC-USDT|live-momentum": {"sampleCount": 40, "effectiveSampleSize": 9.0},
                        "ETH-USDT|live-momentum": {"sampleCount": 196, "effectiveSampleSize": 4.8}
                    }
                }),
            ),
        );
        let mut well_sampled = candidate("well-sampled", "BTC:trend");
        well_sampled.audit_plans[0]["strategy"] = serde_json::json!("live-momentum");
        well_sampled.audit_plans[0]["scout_comparison_role"] = serde_json::json!("baseline");
        well_sampled.audit_plans[0]["strategy_parameters"] = serde_json::json!({"lookback": 21.0});
        let mut undersampled = candidate("undersampled", "ETH:trend");
        undersampled.audit_plans[0]["symbol"] = serde_json::json!("ETH-USDT");
        undersampled.audit_plans[0]["strategy"] = serde_json::json!("live-momentum");
        let response = create_scout_plan(
            State(service.clone()),
            Json(ScoutPlanRequest {
                request_id: "effective-n-priority".into(),
                now_ms: scout_now_ms(),
                max_active_batches: 1,
                max_active_variants_per_profile: 1,
                legacy_cooldowns: BTreeMap::new(),
                legacy_comparisons: Vec::new(),
                candidates: vec![well_sampled, undersampled],
            }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(response.selected_groups, vec!["undersampled"]);
        let ledger = load_scout_record::<ScoutSearchLedger>(
            &service.scout.path,
            "scout_search_ledger",
            "effective-n-priority",
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            ledger.selection_metric.as_deref(),
            Some("effective_sample_shortfall_to_10_then_rotation")
        );
        assert_eq!(ledger.selection_target_effective_sample_size, Some(10.0));
        assert_eq!(ledger.baseline_status, "recorded");
        assert_eq!(ledger.baseline_candidates.len(), 1);
        assert_eq!(
            ledger.baseline_candidates[0]["strategy_parameters"]["lookback"],
            21.0
        );
        assert_eq!(
            ledger.candidates.len(),
            4,
            "inputs and expanded candidates are retained"
        );
        let expanded = ledger
            .candidates
            .iter()
            .filter(|candidate| candidate.stage == "expanded")
            .collect::<Vec<_>>();
        assert_eq!(expanded.len(), 2);
        let selected = expanded
            .iter()
            .find(|candidate| candidate.selection_result == "selected")
            .unwrap();
        assert_eq!(selected.effective_sample_size, Some(4.8));
        assert_eq!(selected.selection_metric_value, Some(5.2));
        assert_eq!(selected.priority_rank, Some(0));
        let not_selected = expanded
            .iter()
            .find(|candidate| candidate.selection_result == "not_selected")
            .unwrap();
        assert!(
            not_selected
                .selection_reasons
                .contains(&"active_batch_limit_reached".to_owned())
        );
        assert_eq!(
            ledger.evaluation_window.start_timestamp_ms,
            ledger.as_of_timestamp_ms
        );
        assert_eq!(ledger.evaluation_window.end_timestamp_ms, None);
        let _ = std::fs::remove_file(&service.scout.path);
    }

    #[tokio::test]
    async fn direct_plan_rejects_scouts_for_symbols_outside_the_allowlist() {
        let service = service();
        let mut off_list = candidate("off-list-group", "live-momentum|MON-USDT");
        off_list.audit_plans[0]["symbol"] = serde_json::json!("MON-USDT");
        let result = create_scout_plan(
            State(service.clone()),
            Json(ScoutPlanRequest {
                request_id: "off-list-plan".into(),
                now_ms: scout_now_ms(),
                max_active_batches: 10,
                max_active_variants_per_profile: 10,
                legacy_cooldowns: BTreeMap::new(),
                legacy_comparisons: Vec::new(),
                candidates: vec![off_list],
            }),
        )
        .await;
        assert_eq!(result.unwrap_err().0, StatusCode::BAD_REQUEST);
        assert!(service.scout.data.lock().await.scout_instances.is_empty());
    }

    #[tokio::test]
    async fn rejects_oversized_plan_batches() {
        let service = service();
        let request = ScoutPlanRequest {
            request_id: "oversized".into(),
            now_ms: scout_now_ms(),
            max_active_batches: 1,
            max_active_variants_per_profile: 1,
            legacy_cooldowns: BTreeMap::new(),
            legacy_comparisons: Vec::new(),
            candidates: vec![candidate("x", "p"); 513],
        };
        assert!(
            create_scout_plan(State(service), Json(request))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn plan_limits_active_variants_per_profile() {
        let service = service();
        let mut first = candidate("variant-a", "BTC:momentum");
        first.parameter_variant = true;
        let mut second = candidate("variant-b", "BTC:momentum");
        second.parameter_variant = true;
        service
            .scout
            .data
            .lock()
            .await
            .scout_plan_profiles
            .insert("variant-existing".into(), "BTC:momentum".into());
        let response = create_scout_plan(
            State(service.clone()),
            Json(ScoutPlanRequest {
                request_id: "profile-cap".into(),
                now_ms: scout_now_ms(),
                max_active_batches: 5,
                max_active_variants_per_profile: 1,
                legacy_cooldowns: BTreeMap::new(),
                legacy_comparisons: Vec::new(),
                candidates: vec![first, second],
            }),
        )
        .await
        .unwrap()
        .0;
        assert!(response.selected_groups.is_empty());
        let _ = std::fs::remove_file(service.scout.path);
    }

    #[tokio::test]
    async fn plan_imports_legacy_cooldowns_and_partial_comparison_without_replacing_state() {
        let service = service();
        {
            let mut state = service.scout.data.lock().await;
            state.scout_sample_active_scenarios.insert(
                "owned-active".into(),
                BTreeSet::from(["decision|strategy".into()]),
            );
            state.scout_variant_rotation_cursor = 7;
        }
        let _ = create_scout_plan(
            State(service.clone()),
            Json(ScoutPlanRequest {
                request_id: "legacy-import".into(),
                now_ms: scout_now_ms(),
                max_active_batches: 5,
                max_active_variants_per_profile: 2,
                legacy_cooldowns: BTreeMap::from([("legacy-key".into(), 123)]),
                legacy_comparisons: vec![LegacyScoutComparison {
                    comparison_id: "legacy-pair".into(),
                    baseline_return_percent: Some(0.3),
                    variant_return_percent: None,
                    learning_key: "paired_probe:BTC-USDT:live-momentum:minimum_momentum:0.7".into(),
                    updated_at_ms: 100,
                }],
                candidates: Vec::new(),
            }),
        )
        .await
        .unwrap();
        let state = service.scout.data.lock().await;
        assert_eq!(state.scout_sample_at_ms["legacy-key"], 123);
        assert!(
            state
                .scout_sample_active_scenarios
                .contains_key("owned-active")
        );
        assert_eq!(state.scout_variant_rotation_cursor, 7);
        assert_eq!(
            state.pairs["legacy-pair"].legacy_baseline_return_percent,
            Some(0.3)
        );
        let _ = std::fs::remove_file(service.scout.path.clone());
    }

    #[test]
    fn daily_policy_selects_levels_and_builds_stable_profile_groups() {
        let mut candidate = candidate("", "");
        candidate.generate_group_id = true;
        candidate.sample_group_id.clear();
        candidate.cooldown_key.clear();
        candidate.audit_plans.clear();
        candidate.audit_templates = vec![ScoutAuditTemplate {
            base_audit: serde_json::json!({
                "decision_id": "daily-base", "strategy": "donchian-20-btc200",
                "symbol": "BTC-USDT", "direction": "bullish", "timestamp": 1000,
                "signal_timestamp": 1000, "market_context": "bullish:trend:BTC-USDT:donchian-20-btc200",
                "strategy_decision": {"strategy_parameters": {}, "primary_level": 100.0, "observed_close": 99.6}
            }),
            notional_usd: 10.0,
            learning_context: "scout:context".into(),
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            level_percent: 0.0,
            strategy_only: false,
            parameter_entry_eligible: None,
            parameter_specs: vec![],
        }];
        candidate.daily_policy = Some(DailyScoutPolicy {
            evaluator_decision: "scout".into(),
            selected_scout: false,
            strategy_candidate: true,
            daily_features_present: true,
            independent_non_donchian_strategy: false,
            parameter_key: None,
            parameter_value: None,
        });
        let selected = expand_daily_scout_candidates(&[candidate]);
        assert_eq!(selected.len(), 7);
        assert_eq!(selected[0].audit_templates[0].level_percent, 0.5);
        let (group, cooldown) = generated_scout_group_and_cooldown(&selected[0]).unwrap();
        assert!(group.starts_with("daily-scout-level:0.50|donchian-20-btc200|BTC-USDT|bullish"));
        assert_eq!(
            cooldown,
            "daily|donchian-20-btc200|BTC-USDT|bullish|level:0.50"
        );
    }

    #[test]
    fn paired_daily_parameter_batch_keeps_its_signal_scoped_group_and_cooldown() {
        let mut candidate = candidate("daily-parameter-batch:signal-42", "trend-50-200|BTC-USDT");
        candidate.parameter_variant = true;
        candidate.cooldown_ms = 86_400_000;
        candidate.audit_plans.clear();
        candidate.audit_templates = vec![
            ScoutAuditTemplate {
                base_audit: serde_json::json!({
                    "decision_id":"base", "strategy":"trend-50-200", "symbol":"BTC-USDT",
                    "direction":"bullish", "timestamp":1000, "signal_timestamp":1000,
                    "strategy_decision":{"observed_close":101.0,"strategy_parameters":{"threshold":0.5}}
                }),
                notional_usd: 10.0,
                learning_context: "scout:test:scenario".into(),
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                level_percent: 0.0,
                strategy_only: true,
                parameter_entry_eligible: Some(true),
                parameter_specs: vec![],
            },
            ScoutAuditTemplate {
                base_audit: serde_json::json!({
                    "decision_id":"variant", "strategy":"trend-50-200", "symbol":"BTC-USDT",
                    "direction":"bullish", "timestamp":1000, "signal_timestamp":1000,
                    "scout_parameter_key":"threshold", "scout_parameter_value":0.6,
                    "strategy_decision":{"observed_close":101.0,"strategy_parameters":{"threshold":0.6}}
                }),
                notional_usd: 10.0,
                learning_context: "scout:test:scenario".into(),
                stop_loss_percent: 0.5,
                take_profit_percent: 0.8,
                level_percent: 0.0,
                strategy_only: true,
                parameter_entry_eligible: Some(true),
                parameter_specs: vec![],
            },
        ];
        candidate.daily_policy = Some(DailyScoutPolicy {
            evaluator_decision: "scout".into(),
            selected_scout: true,
            strategy_candidate: true,
            daily_features_present: true,
            independent_non_donchian_strategy: true,
            parameter_key: Some("threshold".into()),
            parameter_value: Some(0.6),
        });
        let selected = expand_daily_scout_candidates(&[candidate]);
        assert_eq!(selected.len(), 1);
        assert!(!selected[0].generate_group_id);
        assert_eq!(
            selected[0].sample_group_id,
            "daily-parameter-batch:signal-42"
        );
        assert_eq!(selected[0].cooldown_key, "daily-parameter-batch:signal-42");
    }

    #[test]
    fn daily_policy_promotes_only_eligible_independent_rejects_to_scout_samples() {
        let mut candidate = candidate("", "");
        candidate.generate_group_id = true;
        candidate.sample_group_id.clear();
        candidate.cooldown_key.clear();
        candidate.audit_plans.clear();
        candidate.audit_templates = vec![ScoutAuditTemplate {
            base_audit: serde_json::json!({
                "decision_id": "independent-reject", "strategy": "trend-50-200", "symbol": "ETH-USDT",
                "direction": "bullish", "timestamp": 1000, "signal_timestamp": 1000,
                "market_context": "bullish:trend:ETH-USDT:trend-50-200",
                "strategy_decision": {"strategy_parameters": {}, "observed_close": 100.0}
            }),
            notional_usd: 5.0,
            learning_context: "scout:test".into(),
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            level_percent: 0.0,
            strategy_only: false,
            parameter_entry_eligible: None,
            parameter_specs: vec![],
        }];
        candidate.daily_policy = Some(DailyScoutPolicy {
            evaluator_decision: "reject".into(),
            selected_scout: false,
            strategy_candidate: true,
            daily_features_present: true,
            independent_non_donchian_strategy: true,
            parameter_key: None,
            parameter_value: None,
        });
        assert_eq!(expand_daily_scout_candidates(&[candidate.clone()]).len(), 8);
        candidate
            .daily_policy
            .as_mut()
            .unwrap()
            .daily_features_present = false;
        assert!(expand_daily_scout_candidates(&[candidate]).is_empty());
    }

    #[test]
    fn service_drops_identical_entry_only_pairs_and_keeps_exit_or_zero_side_pairs() {
        let mut candidate = candidate("pair", "BTC:strategy");
        let make_template = |role: &str, eligible: bool, key: &str| ScoutAuditTemplate {
            base_audit: serde_json::json!({
                "scout_comparison_role": role,
                "scout_comparison_parameter_key": key,
            }),
            notional_usd: 1.0,
            learning_context: "scout:test".into(),
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            level_percent: 0.0,
            strategy_only: true,
            parameter_entry_eligible: Some(eligible),
            parameter_specs: vec![],
        };
        candidate.audit_templates = vec![
            make_template("baseline", true, "minimum_momentum"),
            make_template("variant", true, "minimum_momentum"),
        ];
        assert!(!scout_comparison_changes_exit(&candidate));
        candidate.audit_templates[0].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("minimum_hold_days");
        candidate.audit_templates[1].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("minimum_hold_days");
        assert!(
            !scout_comparison_changes_exit(&candidate),
            "unsupported minimum-hold replay must not be labeled an exit optimizer axis"
        );
        candidate.audit_templates[0].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("take_profit_percent");
        candidate.audit_templates[1].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("take_profit_percent");
        assert!(scout_comparison_changes_exit(&candidate));
        for key in [
            "stop_loss_percent",
            "trailing_activation_percent",
            "trailing_distance_percent",
            "breakeven_activation_percent",
            "profit_protection_giveback_percent",
            "maximum_hold_days",
        ] {
            candidate.audit_templates[0].base_audit["scout_comparison_parameter_key"] =
                serde_json::json!(key);
            candidate.audit_templates[1].base_audit["scout_comparison_parameter_key"] =
                serde_json::json!(key);
            assert!(scout_comparison_changes_exit(&candidate), "{key}");
        }
        candidate.audit_templates[0].parameter_entry_eligible = Some(false);
        candidate.audit_templates[0].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("minimum_momentum");
        candidate.audit_templates[1].base_audit["scout_comparison_parameter_key"] =
            serde_json::json!("minimum_momentum");
        assert!(scout_comparison_changes_exit(&candidate));
    }

    #[test]
    fn live_policy_checks_enabled_strategy_fresh_book_and_sets_midpoint() {
        let mut candidate = candidate("", "live-momentum|BTC-USDT");
        candidate.generate_group_id = true;
        candidate.sample_group_id.clear();
        candidate.cooldown_key.clear();
        candidate.audit_plans.clear();
        candidate.audit_templates = vec![ScoutAuditTemplate {
            base_audit: serde_json::json!({
                "decision_id": "live", "strategy": "live-momentum", "symbol": "BTC-USDT",
                "direction": "bullish", "timestamp": 1000,
                "strategy_decision": {"strategy_parameters": {}}
            }),
            notional_usd: 5.0,
            learning_context: "scout:live:trade:scenario".into(),
            stop_loss_percent: 0.5,
            take_profit_percent: 0.8,
            level_percent: 0.0,
            strategy_only: false,
            parameter_entry_eligible: None,
            parameter_specs: vec![],
        }];
        candidate.live_policy = Some(LiveScoutPolicy {
            now_ms: 10_000,
            strategy_enabled: true,
            book_updated_at_ms: Some(8_000),
            best_bid: Some(99.0),
            best_ask: Some(101.0),
        });
        let selected = expand_daily_scout_candidates(&[candidate.clone()]);
        assert!(selected[0].eligible);
        assert_eq!(
            selected[0].audit_templates[0].base_audit["strategy_decision"]["observed_close"],
            100.0
        );
        candidate.live_policy.as_mut().unwrap().strategy_enabled = false;
        assert!(!expand_daily_scout_candidates(&[candidate])[0].eligible);
    }
}
