fn validate_active_live_strategy_profiles(
    configured: &BTreeMap<String, Vec<strategy::LiveStrategyProfile>>,
) -> Result<(), String> {
    let mut total = 0usize;
    for (strategy_name, profiles) in configured {
        let strategy = Strategy::from_name(strategy_name)
            .ok_or_else(|| format!("Unknown strategy profile set {strategy_name}"))?;
        if strategy.is_legacy_composite() {
            return Err(format!(
                "Legacy strategy {strategy_name} cannot have live profiles"
            ));
        }
        total = total.saturating_add(profiles.len());
        if total > 512 {
            return Err("At most 512 active live strategy profiles may be configured".into());
        }
        let specs = strategy.parameter_specs();
        let mut seen = BTreeSet::new();
        for profile in profiles {
            if profile.profile_symbol.trim().is_empty()
                || !seen.insert(profile.profile_id.clone())
                || profile.parameters.len() != specs.len()
                || profile
                    .parameters
                    .keys()
                    .any(|key| !specs.iter().any(|spec| spec.key.as_str() == key))
                || strategy::profile_id(&profile.profile_symbol, strategy_name, &profile.parameters)
                    != profile.profile_id
            {
                return Err(format!("Invalid or duplicate profile for {strategy_name}"));
            }
            let overrides = profile
                .parameters
                .iter()
                .map(|(key, value)| {
                    (
                        strategy::strategy_parameter_key(&profile.profile_symbol, strategy, key),
                        *value,
                    )
                })
                .collect::<BTreeMap<_, _>>();
            strategy::validate_strategy_parameter_overrides(&overrides)?;
        }
    }
    Ok(())
}

async fn publish_approved_candidate_configuration(
    State(state): State<AutoTraderState>,
    Json(candidate): Json<strategy::ConfiguredCandidate>,
) -> Result<Json<CandidateConfigurationLoadReceipt>, (StatusCode, String)> {
    let identity = manually_approved_candidate_identity(&candidate)
        .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    let key = candidate_configuration_registry_key(&identity);
    let candidate = candidate;
    let loaded_at_ms;
    {
        let mut settings = state.settings.lock().await;
        if settings
            .approved_candidate_configurations
            .iter()
            .any(|(stored_key, stored)| {
                stored_key != &key
                    && stored.configuration.candidate_id == identity.candidate_id
                    && stored.configuration.configuration_version == identity.configuration_version
            })
        {
            return Err((
                StatusCode::CONFLICT,
                "candidate id/version is already registered with a different approved hash".into(),
            ));
        }
        if let Some(existing) = settings.approved_candidate_configurations.get(&key) {
            if loaded_candidate_identity(existing).as_ref() == Ok(&identity) {
                let loaded_at_ms = *settings
                    .approved_candidate_loaded_at_ms
                    .get(&key)
                    .ok_or_else(|| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "loaded candidate receipt timestamp is missing".into(),
                        )
                    })?;
                return Ok(Json(CandidateConfigurationLoadReceipt {
                    candidate_configuration_identity: identity.clone(),
                    loaded: CandidateConfigurationLoad {
                        content_hash: identity.content_hash.clone(),
                        loaded_at_ms,
                    },
                }));
            }
            if existing.configuration != candidate.configuration {
                return Err((
                    StatusCode::CONFLICT,
                    "registered candidate identity is immutable; publish a new version".into(),
                ));
            }
            return Err((
                StatusCode::CONFLICT,
                "candidate identity is registered in an unexpected non-active state".into(),
            ));
        }
        if settings.approved_candidate_configurations.len() >= 512 {
            return Err((
                StatusCode::PAYLOAD_TOO_LARGE,
                "candidate registry is full".into(),
            ));
        }
        if loaded_candidate_identity(&candidate).as_ref() != Ok(&identity) {
            return Err((
                StatusCode::CONFLICT,
                "candidate load changed identity or enabled state".into(),
            ));
        }
        loaded_at_ms = state.now_ms();
        settings
            .approved_candidate_configurations
            .insert(key, candidate);
        settings.approved_candidate_loaded_at_ms.insert(
            candidate_configuration_registry_key(&identity),
            loaded_at_ms,
        );
        request_settings_persist(&state)?;
    }
    persist_settings_snapshot_durable(&state).await?;
    Ok(Json(CandidateConfigurationLoadReceipt {
        candidate_configuration_identity: identity.clone(),
        loaded: CandidateConfigurationLoad {
            content_hash: identity.content_hash.clone(),
            loaded_at_ms,
        },
    }))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CandidateConfigurationRollbackRequest {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    reason: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateConfigurationRollbackReceipt {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    rollback: strategy::ConfigurationRollback,
}

async fn rollback_approved_candidate_configuration(
    State(state): State<AutoTraderState>,
    Json(request): Json<CandidateConfigurationRollbackRequest>,
) -> Result<Json<CandidateConfigurationRollbackReceipt>, (StatusCode, String)> {
    let identity = request.candidate_configuration_identity;
    if request.reason.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "rollback reason is required".into(),
        ));
    }
    let key = candidate_configuration_registry_key(&identity);
    {
        let mut settings = state.settings.lock().await;
        let loaded_at_ms = settings.approved_candidate_loaded_at_ms.get(&key).copied();
        let candidate = settings
            .approved_candidate_configurations
            .get_mut(&key)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    "candidate identity is not registered".into(),
                )
            })?;
        let recomputed_hash = candidate.configuration.content_hash().map_err(|_| {
            (
                StatusCode::CONFLICT,
                "registered candidate hash is invalid".into(),
            )
        })?;
        if candidate.identity() != identity || candidate.content_hash != recomputed_hash {
            return Err((
                StatusCode::CONFLICT,
                "registered candidate identity/hash is stale".into(),
            ));
        }
        if candidate.promotion_state == strategy::PromotionState::RolledBack && !candidate.enabled {
            let rollback = candidate.rollback.clone().ok_or_else(|| {
                (
                    StatusCode::CONFLICT,
                    "revoked candidate is missing its historical receipt".into(),
                )
            })?;
            return Ok(Json(CandidateConfigurationRollbackReceipt {
                candidate_configuration_identity: identity,
                rollback,
            }));
        }
        if loaded_candidate_identity(candidate).as_ref() != Ok(&identity) {
            return Err((
                StatusCode::CONFLICT,
                "only the exact loaded, disabled candidate can be revoked".into(),
            ));
        }
        let rolled_back_at_ms = state.now_ms().max(
            loaded_at_ms
                .map(|loaded_at| loaded_at.saturating_add(1))
                .unwrap_or_default(),
        );
        candidate.enabled = false;
        candidate.promotion_state = strategy::PromotionState::RolledBack;
        candidate.rollback = Some(strategy::ConfigurationRollback {
            rolled_back_at_ms,
            reason: request.reason,
        });
        request_settings_persist(&state)?;
    }
    persist_settings_snapshot_durable(&state).await?;
    let settings = state.settings.lock().await;
    let candidate = settings
        .approved_candidate_configurations
        .get(&key)
        .ok_or_else(|| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "rolled-back candidate disappeared".into(),
            )
        })?;
    let rollback = candidate.rollback.clone().ok_or_else(|| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "rollback receipt was not persisted".into(),
        )
    })?;
    Ok(Json(CandidateConfigurationRollbackReceipt {
        candidate_configuration_identity: identity,
        rollback,
    }))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateConfigurationLoadReceipt {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    loaded: CandidateConfigurationLoad,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CandidateConfigurationLoad {
    content_hash: String,
    loaded_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CandidatePaperParityGateRequest {
    approval: QeprPaperApproval,
}

async fn enable_candidate_paper_parity_gate(
    State(state): State<AutoTraderState>,
    Json(request): Json<CandidatePaperParityGateRequest>,
) -> Result<Json<CandidatePaperParityGateReceipt>, (StatusCode, String)> {
    let approval = request.approval;
    let identity = approval.candidate_configuration_identity.clone();
    validate_qepr_paper_approval(&approval, &identity, state.now_ms())
        .map_err(|error| (StatusCode::FORBIDDEN, error))?;
    let key = candidate_configuration_registry_key(&identity);
    let receipt;
    {
        let mut settings = state.settings.lock().await;
        if resolve_loaded_candidate_configuration(&settings, &identity).is_none()
            || !frozen_qepr_candidate_is_registered(&settings, &identity)
        {
            return Err((
                StatusCode::CONFLICT,
                "paper/parity gate identity is not an exact loaded candidate in the frozen QEPR portfolio".into(),
            ));
        }
        let requested = CandidatePaperParityGateReceipt {
            candidate_configuration_identity: Some(identity.clone()),
            enabled: true,
            approved_by: approval.approver_id.clone(),
            paper_evidence_id: approval.paper_execution_evidence.evidence_id.clone(),
            paper_evidence_hash: approval.paper_execution_evidence.content_hash.clone(),
            parity_evidence_id: approval
                .research_runtime_parity_evidence
                .evidence_id
                .clone(),
            parity_evidence_hash: approval
                .research_runtime_parity_evidence
                .content_hash
                .clone(),
            enabled_at_ms: state.now_ms().max(1),
            approval: Some(approval),
        };
        if let Some(existing) = settings.candidate_paper_parity_gates.get(&key) {
            let same_evidence = existing.candidate_configuration_identity.as_ref()
                == Some(&identity)
                && existing.approval == requested.approval;
            if same_evidence && existing.enabled {
                return Ok(Json(existing.clone()));
            }
            return Err((
                StatusCode::CONFLICT,
                "candidate paper/parity gate receipt is immutable; load a new candidate version"
                    .into(),
            ));
        }
        settings
            .candidate_paper_parity_gates
            .insert(key, requested.clone());
        request_settings_persist(&state)?;
        receipt = requested;
    }
    persist_settings_snapshot_durable(&state).await?;
    Ok(Json(receipt))
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CandidatePaperParityGateStateRequest {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    enabled: bool,
}

async fn set_candidate_paper_parity_gate_state(
    State(state): State<AutoTraderState>,
    Json(request): Json<CandidatePaperParityGateStateRequest>,
) -> Result<Json<CandidatePaperParityGateReceipt>, (StatusCode, String)> {
    let key = candidate_configuration_registry_key(&request.candidate_configuration_identity);
    let receipt;
    {
        let mut settings = state.settings.lock().await;
        let candidate = settings
            .approved_candidate_configurations
            .get(&key)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    "candidate identity is not registered".into(),
                )
            })?;
        if loaded_candidate_identity(candidate).as_ref()
            != Ok(&request.candidate_configuration_identity)
        {
            return Err((
                StatusCode::CONFLICT,
                "candidate identity/hash is not the exact loaded configuration".into(),
            ));
        }
        let existing = settings
            .candidate_paper_parity_gates
            .get_mut(&key)
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    "candidate has no paper approval receipt".into(),
                )
            })?;
        if existing.candidate_configuration_identity.as_ref()
            != Some(&request.candidate_configuration_identity)
            || existing.approval.as_ref().is_none_or(|approval| {
                validate_qepr_paper_approval(
                    approval,
                    &request.candidate_configuration_identity,
                    state.now_ms(),
                )
                .is_err()
            })
        {
            return Err((
                StatusCode::CONFLICT,
                "candidate paper approval is invalid or expired".into(),
            ));
        }
        existing.enabled = request.enabled;
        if request.enabled {
            existing.enabled_at_ms = state.now_ms().max(1);
        }
        receipt = existing.clone();
        request_settings_persist(&state)?;
    }
    persist_settings_snapshot_durable(&state).await?;
    Ok(Json(receipt))
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfiguredCandidateRuntimeState {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    loaded: bool,
    candidate_enabled: bool,
    paper_approved: bool,
    paper_approval_enabled: bool,
    strict_execution_eligible: bool,
}

async fn get_configured_candidate_runtime_state(
    State(state): State<AutoTraderState>,
) -> Json<Vec<ConfiguredCandidateRuntimeState>> {
    let settings = state.settings.lock().await;
    let now_ms = state.now_ms();
    let mut rows = settings
        .approved_candidate_configurations
        .values()
        .filter_map(|candidate| {
            let identity = loaded_candidate_identity(candidate).ok()?;
            let gate = settings
                .candidate_paper_parity_gates
                .get(&candidate_configuration_registry_key(&identity));
            let approved = gate
                .and_then(|receipt| receipt.approval.as_ref())
                .is_some_and(|approval| {
                    validate_qepr_paper_approval(approval, &identity, now_ms).is_ok()
                });
            let gate_enabled = gate.is_some_and(|receipt| receipt.enabled);
            let strict_eligible =
                candidate_paper_parity_gate_enabled_at(&settings, &identity, now_ms)
                    && frozen_qepr_candidate_is_registered(&settings, &identity);
            Some(ConfiguredCandidateRuntimeState {
                candidate_configuration_identity: identity,
                loaded: true,
                candidate_enabled: candidate.enabled,
                paper_approved: approved,
                paper_approval_enabled: gate_enabled,
                strict_execution_eligible: approved && gate_enabled && strict_eligible,
            })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a.candidate_configuration_identity
            .candidate_id
            .cmp(&b.candidate_configuration_identity.candidate_id)
    });
    Json(rows)
}

async fn get_configured_candidate_registrations(
    State(state): State<AutoTraderState>,
) -> Json<Vec<strategy::ConfiguredCandidate>> {
    let settings = state.settings.lock().await;
    let mut rows = settings
        .approved_candidate_configurations
        .values()
        .cloned()
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a.configuration
            .candidate_id
            .cmp(&b.configuration.candidate_id)
    });
    Json(rows)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FrozenQeprCandidateConfiguration {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    configuration: strategy::core::StrategyConfiguration,
    research_source: String,
    research_reference_trade_sha256: String,
}

async fn get_frozen_qepr_candidate_configurations(
    State(state): State<AutoTraderState>,
) -> Json<Vec<FrozenQeprCandidateConfiguration>> {
    let settings = state.settings.lock().await;
    let mut rows = settings
        .qepr_observation_registry
        .values()
        .map(|registration| FrozenQeprCandidateConfiguration {
            candidate_configuration_identity: registration.candidate_configuration_identity.clone(),
            configuration: registration.configuration.clone(),
            research_source: registration.research_source.clone(),
            research_reference_trade_sha256: registration.research_reference_trade_sha256.clone(),
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a.candidate_configuration_identity
            .candidate_id
            .cmp(&b.candidate_configuration_identity.candidate_id)
    });
    Json(rows)
}

async fn get_configured_candidate_paper_approvals(
    State(state): State<AutoTraderState>,
) -> Json<Vec<CandidatePaperParityGateReceipt>> {
    let settings = state.settings.lock().await;
    let mut rows = settings
        .candidate_paper_parity_gates
        .values()
        .cloned()
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| {
        a.candidate_configuration_identity
            .as_ref()
            .map(|i| &i.candidate_id)
            .cmp(
                &b.candidate_configuration_identity
                    .as_ref()
                    .map(|i| &i.candidate_id),
            )
    });
    Json(rows)
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QeprObservationSnapshot {
    configured_candidate_count: usize,
    configured_candidate_observation_count: usize,
    configured_candidate_execution_evaluation_count: usize,
    qepr_observation_record_count: usize,
    configured_candidate_observations_truncated: bool,
    configured_candidate_execution_evaluations_truncated: bool,
    qepr_observation_records_truncated: bool,
    configured_candidate_observations: Vec<ConfiguredCandidateObservation>,
    configured_candidate_execution_evaluations: Vec<ConfiguredCandidateExecutionEvaluation>,
    qepr_observation_records: Vec<QeprObservationRecord>,
}

async fn get_configured_candidate_observations(
    State(state): State<AutoTraderState>,
) -> Json<QeprObservationSnapshot> {
    // Execution history is bounded at the producer to 8,192 source/revision
    // records. Return the full retained window so callers can distinguish a
    // genuinely empty period from a response truncated by this projection.
    const MAX_OBSERVATIONS_PER_COLLECTION: usize = 8_192;
    let settings = state.settings.lock().await;
    let mut configured_candidate_observations = settings
        .configured_candidate_observations
        .values()
        .cloned()
        .collect::<Vec<_>>();
    configured_candidate_observations.sort_by(|a, b| {
        a.candidate_configuration_identity
            .candidate_id
            .cmp(&b.candidate_configuration_identity.candidate_id)
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.timeframe.cmp(&b.timeframe))
    });
    let mut qepr_observation_records = settings
        .qepr_observation_records
        .values()
        .cloned()
        .collect::<Vec<_>>();
    let mut configured_candidate_execution_evaluations = settings
        .configured_candidate_execution_evaluations
        .values()
        .cloned()
        .collect::<Vec<_>>();
    configured_candidate_execution_evaluations.sort_by(|a, b| {
        a.candidate_configuration_identity
            .candidate_id
            .cmp(&b.candidate_configuration_identity.candidate_id)
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.timeframe.cmp(&b.timeframe))
    });
    qepr_observation_records.sort_by(|a, b| {
        a.candidate_configuration_identity
            .candidate_id
            .cmp(&b.candidate_configuration_identity.candidate_id)
            .then_with(|| a.symbol.cmp(&b.symbol))
            .then_with(|| a.timeframe.cmp(&b.timeframe))
    });
    let configured_candidate_observation_count = configured_candidate_observations.len();
    let configured_candidate_execution_evaluation_count =
        configured_candidate_execution_evaluations.len();
    let qepr_observation_record_count = qepr_observation_records.len();
    let configured_candidate_observations_truncated =
        configured_candidate_observation_count > MAX_OBSERVATIONS_PER_COLLECTION;
    let configured_candidate_execution_evaluations_truncated =
        configured_candidate_execution_evaluation_count > MAX_OBSERVATIONS_PER_COLLECTION;
    let qepr_observation_records_truncated =
        qepr_observation_record_count > MAX_OBSERVATIONS_PER_COLLECTION;
    configured_candidate_observations.truncate(MAX_OBSERVATIONS_PER_COLLECTION);
    configured_candidate_execution_evaluations.truncate(MAX_OBSERVATIONS_PER_COLLECTION);
    qepr_observation_records.truncate(MAX_OBSERVATIONS_PER_COLLECTION);
    Json(QeprObservationSnapshot {
        configured_candidate_count: settings.qepr_observation_registry.len(),
        configured_candidate_observation_count,
        configured_candidate_execution_evaluation_count,
        qepr_observation_record_count,
        configured_candidate_observations_truncated,
        configured_candidate_execution_evaluations_truncated,
        qepr_observation_records_truncated,
        configured_candidate_observations,
        configured_candidate_execution_evaluations,
        qepr_observation_records,
    })
}

fn manually_approved_candidate_identity(
    candidate: &strategy::ConfiguredCandidate,
) -> Result<strategy::CandidateConfigurationIdentity, String> {
    let recomputed_hash = candidate
        .configuration
        .content_hash()
        .map_err(|_| "candidate configuration cannot be canonically hashed".to_owned())?;
    let valid_approval = candidate.approval.as_ref().is_some_and(|approval| {
        !approval.approver_id.trim().is_empty()
            && approval.approved_at_ms > 0
            && approval.approved_content_hash == recomputed_hash
    });
    if candidate.content_hash != recomputed_hash
        || candidate.configuration.candidate_id.trim().is_empty()
        || candidate.configuration.configuration_version == 0
        || candidate.enabled
        || candidate.automatic_promotion
        || candidate.rollback.is_some()
        || candidate.validation_state != strategy::ConfigurationValidationState::SchemaValid
        || candidate.promotion_state != strategy::PromotionState::Approved
        || !valid_approval
        || candidate.activation.is_some()
    {
        return Err(
            "candidate must be manually approved for the exact current hash and remain unactivated"
                .into(),
        );
    }
    Ok(candidate.identity())
}

async fn get_learning_control(
    State(_state): State<AutoTraderState>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let response = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Get,
        "/runtime-control",
        None,
    )
    .await
    .map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("Learning control read failed: {error}"),
        )
    })?;
    if !(200..300).contains(&response.status) {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!("Learning control read returned {}", response.status),
        ));
    }
    Ok(Json(response.body))
}

async fn set_learning_control(
    State(state): State<AutoTraderState>,
    Json(request): Json<LearningControlRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    if !matches!(
        request.promotion_approval_mode.as_str(),
        "manual" | "automatic"
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            "promotion_approval_mode must be manual or automatic".into(),
        ));
    }
    let timestamp = state.now_ms();
    let before = {
        let mut settings = state.settings.lock().await;
        let before = serde_json::json!({
            "learning_enabled": settings.learning_enabled,
            "observation_only": settings.learning_observation_only,
            "promotion_approval_mode": settings.promotion_approval_mode,
        });
        // Gate local exploratory routes before attempting cross-service
        // propagation. A failed Learning call therefore fails closed.
        settings.learning_enabled = false;
        request_settings_persist(&state)?;
        before
    };
    persist_settings_snapshot_durable(&state).await?;
    let response = crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Put,
        "/runtime-control",
        Some(serde_json::json!({
            "learning_enabled": request.learning_enabled,
            "observation_only": request.observation_only,
            "promotion_approval_mode": request.promotion_approval_mode,
        })),
    )
    .await
    .map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("Learning control propagation failed; AutoTrader remains fail-closed: {error}"),
        )
    })?;
    if !(200..300).contains(&response.status) {
        return Err((
            StatusCode::BAD_GATEWAY,
            format!(
                "Learning control propagation returned {}; AutoTrader remains fail-closed",
                response.status
            ),
        ));
    }
    let timestamp = timestamp.max(response.body["updated_at_ms"].as_u64().unwrap_or_default());
    {
        let mut settings = state.settings.lock().await;
        settings.learning_enabled = request.learning_enabled;
        settings.learning_observation_only = request.observation_only;
        settings.promotion_approval_mode = request.promotion_approval_mode.clone();
        settings.learning_control_audit.push(serde_json::json!({
            "updated_at_ms": timestamp,
            "before": before,
            "learning_enabled": request.learning_enabled,
            "observation_only": request.observation_only,
            "promotion_approval_mode": request.promotion_approval_mode,
        }));
        if settings.learning_control_audit.len() > 128 {
            settings.learning_control_audit.remove(0);
        }
        request_settings_persist(&state)?;
    }
    if let Err(error) = persist_settings_snapshot_durable(&state).await {
        let _ = crate::service_rpc::learning_request(
            strategy::ScoutWorkerHttpMethod::Put,
            "/runtime-control",
            Some(serde_json::json!({
                "learning_enabled": false,
                "observation_only": request.observation_only,
                "promotion_approval_mode": request.promotion_approval_mode,
            })),
        )
        .await;
        state.settings.lock().await.learning_enabled = false;
        return Err(error);
    }
    get_learning_control(State(state)).await
}

async fn set_enabled(
    State(state): State<AutoTraderState>,
    Json(request): Json<EnabledRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if request.enabled {
        sync_auto_positions(&state).await?;
    }
    state.enabled.store(request.enabled, Ordering::Relaxed);
    let mut settings = state.settings.lock().await;
    settings.enabled = request.enabled;
    if let Err(error) = request_settings_persist(&state) {
        crate::service_log!(
            "ERROR",
            "Could not persist Auto Trader enabled state: {}",
            error.1
        );
    }
    notify_live_profile_updates(&state);
    Ok(Json(status(&state, &settings)))
}

async fn set_entries_paused(
    State(state): State<AutoTraderState>,
    Json(request): Json<EntryPauseRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if request.paused {
        state.entries_paused.store(true, Ordering::Release);
        let mut settings = state.settings.lock().await;
        settings.entries_paused = true;
        request_settings_persist(&state)?;
        drop(settings);
        persist_settings_snapshot_durable(&state).await?;
    } else if state.entries_paused.load(Ordering::Acquire) {
        {
            let mut settings = state.settings.lock().await;
            settings.entries_paused = false;
            request_settings_persist(&state)?;
        }
        if let Err(error) = persist_settings_snapshot_durable(&state).await {
            let mut settings = state.settings.lock().await;
            settings.entries_paused = true;
            request_settings_persist(&state)?;
            return Err(error);
        }
        state.entries_paused.store(false, Ordering::Release);
    }
    let settings = state.settings.lock().await;
    Ok(Json(status(&state, &settings)))
}

async fn update_settings(
    State(state): State<AutoTraderState>,
    Json(request): Json<SettingsRequest>,
) -> Result<Json<StatusResponse>, (StatusCode, String)> {
    if !request.max_order_notional.is_finite()
        || request.max_order_notional <= 0.0
        || !request.daily_notional_limit.is_finite()
        || request.daily_notional_limit < request.max_order_notional
        || !request.daily_realized_loss_limit.is_finite()
        || request.daily_realized_loss_limit <= 0.0
        || !request.exploration_percent.is_finite()
        || !(0.0..=100.0).contains(&request.exploration_percent)
        || request
            .risk_appetite
            .is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value))
        || request
            .take_profit_percent
            .is_some_and(|value| !valid_take_profit_setting(value))
        || request
            .vwap_duration_minutes
            .is_some_and(|value| !(5..=390).contains(&value))
        || request
            .vwap_participation_percent
            .is_some_and(|value| !value.is_finite() || !(1.0..=50.0).contains(&value))
        || request
            .limit_offset_bps
            .is_some_and(|value| !value.is_finite() || !(-10.0..=10.0).contains(&value))
        || request
            .trigger_offset_bps
            .is_some_and(|value| !value.is_finite() || !(5.0..=100.0).contains(&value))
        || request
            .trailing_distance_percent
            .is_some_and(|value| !value.is_finite() || !(0.05..=1.0).contains(&value))
        || request
            .max_entries_per_auto_position
            .is_some_and(|value| !(1..=10).contains(&value))
        || request
            .closed_trade_window
            .is_some_and(|value| !(1..=5000).contains(&value))
        || request
            .minimum_scout_parameter_samples
            .is_some_and(|value| !(2..=100).contains(&value))
        || !(1..=20).contains(&request.max_open_positions)
        || request
            .max_intraday_open_positions
            .is_some_and(|value| value > 20)
        || request
            .max_daily_open_positions
            .is_some_and(|value| value > 20)
    {
        return Err((StatusCode::BAD_REQUEST, "Order and total notional limits must be positive with total notional at least the per-order limit; daily loss cap must be positive, exploration must be between 0% and 100%, max open positions must be 1–20, entries per position must be 1–10, and scout samples must be 2–100".into()));
    }
    if let Some(overrides) = request.strategy_parameter_overrides.as_ref() {
        validate_strategy_parameter_overrides(overrides)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    }
    if let Some(profiles) = request.active_live_strategy_profiles.as_ref() {
        validate_active_live_strategy_profiles(profiles)
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
    }
    if request
        .reset_strategy_profile
        .as_ref()
        .is_some_and(|profile| {
            profile.symbol.trim().is_empty() || Strategy::from_name(&profile.strategy).is_none()
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "A symbol and known strategy are required to reset a strategy profile".into(),
        ));
    }
    let mut settings = state.settings.lock().await;
    let active_historical_selection = settings
        .active_portfolio_revision
        .as_ref()
        .into_iter()
        .flat_map(|revision| revision.entries.values())
        .filter(|entry| entry.status == strategy::PortfolioEntryStatus::Enabled)
        .filter_map(|entry| Strategy::from_name(&entry.strategy_id))
        .map(|strategy| strategy.as_str().to_owned())
        .collect::<BTreeSet<_>>();
    if request.strategies.as_ref().is_some_and(|strategies| {
        strategies
            .iter()
            .map(|strategy| strategy.as_str().to_owned())
            .collect::<BTreeSet<_>>()
            != active_historical_selection
    }) || request.strategy.is_some_and(|strategy| {
        active_historical_selection != BTreeSet::from([strategy.as_str().to_owned()])
    }) {
        return Err((
            StatusCode::CONFLICT,
            "strategy membership is managed by the active portfolio revision; use the validated portfolio activation route".into(),
        ));
    }
    reset_daily_budget(&mut settings);
    if request.daily_notional_limit < settings.used_notional_today {
        return Err((
            StatusCode::CONFLICT,
            "Total notional limit cannot be less than the Auto Trader's current allocation".into(),
        ));
    }
    settings.max_order_notional = request.max_order_notional;
    if let Some(enabled) = request.signal_strategies_enabled {
        settings.signal_strategies_enabled = enabled;
    }
    if let Some(authorized) = request.exploratory_execution_authorized {
        settings.exploratory_execution_authorized = authorized;
    }
    settings.daily_notional_limit = request.daily_notional_limit;
    settings.daily_realized_loss_limit = request.daily_realized_loss_limit;
    settings.exploration_percent = request.exploration_percent;
    if let Some(value) = request.risk_appetite {
        settings.risk_appetite = value;
    }
    if let Some(value) = request.take_profit_percent {
        settings.take_profit_percent = value;
    }
    settings.max_open_positions = request.max_open_positions;
    if let Some(value) = request.max_intraday_open_positions {
        settings.max_intraday_open_positions = value;
    }
    if let Some(value) = request.max_daily_open_positions {
        settings.max_daily_open_positions = value;
    }
    if let Some(value) = request.max_entries_per_auto_position {
        settings.max_entries_per_auto_position = value;
    }
    if let Some(value) = request.vwap_duration_minutes {
        settings.vwap_duration_minutes = value;
    }
    if let Some(value) = request.vwap_participation_percent {
        settings.vwap_participation_percent = value;
    }
    if let Some(value) = request.limit_offset_bps {
        settings.limit_offset_bps = value;
    }
    if let Some(value) = request.trigger_offset_bps {
        settings.trigger_offset_bps = value;
    }
    if let Some(value) = request.trailing_distance_percent {
        settings.trailing_distance_percent = value;
    }
    if let Some(value) = request.closed_trade_window {
        settings.closed_trade_window = value;
        let closed_count = settings.closed_trade_returns_percent.len();
        settings
            .closed_trade_audit
            .resize(closed_count, ClosedTradeAuditRecord::default());
        settings.closed_trade_audit.truncate(closed_count);
        let excess = settings
            .closed_trade_returns_percent
            .len()
            .saturating_sub(value);
        if excess > 0 {
            settings.closed_trade_returns_percent.drain(0..excess);
            settings.closed_trade_audit.drain(0..excess);
            let timestamp_excess = excess.min(settings.closed_trade_timestamps_ms.len());
            let realized_excess = excess.min(settings.closed_trade_realized_usd.len());
            let fees_excess = excess.min(settings.closed_trade_fees_usd.len());
            settings
                .closed_trade_timestamps_ms
                .drain(0..timestamp_excess);
            settings.closed_trade_realized_usd.drain(0..realized_excess);
            settings.closed_trade_fees_usd.drain(0..fees_excess);
        }
    }
    if let Some(value) = request.minimum_scout_parameter_samples {
        settings.minimum_live_scout_parameter_samples = value;
    }
    if let Some(overrides) = request.strategy_parameter_overrides {
        settings.strategy_parameter_overrides = overrides;
    }
    if let Some(profiles) = request.active_live_strategy_profiles {
        settings.active_live_strategy_profiles = profiles;
    }
    if let Some(profile) = request.reset_strategy_profile {
        let marker = format!(":{}:{}:", profile.symbol, profile.strategy);
        settings.learning.retain(|key, _| !key.contains(&marker));
        let prefix = format!("{}:{}:", profile.symbol, profile.strategy);
        settings
            .strategy_parameter_overrides
            .retain(|key, _| !key.starts_with(&prefix));
        if let Some(profiles) = settings
            .active_live_strategy_profiles
            .get_mut(&profile.strategy)
        {
            profiles.retain(|candidate| candidate.profile_symbol != profile.symbol);
        }
    }
    if request.reset_learning {
        settings.learning.clear();
        settings.learned_strategy_size_multipliers.clear();
        settings.recent_profile_context_returns.clear();
        settings.strategy_parameter_overrides.clear();
        settings.closed_trade_returns_percent.clear();
        settings.closed_trade_timestamps_ms.clear();
        settings.closed_trade_realized_usd.clear();
        settings.closed_trade_fees_usd.clear();
        settings.closed_trade_audit.clear();
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or_default();
        settings.paper_learning_exploration_until_ms =
            now_ms.saturating_add(LEARNING_RESET_PAPER_EXPLORATION_DURATION_MS);
    }
    // Settings API updates can alter entry risk, policy, Learning, and
    // execution gates. Advance before releasing the Settings guard.
    settings.advance_entry_decision_revision();
    request_settings_persist(&state)?;
    notify_live_profile_updates(&state);
    let minimum_scout_parameter_samples = settings.minimum_live_scout_parameter_samples;
    drop(settings);

    match crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Put,
        "/config/scout-parameter-samples",
        Some(serde_json::json!({ "minimum_samples": minimum_scout_parameter_samples })),
    )
    .await
    {
        Ok(response) if (200..300).contains(&response.status) => {}
        Ok(response) => crate::service_log!(
            "ERROR",
            "Could not sync scout sample minimum to Learning service: {}",
            response.status
        ),
        Err(error) => crate::service_log!(
            "ERROR",
            "Could not sync scout sample minimum to Learning service: {}",
            error
        ),
    }

    if request.reset_learning {
        *state.latest_execution_parameters.lock().await = None;
    }
    let settings = state.settings.lock().await;
    Ok(Json(status(&state, &settings)))
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PortfolioActivationRequest {
    expected_active_revision_id: String,
    proposed_revision: strategy::PortfolioRevision,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PortfolioRollbackRequest {
    expected_active_revision_id: String,
    target_revision_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PortfolioRuntimeStateResponse {
    active_revision: Option<strategy::PortfolioRevision>,
    revision_history: BTreeMap<String, strategy::PortfolioRevision>,
    learning_promotion_enabled: bool,
}

async fn get_portfolio_runtime_state(
    State(state): State<AutoTraderState>,
) -> Json<PortfolioRuntimeStateResponse> {
    let settings = state.settings.lock().await;
    Json(PortfolioRuntimeStateResponse {
        active_revision: settings.active_portfolio_revision.clone(),
        revision_history: settings.portfolio_revision_history.clone(),
        learning_promotion_enabled: settings.learning_portfolio_promotion_enabled,
    })
}

async fn activate_portfolio_revision(
    State(state): State<AutoTraderState>,
    Json(request): Json<PortfolioActivationRequest>,
) -> Result<Json<PortfolioRuntimeStateResponse>, (StatusCode, String)> {
    let _cycle_guard = state.cycle_lock.lock().await;
    let now_ms = state.now_ms();
    update_settings_durable(&state, move |settings| {
        let active_id = settings
            .active_portfolio_revision
            .as_ref()
            .map(|revision| revision.revision_id.as_str())
            .unwrap_or_default();
        if active_id != request.expected_active_revision_id {
            return Err("active portfolio revision changed; reload before activation".into());
        }
        if settings.learning_portfolio_promotion_enabled {
            return Err("automatic Learning promotion must remain disabled".into());
        }
        activate_validated_portfolio_revision(
            settings,
            request.proposed_revision,
            now_ms,
            "manual_activation",
        )
        .map_err(|error| error)
    })
    .await?;
    let settings = state.settings.lock().await;
    Ok(Json(PortfolioRuntimeStateResponse {
        active_revision: settings.active_portfolio_revision.clone(),
        revision_history: settings.portfolio_revision_history.clone(),
        learning_promotion_enabled: settings.learning_portfolio_promotion_enabled,
    }))
}

async fn rollback_portfolio_revision(
    State(state): State<AutoTraderState>,
    Json(request): Json<PortfolioRollbackRequest>,
) -> Result<Json<PortfolioRuntimeStateResponse>, (StatusCode, String)> {
    let _cycle_guard = state.cycle_lock.lock().await;
    let now_ms = state.now_ms();
    update_settings_durable(&state, move |settings| {
        let active_id = settings
            .active_portfolio_revision
            .as_ref()
            .map(|revision| revision.revision_id.as_str())
            .unwrap_or_default();
        if active_id != request.expected_active_revision_id {
            return Err("active portfolio revision changed; reload before rollback".into());
        }
        let target = settings
            .portfolio_revision_history
            .get(&request.target_revision_id)
            .cloned()
            .ok_or_else(|| "rollback target revision not found".to_owned())?;
        activate_validated_portfolio_revision(
            settings,
            target,
            now_ms,
            &format!("manual_rollback:{}", request.target_revision_id),
        )
        .map_err(|error| error)
    })
    .await?;
    let settings = state.settings.lock().await;
    Ok(Json(PortfolioRuntimeStateResponse {
        active_revision: settings.active_portfolio_revision.clone(),
        revision_history: settings.portfolio_revision_history.clone(),
        learning_promotion_enabled: settings.learning_portfolio_promotion_enabled,
    }))
}

fn valid_take_profit_setting(value: f64) -> bool {
    value.is_finite() && (0.05..=10.0).contains(&value)
}

#[cfg(test)]
mod take_profit_setting_tests {
    use super::valid_take_profit_setting;

    #[test]
    fn accepts_the_preserved_paper_target_and_rejects_invalid_bounds() {
        assert!(valid_take_profit_setting(0.75));
        assert!(!valid_take_profit_setting(0.0));
        assert!(!valid_take_profit_setting(0.049));
        assert!(!valid_take_profit_setting(10.01));
        assert!(!valid_take_profit_setting(f64::NAN));
    }
}

#[cfg(test)]
mod legacy_allocation_request_tests {
    use super::SettingsRequest;

    #[test]
    fn accepts_but_ignores_legacy_manual_allocation_fields() {
        let request: SettingsRequest = serde_json::from_value(serde_json::json!({
            "max_order_notional": 100.0,
            "daily_notional_limit": 1000.0,
            "daily_realized_loss_limit": 10.0,
            "exploration_percent": 2.0,
            "max_open_positions": 10,
            "daily_strategy_notional_limit": 0.0,
            "intraday_notional_limit": 0.0,
            "daily_strategy_budgets": {"donchian-20-btc200": 0.0},
            "intraday_strategy_budgets": {"live-momentum": 50000.0}
        }))
        .expect("older clients' unknown allocation keys remain forward compatible");
        assert_eq!(request.daily_notional_limit, 1000.0);
        assert_eq!(request.max_order_notional, 100.0);
    }

    #[test]
    fn exploratory_execution_authorization_is_explicit_and_independent() {
        let omitted: SettingsRequest = serde_json::from_value(serde_json::json!({
            "max_order_notional": 100.0,
            "daily_notional_limit": 1000.0,
            "daily_realized_loss_limit": 10.0,
            "exploration_percent": 2.0,
            "max_open_positions": 10
        }))
        .expect("legacy settings payload remains valid");
        assert_eq!(omitted.exploratory_execution_authorized, None);

        let explicit: SettingsRequest = serde_json::from_value(serde_json::json!({
            "max_order_notional": 100.0,
            "daily_notional_limit": 1000.0,
            "daily_realized_loss_limit": 10.0,
            "exploration_percent": 2.0,
            "max_open_positions": 10,
            "exploratory_execution_authorized": true
        }))
        .expect("explicit exploratory authorization is accepted");
        assert_eq!(explicit.exploratory_execution_authorized, Some(true));
    }
}

#[cfg(test)]
mod active_live_profile_tests {
    use super::*;

    fn profile(
        strategy: Strategy,
        symbol: &str,
        parameter_value: Option<f64>,
    ) -> strategy::LiveStrategyProfile {
        let mut parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        if let Some(value) = parameter_value {
            let key = strategy.parameter_specs()[0].key.as_str().to_owned();
            parameters.insert(key, value);
        }
        strategy::LiveStrategyProfile {
            profile_id: strategy::profile_id(symbol, strategy.as_str(), &parameters),
            profile_symbol: symbol.to_owned(),
            version: 3,
            parameters,
            walk_forward_evidence: None,
            market_regime: None,
            market_state_key: None,
            walk_forward_evidence_by_regime: Default::default(),
        }
    }

    #[test]
    fn autotrader_can_configure_multiple_bounded_live_profiles_per_strategy() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let active = BTreeMap::from([(
            strategy.as_str().to_owned(),
            vec![
                profile(strategy, "BTC-USDT", Some(spec.default)),
                profile(strategy, "BTC-USDT", Some(spec.default + spec.step)),
            ],
        )]);
        assert!(validate_active_live_strategy_profiles(&active).is_ok());
    }

    #[test]
    fn active_live_profiles_reject_duplicate_or_out_of_bounds_identity() {
        let strategy = Strategy::LiveMomentum;
        let spec = strategy.parameter_specs()[0];
        let good = profile(strategy, "BTC-USDT", Some(spec.default));
        let duplicate = BTreeMap::from([(strategy.as_str().to_owned(), vec![good.clone(), good])]);
        assert!(validate_active_live_strategy_profiles(&duplicate).is_err());

        let mut invalid = profile(strategy, "BTC-USDT", Some(spec.default));
        invalid
            .parameters
            .insert(spec.key.as_str().to_owned(), spec.max + spec.step);
        invalid.profile_id = strategy::profile_id(
            &invalid.profile_symbol,
            strategy.as_str(),
            &invalid.parameters,
        );
        let out_of_bounds = BTreeMap::from([(strategy.as_str().to_owned(), vec![invalid])]);
        assert!(validate_active_live_strategy_profiles(&out_of_bounds).is_err());
    }
}

#[cfg(test)]
mod configured_candidate_registry_tests {
    use super::*;

    fn candidate() -> strategy::ConfiguredCandidate {
        let configuration = strategy::StrategyConfiguration {
            schema_version: strategy::STRATEGY_CONFIGURATION_SCHEMA_VERSION,
            candidate_id: "QEPR00270".into(),
            configuration_version: 3,
            parent: None,
            source: strategy::CandidateSource::QeprFrozen,
            signal_timing: strategy::SignalTiming::CompletedCandle,
            market: strategy::MarketDefinition {
                symbols: vec!["BTC-USDT".into()],
                universe: None,
                signal_timeframe: "1h".into(),
                direction: strategy::TradeDirection::Long,
                reference_markets: vec![],
                minimum_warmup_bars: 1,
            },
            entry: strategy::ConditionExpression::Component(strategy::ComponentConfiguration {
                component: strategy::StrategyComponent::Sma,
                version: 1,
                predicate: strategy::ComponentPredicate::PriceAbove,
                parameters: [
                    ("lookback".into(), strategy::ComponentParameter::Integer(50)),
                    (
                        "price_field".into(),
                        strategy::ComponentParameter::Text("close".into()),
                    ),
                ]
                .into_iter()
                .collect(),
                direction: Some(strategy::TradeDirection::Long),
            }),
            regime: None,
            exits: strategy::ExitPolicy {
                ordered_rules: vec![strategy::ExitRule {
                    component: strategy::ExitComponent::MaximumHoldingPeriod,
                    parameters: [("bars".into(), strategy::ComponentParameter::Integer(16))]
                        .into_iter()
                        .collect(),
                }],
                simultaneous_resolution: strategy::SimultaneousExitResolution::FirstInOrder,
                signal_invalidation_condition: None,
            },
            risk: strategy::CandidateRiskSettings {
                allocation_fraction: 0.1,
                maximum_position_notional_usd: 1_000.0,
                maximum_stop_risk_usd: 5.0,
            },
            provenance: None,
        };
        let mut candidate = strategy::ConfiguredCandidate::new(configuration).unwrap();
        candidate.validation_state = strategy::ConfigurationValidationState::SchemaValid;
        candidate.promotion_state = strategy::PromotionState::Approved;
        candidate.approval = Some(strategy::ConfigurationApproval {
            approver_id: "manual-operator".into(),
            approved_content_hash: candidate.content_hash.clone(),
            approved_at_ms: 100,
        });
        candidate.activation = None;
        candidate
    }

    #[test]
    fn candidate_registry_rejects_hash_mismatch_and_stale_identity() {
        let mut candidate = candidate();
        assert!(manually_approved_candidate_identity(&candidate).is_ok());
        candidate.configuration.risk.maximum_stop_risk_usd = 55.0;
        assert!(manually_approved_candidate_identity(&candidate).is_err());
    }

    #[test]
    fn candidate_load_accepts_only_disabled_unactivated_approved_state() {
        let mut candidate = candidate();
        assert!(loaded_candidate_identity(&candidate).is_ok());
        candidate.enabled = true;
        assert!(loaded_candidate_identity(&candidate).is_err());
    }

    #[test]
    fn candidate_registry_reloads_only_the_exact_approved_configuration() {
        let candidate = candidate();
        let identity = loaded_candidate_identity(&candidate).unwrap();
        let mut settings = Settings::default();
        settings.approved_candidate_configurations.insert(
            candidate_configuration_registry_key(&identity),
            candidate.clone(),
        );
        settings
            .approved_candidate_loaded_at_ms
            .insert(candidate_configuration_registry_key(&identity), 101);
        let serialized = serde_json::to_vec(&settings).unwrap();
        let restored: Settings = serde_json::from_slice(&serialized).unwrap();
        assert_eq!(
            resolve_loaded_candidate_configuration(&restored, &identity),
            Some(&candidate)
        );
        assert!(
            resolve_approved_candidate_configuration(&restored, &identity).is_none(),
            "a loaded candidate must not resolve for entry"
        );
        assert!(
            !restored.approved_candidate_configurations
                [&candidate_configuration_registry_key(&identity)]
                .enabled
        );
        assert!(
            restored.approved_candidate_configurations
                [&candidate_configuration_registry_key(&identity)]
                .activation
                .is_none()
        );
        assert!(
            !restored.enabled,
            "candidate registry publication cannot enable trading"
        );
        let mut stale = identity;
        stale.content_hash = format!("sha256:{}", "f".repeat(64));
        assert!(resolve_approved_candidate_configuration(&restored, &stale).is_none());
    }

    #[test]
    fn candidate_rollback_is_config_only_and_survives_settings_restart() {
        let candidate = candidate();
        let identity = loaded_candidate_identity(&candidate).unwrap();
        let mut settings = Settings::default();
        settings
            .approved_candidate_configurations
            .insert(candidate_configuration_registry_key(&identity), candidate);
        let key = candidate_configuration_registry_key(&identity);
        settings
            .approved_candidate_loaded_at_ms
            .insert(key.clone(), 101);
        let candidate = settings
            .approved_candidate_configurations
            .get_mut(&key)
            .unwrap();
        candidate.enabled = false;
        candidate.promotion_state = strategy::PromotionState::RolledBack;
        candidate.rollback = Some(strategy::ConfigurationRollback {
            rolled_back_at_ms: 102,
            reason: "operator revoked candidate".into(),
        });
        assert_eq!(candidate.identity(), identity);
        assert!(!candidate.enabled);
        assert_eq!(
            candidate.promotion_state,
            strategy::PromotionState::RolledBack
        );
        assert_eq!(candidate.rollback.as_ref().unwrap().rolled_back_at_ms, 102);
        assert!(
            !settings.enabled,
            "rollback must not enable or disable global trading"
        );

        let serialized = serde_json::to_vec(&settings).unwrap();
        let restored: Settings = serde_json::from_slice(&serialized).unwrap();
        let restored_candidate = restored
            .approved_candidate_configurations
            .get(&candidate_configuration_registry_key(&identity))
            .unwrap();
        assert_eq!(restored_candidate.identity(), identity);
        assert_eq!(
            restored_candidate.promotion_state,
            strategy::PromotionState::RolledBack
        );
        assert_eq!(
            restored_candidate.rollback.as_ref().unwrap().reason,
            "operator revoked candidate"
        );
        assert!(resolve_approved_candidate_configuration(&restored, &identity).is_none());
        assert!(resolve_loaded_candidate_configuration(&restored, &identity).is_none());
        assert_eq!(
            restored.approved_candidate_loaded_at_ms.get(&key),
            Some(&101)
        );
        assert!(!restored.enabled);
    }

    #[test]
    fn candidate_paper_parity_gate_is_default_closed_and_identity_hash_bound() {
        let candidate = candidate();
        let identity = loaded_candidate_identity(&candidate).unwrap();
        let key = candidate_configuration_registry_key(&identity);
        let mut settings = Settings::default();
        settings
            .approved_candidate_configurations
            .insert(key.clone(), candidate);
        let now_ms = 10_000_u64;
        let approval_fixture = test_qepr_paper_approval(
            &identity,
            now_ms.saturating_sub(1),
            now_ms.saturating_add(60_000),
        );
        let request: CandidatePaperParityGateRequest =
            serde_json::from_value(serde_json::json!({"approval": approval_fixture}))
                .expect("explicit paper approval request is accepted");
        let approval = request.approval;
        assert!(!candidate_paper_parity_gate_enabled_at(
            &settings, &identity, now_ms
        ));
        settings.candidate_paper_parity_gates.insert(
            key.clone(),
            CandidatePaperParityGateReceipt {
                candidate_configuration_identity: Some(identity.clone()),
                enabled: true,
                approved_by: approval.approver_id.clone(),
                paper_evidence_id: approval.paper_execution_evidence.evidence_id.clone(),
                paper_evidence_hash: approval.paper_execution_evidence.content_hash.clone(),
                parity_evidence_id: approval
                    .research_runtime_parity_evidence
                    .evidence_id
                    .clone(),
                parity_evidence_hash: approval
                    .research_runtime_parity_evidence
                    .content_hash
                    .clone(),
                enabled_at_ms: now_ms,
                approval: Some(approval.clone()),
            },
        );
        assert!(candidate_paper_parity_gate_enabled_at(
            &settings, &identity, now_ms
        ));
        settings
            .candidate_paper_parity_gates
            .get_mut(&key)
            .expect("registered gate receipt")
            .enabled = false;
        assert!(!candidate_paper_parity_gate_enabled_at(
            &settings, &identity, now_ms
        ));
        settings
            .candidate_paper_parity_gates
            .get_mut(&key)
            .expect("registered gate receipt")
            .enabled = true;
        assert!(!candidate_paper_parity_gate_enabled_at(
            &settings,
            &identity,
            now_ms + QEPR_PAPER_APPROVAL_MAX_TTL_MS
        ));
        let mut stale = identity.clone();
        stale.content_hash = format!("sha256:{}", "c".repeat(64));
        assert!(!candidate_paper_parity_gate_enabled_at(
            &settings, &stale, now_ms
        ));

        let mut tampered = approval;
        tampered.source_event_count = 0;
        assert!(validate_qepr_paper_approval(&tampered, &identity, now_ms).is_err());
        let mut non_paper = tampered;
        non_paper.source_event_count = 51;
        non_paper.paper_execution_status = "approved_live".into();
        assert!(validate_qepr_paper_approval(&non_paper, &identity, now_ms).is_err());
    }
}
