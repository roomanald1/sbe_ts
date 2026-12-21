const MAX_APPROVED_CANDIDATE_CONFIGURATIONS: usize = 512;
const QEPR_CONFIGURATION_FIXTURE_IDS: [&str; 23] = [
    "DAY001", "DAY004", "DAY005", "DAY009", "DAY010", "DE001", "DE005", "DE008", "DE010",
    "DE011", "DE017", "MR001", "MR003", "MR004", "MR010", "MR011", "MR012", "MR021",
    "MR026", "MT001", "MT002", "MT006", "MT007",
];
const QEPR_NATIVE_METADATA_ONLY_IDS: [&str; 3] = ["QEPR00270", "QEPR00459", "QEPR00743"];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum QeprCandidateSourceKind {
    ConfigurationFixture,
    NativeMetadataOnly,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QeprCandidateCatalogResponse {
    catalog_version: &'static str,
    total_candidates: usize,
    configuration_fixture_candidates: usize,
    native_metadata_only_candidates: usize,
    runtime_registry_record_count: usize,
    runtime_registry_truncated: bool,
    candidates: Vec<QeprCandidateCatalogEntry>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QeprCandidateCatalogEntry {
    candidate_id: &'static str,
    source_kind: QeprCandidateSourceKind,
    source_configuration_fixture_available: bool,
    registrations: Vec<QeprCandidateRegistrationStatus>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QeprCandidateRegistrationStatus {
    configuration_version: u64,
    content_hash: Option<String>,
    hash_valid: bool,
    validation_state: strategy::ConfigurationValidationState,
    promotion_state: strategy::PromotionState,
    loaded: bool,
    loaded_at_ms: Option<u64>,
    enabled: bool,
    automatic_promotion: bool,
    paper_parity_gate_enabled: bool,
}

fn qepr_candidate_catalog(settings: &Settings) -> QeprCandidateCatalogResponse {
    let mut registered_by_id = BTreeMap::<&'static str, Vec<QeprCandidateRegistrationStatus>>::new();
    for (key, candidate) in settings
        .approved_candidate_configurations
        .iter()
        .take(MAX_APPROVED_CANDIDATE_CONFIGURATIONS)
    {
        let candidate_id = candidate.configuration.candidate_id.as_str();
        let Some(catalog_id) = QEPR_CONFIGURATION_FIXTURE_IDS
            .iter()
            .chain(QEPR_NATIVE_METADATA_ONLY_IDS.iter())
            .copied()
            .find(|catalog_id| *catalog_id == candidate_id)
        else {
            continue;
        };
        let recomputed_hash = candidate.configuration.content_hash().ok();
        let hash_valid = recomputed_hash.as_deref() == Some(candidate.content_hash.as_str())
            && valid_evidence_hash(&candidate.content_hash);
        let identity = candidate.identity();
        let loaded_at_ms = hash_valid
            .then(|| settings.approved_candidate_loaded_at_ms.get(key).copied())
            .flatten();
        registered_by_id
            .entry(catalog_id)
            .or_default()
            .push(QeprCandidateRegistrationStatus {
                configuration_version: candidate.configuration.configuration_version,
                content_hash: hash_valid.then(|| candidate.content_hash.clone()),
                hash_valid,
                validation_state: candidate.validation_state,
                promotion_state: candidate.promotion_state,
                loaded: loaded_candidate_identity(candidate).is_ok()
                    || approved_candidate_identity(candidate).is_ok(),
                loaded_at_ms,
                enabled: candidate.enabled,
                automatic_promotion: candidate.automatic_promotion,
                paper_parity_gate_enabled: candidate_paper_parity_gate_enabled(settings, &identity),
            });
    }

    let mut candidates = Vec::with_capacity(
        QEPR_CONFIGURATION_FIXTURE_IDS.len() + QEPR_NATIVE_METADATA_ONLY_IDS.len(),
    );
    candidates.extend(QEPR_CONFIGURATION_FIXTURE_IDS.iter().map(|candidate_id| {
        QeprCandidateCatalogEntry {
            candidate_id,
            source_kind: QeprCandidateSourceKind::ConfigurationFixture,
            source_configuration_fixture_available: true,
            registrations: registered_by_id.remove(candidate_id).unwrap_or_default(),
        }
    }));
    candidates.extend(QEPR_NATIVE_METADATA_ONLY_IDS.iter().map(|candidate_id| {
        QeprCandidateCatalogEntry {
            candidate_id,
            source_kind: QeprCandidateSourceKind::NativeMetadataOnly,
            source_configuration_fixture_available: false,
            registrations: registered_by_id.remove(candidate_id).unwrap_or_default(),
        }
    }));
    for candidate in &mut candidates {
        candidate.registrations.sort_by(|left, right| {
            left.configuration_version
                .cmp(&right.configuration_version)
                .then_with(|| left.content_hash.cmp(&right.content_hash))
        });
    }
    QeprCandidateCatalogResponse {
        catalog_version: "qepr-frozen-26-v1",
        total_candidates: candidates.len(),
        configuration_fixture_candidates: QEPR_CONFIGURATION_FIXTURE_IDS.len(),
        native_metadata_only_candidates: QEPR_NATIVE_METADATA_ONLY_IDS.len(),
        runtime_registry_record_count: settings.approved_candidate_configurations.len(),
        runtime_registry_truncated: settings.approved_candidate_configurations.len()
            > MAX_APPROVED_CANDIDATE_CONFIGURATIONS,
        candidates,
    }
}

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
    let mut candidate = candidate;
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
        if settings.approved_candidate_configurations.len() >= MAX_APPROVED_CANDIDATE_CONFIGURATIONS {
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
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    approved_by: String,
    paper_evidence_id: String,
    paper_evidence_hash: String,
    parity_evidence_id: String,
    parity_evidence_hash: String,
}

async fn enable_candidate_paper_parity_gate(
    State(state): State<AutoTraderState>,
    Json(request): Json<CandidatePaperParityGateRequest>,
) -> Result<Json<CandidatePaperParityGateReceipt>, (StatusCode, String)> {
    let identity = request.candidate_configuration_identity;
    if request.approved_by.trim().is_empty()
        || request.paper_evidence_id.trim().is_empty()
        || request.parity_evidence_id.trim().is_empty()
        || !valid_evidence_hash(&request.paper_evidence_hash)
        || !valid_evidence_hash(&request.parity_evidence_hash)
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "paper/parity gate requires an approver, evidence IDs and sha256 evidence hashes"
                .into(),
        ));
    }
    let key = candidate_configuration_registry_key(&identity);
    let receipt;
    {
        let mut settings = state.settings.lock().await;
        if resolve_loaded_candidate_configuration(&settings, &identity).is_none() {
            return Err((
                StatusCode::CONFLICT,
                "paper/parity gate identity is not an exact loaded candidate".into(),
            ));
        }
        let requested = CandidatePaperParityGateReceipt {
            candidate_configuration_identity: identity.clone(),
            enabled: true,
            approved_by: request.approved_by,
            paper_evidence_id: request.paper_evidence_id,
            paper_evidence_hash: request.paper_evidence_hash,
            parity_evidence_id: request.parity_evidence_id,
            parity_evidence_hash: request.parity_evidence_hash,
            enabled_at_ms: state.now_ms().max(1),
        };
        if let Some(existing) = settings.candidate_paper_parity_gates.get(&key) {
            let same_evidence = existing.candidate_configuration_identity == identity
                && existing.approved_by == requested.approved_by
                && existing.paper_evidence_id == requested.paper_evidence_id
                && existing.paper_evidence_hash == requested.paper_evidence_hash
                && existing.parity_evidence_id == requested.parity_evidence_id
                && existing.parity_evidence_hash == requested.parity_evidence_hash;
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

async fn get_configured_candidate_observations(
    State(state): State<AutoTraderState>,
) -> Json<Vec<ConfiguredCandidateObservation>> {
    let settings = state.settings.lock().await;
    Json(
        settings
            .configured_candidate_observations
            .values()
            .cloned()
            .collect(),
    )
}

async fn get_qepr_candidate_catalog(
    State(state): State<AutoTraderState>,
) -> Json<QeprCandidateCatalogResponse> {
    let settings = state.settings.lock().await;
    Json(qepr_candidate_catalog(&settings))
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
    reset_daily_budget(&mut settings);
    if request.daily_notional_limit < settings.used_notional_today {
        return Err((
            StatusCode::CONFLICT,
            "Total notional limit cannot be less than the Auto Trader's current allocation".into(),
        ));
    }
    settings.max_order_notional = request.max_order_notional;
    let strategies_were_provided = request.strategies.is_some();
    if let Some(strategies) = request.strategies {
        let mut unique = Vec::new();
        for strategy in strategies {
            if !unique.contains(&strategy) {
                unique.push(strategy);
            }
        }
        settings.strategies = unique;
    } else if let Some(strategy) = request.strategy {
        settings.strategies = vec![strategy];
    }
    if let Some(enabled) = request.signal_strategies_enabled {
        settings.signal_strategies_enabled = enabled;
        if enabled {
            for strategy in
                Strategy::live_strategies().filter(|strategy| !strategy.is_legacy_composite())
            {
                if !settings.strategies.contains(&strategy) {
                    settings.strategies.push(strategy);
                }
            }
        } else {
            settings
                .strategies
                .retain(|strategy| !strategy.is_live_insight());
        }
    } else if strategies_were_provided {
        settings.signal_strategies_enabled = settings
            .strategies
            .iter()
            .any(|strategy| strategy.is_live_insight());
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
    fn qepr_catalog_matches_all_frozen_configuration_fixtures_and_native_metadata() {
        let catalog = qepr_candidate_catalog(&Settings::default());
        assert_eq!(catalog.catalog_version, "qepr-frozen-26-v1");
        assert_eq!(catalog.total_candidates, 26);
        assert_eq!(catalog.configuration_fixture_candidates, 23);
        assert_eq!(catalog.native_metadata_only_candidates, 3);
        assert_eq!(catalog.candidates.len(), 26);
        assert!(catalog.candidates.iter().all(|candidate| candidate.registrations.is_empty()));

        let fixture_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../strategy/tests/fixtures/qepr_v1/configurations");
        let mut fixture_ids = std::fs::read_dir(fixture_dir)
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .path()
                    .file_stem()
                    .unwrap()
                    .to_string_lossy()
                    .to_ascii_uppercase()
            })
            .collect::<Vec<_>>();
        fixture_ids.sort();
        let mut catalog_fixture_ids = QEPR_CONFIGURATION_FIXTURE_IDS
            .iter()
            .map(|candidate_id| candidate_id.to_ascii_uppercase())
            .collect::<Vec<_>>();
        catalog_fixture_ids.sort();
        assert_eq!(fixture_ids, catalog_fixture_ids);

        for native_id in QEPR_NATIVE_METADATA_ONLY_IDS {
            let entry = catalog
                .candidates
                .iter()
                .find(|candidate| candidate.candidate_id == native_id)
                .unwrap();
            assert_eq!(entry.source_kind, QeprCandidateSourceKind::NativeMetadataOnly);
            assert!(!entry.source_configuration_fixture_available);
        }
    }

    #[test]
    fn qepr_catalog_reports_runtime_state_without_enabling_or_promoting_candidates() {
        let candidate = candidate();
        let identity = loaded_candidate_identity(&candidate).unwrap();
        let key = candidate_configuration_registry_key(&identity);
        let mut settings = Settings::default();
        settings
            .approved_candidate_configurations
            .insert(key.clone(), candidate);
        settings.approved_candidate_loaded_at_ms.insert(key, 101);

        let catalog = qepr_candidate_catalog(&settings);
        let entry = catalog
            .candidates
            .iter()
            .find(|entry| entry.candidate_id == "QEPR00270")
            .unwrap();
        assert_eq!(entry.source_kind, QeprCandidateSourceKind::NativeMetadataOnly);
        assert_eq!(entry.registrations.len(), 1);
        let registration = &entry.registrations[0];
        assert_eq!(registration.configuration_version, 3);
        assert!(registration.hash_valid);
        assert!(registration.loaded);
        assert_eq!(registration.loaded_at_ms, Some(101));
        assert!(!registration.enabled);
        assert!(!registration.automatic_promotion);
        assert!(!registration.paper_parity_gate_enabled);
        assert!(!settings.enabled, "read-only catalog must not change global enable state");
    }

    #[test]
    fn qepr_catalog_bounds_registry_detail_and_reports_truncation() {
        let mut settings = Settings::default();
        for version in 1..=MAX_APPROVED_CANDIDATE_CONFIGURATIONS + 1 {
            let mut candidate = candidate();
            candidate.configuration.configuration_version = version as u64;
            candidate.content_hash = candidate.configuration.content_hash().unwrap();
            candidate.approval.as_mut().unwrap().approved_content_hash = candidate.content_hash.clone();
            let identity = candidate.identity();
            let key = candidate_configuration_registry_key(&identity);
            settings.approved_candidate_configurations.insert(key.clone(), candidate);
            settings.approved_candidate_loaded_at_ms.insert(key, version as u64);
        }

        let catalog = qepr_candidate_catalog(&settings);
        assert_eq!(catalog.runtime_registry_record_count, MAX_APPROVED_CANDIDATE_CONFIGURATIONS + 1);
        assert!(catalog.runtime_registry_truncated);
        let entry = catalog
            .candidates
            .iter()
            .find(|entry| entry.candidate_id == "QEPR00270")
            .unwrap();
        assert_eq!(entry.registrations.len(), MAX_APPROVED_CANDIDATE_CONFIGURATIONS);
        assert!(!settings.enabled);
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
        assert!(!candidate_paper_parity_gate_enabled(&settings, &identity));
        settings.candidate_paper_parity_gates.insert(
            key,
            CandidatePaperParityGateReceipt {
                candidate_configuration_identity: identity.clone(),
                enabled: true,
                approved_by: "test-approver".into(),
                paper_evidence_id: "paper-run-42".into(),
                paper_evidence_hash: format!("sha256:{}", "a".repeat(64)),
                parity_evidence_id: "parity-run-42".into(),
                parity_evidence_hash: format!("sha256:{}", "b".repeat(64)),
                enabled_at_ms: 500,
            },
        );
        assert!(candidate_paper_parity_gate_enabled(&settings, &identity));
        let mut stale = identity;
        stale.content_hash = format!("sha256:{}", "c".repeat(64));
        assert!(!candidate_paper_parity_gate_enabled(&settings, &stale));
    }
}
