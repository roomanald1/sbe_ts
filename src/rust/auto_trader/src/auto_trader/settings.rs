impl Default for AutoOrderType {
    fn default() -> Self {
        Self::Ioc
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    #[serde(default)]
    paper_account_epoch_id: String,
    #[serde(default)]
    paper_account_epoch_started_at_ms: u64,
    #[serde(default)]
    enabled: bool,
    /// Durable entry-only operational pause; exits and protection stay active.
    #[serde(default = "default_entries_paused")]
    entries_paused: bool,
    /// Durable mirror of the Learning service's authoritative runtime control.
    /// False is the safe default for new/legacy state; strict strategy execution
    /// does not depend on this switch.
    #[serde(default)]
    learning_enabled: bool,
    /// Explicit global authorization for exploratory execution. This is not
    /// inferred from Learning or Scouts runtime enablement.
    #[serde(default)]
    exploratory_execution_authorized: bool,
    #[serde(default = "default_learning_observation_only")]
    learning_observation_only: bool,
    #[serde(default = "default_promotion_approval_mode")]
    promotion_approval_mode: String,
    #[serde(default)]
    learning_control_audit: Vec<serde_json::Value>,
    #[serde(
        default = "default_strategies",
        alias = "research_strategies",
        deserialize_with = "deserialize_strategies"
    )]
    strategies: Vec<Strategy>,
    /// The sole durable source of strategy membership and frozen parameters.
    /// The historical fields below are retained only as migration inputs and
    /// compatibility mirrors for readers that have not yet moved to the
    /// portfolio projection.
    #[serde(default)]
    active_portfolio_revision: Option<strategy::PortfolioRevision>,
    #[serde(default)]
    portfolio_revision_history: BTreeMap<String, strategy::PortfolioRevision>,
    #[serde(default)]
    portfolio_revision_proposals: BTreeMap<String, strategy::PortfolioRevisionProposal>,
    /// Promotion is intentionally disabled; Learning may only propose.
    #[serde(default)]
    learning_portfolio_promotion_enabled: bool,
    #[serde(
        default = "default_signal_strategies_enabled",
        alias = "generic_signals_enabled"
    )]
    signal_strategies_enabled: bool,
    #[serde(default = "default_order_limit")]
    max_order_notional: f64,
    #[serde(default = "default_daily_limit")]
    daily_notional_limit: f64,
    #[serde(default)]
    used_notional_today: f64,
    /// USD gross notional held by open spot/future dated-carry legs. Rebuilt
    /// from the durable carry ledger at startup before entries are accepted.
    #[serde(default)]
    dated_carry_reserved_usd: f64,
    #[serde(default = "default_usd_rates")]
    usd_rates: BTreeMap<String, f64>,
    #[serde(default)]
    realized_pnl: f64,
    #[serde(default = "default_daily_loss_limit")]
    daily_realized_loss_limit: f64,
    #[serde(default = "default_exploration_percent")]
    exploration_percent: f64,
    #[serde(default = "default_risk_appetite")]
    risk_appetite: f64,
    #[serde(default = "default_max_open_positions")]
    max_open_positions: usize,
    #[serde(default = "default_max_intraday_open_positions")]
    max_intraday_open_positions: usize,
    #[serde(default = "default_max_daily_open_positions")]
    max_daily_open_positions: usize,
    #[serde(default = "default_intraday_notional_limit")]
    intraday_notional_limit: f64,
    #[serde(default = "default_daily_strategy_notional_limit")]
    daily_strategy_notional_limit: f64,
    #[serde(default)]
    daily_strategy_budgets: BTreeMap<String, f64>,
    #[serde(default)]
    intraday_strategy_budgets: BTreeMap<String, f64>,
    #[serde(default = "default_max_entries_per_auto_position")]
    max_entries_per_auto_position: u32,
    #[serde(default = "default_stop_loss_percent")]
    stop_loss_percent: f64,
    #[serde(default = "default_take_profit_percent")]
    take_profit_percent: f64,
    #[serde(default)]
    daily_loss_limit_reduced: bool,
    #[serde(default = "default_vwap_duration")]
    vwap_duration_minutes: u64,
    #[serde(default = "default_vwap_participation")]
    vwap_participation_percent: f64,
    #[serde(default = "default_limit_offset")]
    limit_offset_bps: f64,
    #[serde(default = "default_trigger_offset")]
    trigger_offset_bps: f64,
    #[serde(default = "default_trailing_distance")]
    trailing_distance_percent: f64,
    #[serde(default = "default_closed_trade_window")]
    closed_trade_window: usize,
    #[serde(default = "default_live_scout_parameter_samples")]
    minimum_live_scout_parameter_samples: usize,
    #[serde(default)]
    closed_trade_returns_percent: Vec<f64>,
    #[serde(default)]
    closed_trade_timestamps_ms: Vec<u64>,
    #[serde(default)]
    closed_trade_realized_usd: Vec<f64>,
    #[serde(default)]
    closed_trade_fees_usd: Vec<f64>,
    /// Audit eligibility aligned with the legacy closed-trade metric arrays.
    /// Missing entries from older settings are treated as eligible history.
    #[serde(default)]
    closed_trade_audit: Vec<ClosedTradeAuditRecord>,
    #[serde(default)]
    closed_trade_metrics_version: u32,
    #[serde(default)]
    daily_realized_pnl: f64,
    #[serde(default)]
    pnl_utc_day: String,
    #[serde(default)]
    utc_day: String,
    #[serde(default)]
    orders: Vec<TraderOrder>,
    /// Durable canonical links keyed by the existing decision correlation key.
    /// The key is not promoted to a canonical lifecycle identity.
    #[serde(default)]
    canonical_lifecycle_links: BTreeMap<String, CanonicalLifecycleIdentity>,
    #[serde(default)]
    canonical_lifecycle_sequence: u64,
    #[serde(default)]
    canonical_lifecycle_epoch: String,
    /// Stable worker event reservations for bounded exploratory deduplication.
    /// Missing entries from older settings and signals without source IDs stay unknown.
    #[serde(default)]
    exploratory_event_reservations: BTreeMap<String, u64>,
    /// Durable idempotency and pair-budget ledger for source-issued Scout arms.
    #[serde(default)]
    scout_execution_assignments: BTreeMap<String, ScoutExecutionAssignmentReceipt>,
    /// Persisted stop-fill re-entry gates keyed by symbol and strategy.
    #[serde(default)]
    post_stop_reentry_cooldowns: BTreeMap<String, PostStopReentryCooldown>,
    /// Durable reset generations advanced only after a completed stop closes
    /// a versioned strategy thesis. Routine market events never advance these.
    #[serde(default)]
    strategy_episode_reset_generations: BTreeMap<String, StrategyEpisodeResetState>,
    #[serde(default)]
    positions: BTreeMap<String, TraderPosition>,
    #[serde(default)]
    strategy_positions: BTreeMap<String, BTreeMap<String, TraderPosition>>,
    #[serde(default)]
    learning: BTreeMap<String, LearningStats>,
    #[serde(default)]
    feedback_outbox: Vec<strategy::FeedbackEvent>,
    #[serde(default)]
    post_exit_observations: Vec<serde_json::Value>,
    #[serde(default)]
    post_exit_adaptation_history: Vec<serde_json::Value>,
    /// Cached post-exit OHLC excursion results keyed by closed ledger row ID.
    /// Kept separately from Learning feedback because legacy and unattributed
    /// rows do not always have a canonical trade identity.
    #[serde(default)]
    closed_position_candle_evidence: Vec<serde_json::Value>,
    #[serde(default)]
    exit_timing_feedback_outbox: Vec<serde_json::Value>,
    #[serde(default)]
    exit_timing_history_backfill_version: u32,
    #[serde(default)]
    profile_registration_outbox: Vec<strategy::StrategyProfileRegistration>,
    /// Enqueue times for profile registrations; absent entries are legacy/unknown.
    #[serde(default)]
    profile_registration_enqueued_at_ms: BTreeMap<String, u64>,
    #[serde(default)]
    registered_profile_ids: BTreeSet<String>,
    #[serde(default)]
    learned_profiles: BTreeMap<String, strategy::StrategyProfile>,
    #[serde(default)]
    learned_exit_protection_policies: BTreeMap<String, strategy::LearnedExitProtectionPolicy>,
    #[serde(default)]
    learned_structure_policies: BTreeMap<String, strategy::LearnedStructurePolicy>,
    /// Explicit consumer capability available only to isolated unit tests.
    #[cfg(test)]
    #[serde(skip)]
    test_only_structure_policy_token: Option<String>,
    /// Read-only exit candidate assessments are retained separately from
    /// validated policies and never drive an entry or position update.
    #[serde(default)]
    learned_exit_policy_assessments: BTreeMap<String, strategy::LearnedExitPolicyAssessment>,
    #[serde(default)]
    learned_walk_forward_evidence: BTreeMap<String, strategy::StrategyWalkForwardEvidence>,
    #[cfg(test)]
    #[serde(skip)]
    pub(crate) test_only_synthetic_walk_forward_token: Option<String>,
    #[serde(default)]
    learned_context_thresholds: BTreeMap<String, strategy::ContextThresholds>,
    /// Explicitly selected concurrent live parameter profiles, keyed by strategy.
    #[serde(default)]
    active_live_strategy_profiles: BTreeMap<String, Vec<strategy::LiveStrategyProfile>>,
    /// Exact manually approved, immutable QEPR configurations published by
    /// Learning. Loaded configurations remain disabled and non-orderable until
    /// a separate per-candidate paper/parity receipt opens their gate.
    #[serde(default)]
    approved_candidate_configurations: BTreeMap<String, strategy::ConfiguredCandidate>,
    /// Durable receipt timestamps for exact loaded candidate identities; kept
    /// after revocation so publication retries remain idempotent.
    #[serde(default)]
    approved_candidate_loaded_at_ms: BTreeMap<String, u64>,
    /// Candidate-local paper/parity authorization receipts. Absence is closed;
    /// this is deliberately independent of candidate publication and global
    /// `enabled` state.
    #[serde(default)]
    candidate_paper_parity_gates: BTreeMap<String, CandidatePaperParityGateReceipt>,
    /// Latest non-order observations, keyed by immutable candidate identity,
    /// symbol and timeframe so reconnects cannot duplicate a closed candle.
    #[serde(default)]
    configured_candidate_observations: BTreeMap<String, ConfiguredCandidateObservation>,
    /// Latest source-identified evaluation performed by AutoTrader's strict
    /// execution cycle. Kept separate from order-free observation records so
    /// operators can distinguish a strategy observer from an execution path.
    #[serde(default)]
    configured_candidate_execution_evaluations:
        BTreeMap<String, ConfiguredCandidateExecutionEvaluation>,
    /// Independently registered, order-free QEPR observation candidates. This
    /// registry is never consulted by the order-selection path.
    #[serde(default)]
    qepr_observation_registry: BTreeMap<String, QeprObservationRegistration>,
    /// Latest identity-linked QEPR observation per candidate/symbol/timeframe.
    #[serde(default)]
    qepr_observation_records: BTreeMap<String, QeprObservationRecord>,
    /// Monotonic closed-candle evaluation counts; separate from the bounded
    /// latest-observation records above.
    #[serde(default)]
    qepr_observation_evaluation_counts: BTreeMap<String, u64>,
    /// Latest source-backed missing-data/evaluation blocker per registration.
    #[serde(default)]
    qepr_observation_blockers: BTreeMap<String, QeprObservationBlocker>,
    #[serde(default)]
    learned_scout_parameter_variants: Vec<strategy::ScoutParameterVariant>,
    #[serde(default)]
    learned_strategy_size_multipliers: BTreeMap<String, f64>,
    /// Temporary bounded paper exploration window started by Reset Learning.
    #[serde(default)]
    paper_learning_exploration_until_ms: u64,
    #[serde(default)]
    recent_profile_context_returns: BTreeMap<String, Vec<(u64, f64)>>,
    #[serde(default)]
    contextual_stop_loss_percents: BTreeMap<String, f64>,
    #[serde(default)]
    learned_context_stats: BTreeMap<String, strategy::ContextLearningStat>,
    #[serde(default)]
    learned_execution_stats: BTreeMap<String, strategy::ExecutionLearningStat>,
    #[serde(default)]
    execution_learning: BTreeMap<String, ExecutionLearningStats>,
    #[serde(default)]
    execution_learning_imported: bool,
    #[serde(default)]
    execution_learning_order_ids: BTreeSet<String>,
    #[serde(default)]
    execution_feedback_outbox: Vec<strategy::ExecutionOutcomeEvent>,
    /// Per-order source fill evidence retained until the matching execution
    /// outcome enters the durable outbox. The raw PEx/PM evidence is preserved
    /// alongside an AutoTrader binding envelope; legacy settings omit it.
    #[serde(default)]
    execution_fill_evidence_by_order: BTreeMap<u64, Vec<serde_json::Value>>,
    /// Durable delivery lifecycle counters keyed by feedback event class.
    #[serde(default)]
    learning_feedback_stats: BTreeMap<String, LearningFeedbackQueueStats>,
    // Retained only long enough to import in-flight state created before
    // Scouts became the owner of paired scout outcomes.
    #[serde(default)]
    strategy_parameter_overrides: BTreeMap<String, f64>,
    #[serde(default)]
    last_hedge_at: BTreeMap<String, u64>,
    #[serde(default)]
    last_decision: String,
    #[serde(default)]
    last_decision_at: u64,
    /// Last bounded funnel window; updated only through the coalesced snapshot worker.
    #[serde(default)]
    entry_diagnostic_history: Vec<LatestEntryDiagnostic>,
    #[serde(default)]
    entry_diagnostic_history_checkpoint_requested_through_ms: Option<u64>,
    #[serde(default)]
    entry_diagnostic_history_checkpoint_requested_cycles: usize,
    #[serde(default)]
    entry_diagnostic_history_checkpoint_requested_bytes: usize,
    #[serde(default)]
    last_risk_note: String,
    #[serde(default)]
    risk_limited_sizing: bool,
    /// Process-local generation for entry-plan and gate inputs. Mutated only
    /// while the Settings mutex is held; unlike the persistence revision, it
    /// excludes order/position/reservation-only changes rechecked at reserve.
    #[serde(skip)]
    entry_decision_revision: u64,
    #[serde(default)]
    last_signal_at: BTreeMap<String, u64>,
    #[serde(default)]
    last_signal_direction: BTreeMap<String, String>,
    #[serde(default)]
    last_signal_strength: BTreeMap<String, f64>,
    #[serde(default)]
    entry_floor_lift_until_ms: BTreeMap<String, u64>,
    // Persisted so a service restart cannot replay the same closed-candle signal.
    #[serde(default)]
    daily_strategy_signal_cursors: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct CandidatePaperParityGateReceipt {
    // The older descriptive fields remain optional for settings-snapshot
    // compatibility. Legacy receipts are never sufficient to open the gate.
    #[serde(default)]
    candidate_configuration_identity: Option<strategy::CandidateConfigurationIdentity>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    approved_by: String,
    #[serde(default)]
    paper_evidence_id: String,
    #[serde(default)]
    paper_evidence_hash: String,
    #[serde(default)]
    parity_evidence_id: String,
    #[serde(default)]
    parity_evidence_hash: String,
    #[serde(default)]
    enabled_at_ms: u64,
    #[serde(default)]
    approval: Option<QeprPaperApproval>,
}

const QEPR_FROZEN_PORTFOLIO_ID: &str = "qepr-final-portfolio-selection-v1";
const QEPR_PAPER_APPROVAL_MAX_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1_000;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprEvidenceAttestation {
    evidence_id: String,
    content_hash: String,
    verification_status: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct QeprPaperApproval {
    schema_version: u32,
    frozen_portfolio_id: String,
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    source_causal_evidence: QeprEvidenceAttestation,
    source_event_count: u32,
    research_runtime_parity_evidence: QeprEvidenceAttestation,
    executable_entry_evidence: QeprEvidenceAttestation,
    executable_exit_evidence: QeprEvidenceAttestation,
    paper_execution_evidence: QeprEvidenceAttestation,
    paper_execution_status: String,
    approver_id: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

fn valid_qepr_evidence_attestation(evidence: &QeprEvidenceAttestation) -> bool {
    !evidence.evidence_id.trim().is_empty()
        && evidence.evidence_id.len() <= 256
        && evidence.verification_status == "verified"
        && valid_evidence_hash(&evidence.content_hash)
}

fn validate_qepr_paper_approval(
    approval: &QeprPaperApproval,
    identity: &strategy::CandidateConfigurationIdentity,
    now_ms: u64,
) -> Result<(), String> {
    if approval.schema_version != 1
        || approval.frozen_portfolio_id != QEPR_FROZEN_PORTFOLIO_ID
        || approval.candidate_configuration_identity != *identity
        || approval.approver_id.trim().is_empty()
        || approval.approver_id.len() > 256
        || approval.issued_at_ms == 0
        || approval.issued_at_ms > now_ms
        || approval.expires_at_ms <= now_ms
        || approval.expires_at_ms.saturating_sub(approval.issued_at_ms)
            > QEPR_PAPER_APPROVAL_MAX_TTL_MS
        || approval.source_event_count == 0
        || approval.paper_execution_status != "approved_paper_only"
        || !valid_qepr_evidence_attestation(&approval.source_causal_evidence)
        || !valid_qepr_evidence_attestation(&approval.research_runtime_parity_evidence)
        || !valid_qepr_evidence_attestation(&approval.executable_entry_evidence)
        || !valid_qepr_evidence_attestation(&approval.executable_exit_evidence)
        || !valid_qepr_evidence_attestation(&approval.paper_execution_evidence)
    {
        return Err("QEPR paper approval is incomplete, stale, or mismatched".into());
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConfiguredCandidateObservation {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    symbol: String,
    timeframe: String,
    evaluated_at_ms: u64,
    signal_close_time_ms: u64,
    entry_conditions_met: bool,
    regime_conditions_met: bool,
    eligible: bool,
    paper_parity_gate_enabled: bool,
    source_candle_identity: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ConfiguredCandidateExecutionEvaluation {
    candidate_configuration_identity: strategy::CandidateConfigurationIdentity,
    portfolio_revision_id: String,
    symbol: String,
    timeframe: String,
    evaluated_at_ms: u64,
    signal_close_time_ms: u64,
    entry_conditions_met: bool,
    regime_conditions_met: bool,
    eligible: bool,
    eligible_signal_emitted: bool,
    #[serde(default)]
    predicate_evidence: serde_json::Value,
    source_candle_identity: String,
}

fn approved_candidate_identity(
    candidate: &strategy::ConfiguredCandidate,
) -> Result<strategy::CandidateConfigurationIdentity, String> {
    let recomputed_hash = candidate
        .configuration
        .content_hash()
        .map_err(|_| "candidate configuration cannot be canonically hashed".to_owned())?;
    let approval_matches = candidate.approval.as_ref().is_some_and(|approval| {
        !approval.approver_id.trim().is_empty()
            && approval.approved_at_ms > 0
            && approval.approved_content_hash == recomputed_hash
    });
    let activation_matches = candidate
        .activation
        .as_ref()
        .is_some_and(|activation| activation.activated_content_hash == recomputed_hash);
    if candidate.content_hash != recomputed_hash
        || candidate.configuration.candidate_id.trim().is_empty()
        || candidate.configuration.configuration_version == 0
        || !candidate.enabled
        || candidate.automatic_promotion
        || candidate.rollback.is_some()
        || candidate.validation_state != strategy::ConfigurationValidationState::ExecutionReady
        || candidate.promotion_state != strategy::PromotionState::Active
        || !approval_matches
        || !activation_matches
    {
        return Err(
            "candidate must be manually approved and activated for its exact current content hash"
                .into(),
        );
    }
    Ok(candidate.identity())
}

fn loaded_candidate_identity(
    candidate: &strategy::ConfiguredCandidate,
) -> Result<strategy::CandidateConfigurationIdentity, String> {
    let recomputed_hash = candidate
        .configuration
        .content_hash()
        .map_err(|_| "candidate configuration cannot be canonically hashed".to_owned())?;
    let approval_matches = candidate.approval.as_ref().is_some_and(|approval| {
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
        || candidate.activation.is_some()
        || candidate.validation_state != strategy::ConfigurationValidationState::SchemaValid
        || candidate.promotion_state != strategy::PromotionState::Approved
        || !approval_matches
    {
        return Err(
            "candidate must be an exact manually approved, loaded, disabled configuration".into(),
        );
    }
    Ok(candidate.identity())
}

fn candidate_configuration_registry_key(
    identity: &strategy::CandidateConfigurationIdentity,
) -> String {
    format!(
        "{}:{}:{}",
        identity.candidate_id, identity.configuration_version, identity.content_hash
    )
}

fn resolve_approved_candidate_configuration<'a>(
    settings: &'a Settings,
    identity: &strategy::CandidateConfigurationIdentity,
) -> Option<&'a strategy::ConfiguredCandidate> {
    let candidate = settings
        .approved_candidate_configurations
        .get(&candidate_configuration_registry_key(identity))?;
    (approved_candidate_identity(candidate).ok().as_ref() == Some(identity)).then_some(candidate)
}

fn resolve_loaded_candidate_configuration<'a>(
    settings: &'a Settings,
    identity: &strategy::CandidateConfigurationIdentity,
) -> Option<&'a strategy::ConfiguredCandidate> {
    let candidate = settings
        .approved_candidate_configurations
        .get(&candidate_configuration_registry_key(identity))?;
    (loaded_candidate_identity(candidate).ok().as_ref() == Some(identity)).then_some(candidate)
}

fn candidate_paper_parity_gate_enabled(
    settings: &Settings,
    identity: &strategy::CandidateConfigurationIdentity,
) -> bool {
    candidate_paper_parity_gate_enabled_at(settings, identity, current_time_ms())
}

fn candidate_paper_parity_gate_enabled_at(
    settings: &Settings,
    identity: &strategy::CandidateConfigurationIdentity,
    now_ms: u64,
) -> bool {
    let key = candidate_configuration_registry_key(identity);
    let Some(receipt) = settings.candidate_paper_parity_gates.get(&key) else {
        return false;
    };
    receipt.candidate_configuration_identity.as_ref() == Some(identity)
        && receipt.enabled
        && receipt.enabled_at_ms > 0
        && receipt.approval.as_ref().is_some_and(|approval| {
            validate_qepr_paper_approval(approval, identity, now_ms).is_ok()
                && receipt.approved_by == approval.approver_id
                && receipt.paper_evidence_id == approval.paper_execution_evidence.evidence_id
                && receipt.paper_evidence_hash == approval.paper_execution_evidence.content_hash
                && receipt.parity_evidence_id
                    == approval.research_runtime_parity_evidence.evidence_id
                && receipt.parity_evidence_hash
                    == approval.research_runtime_parity_evidence.content_hash
        })
        && settings
            .approved_candidate_configurations
            .get(&key)
            .is_some_and(|candidate| {
                loaded_candidate_identity(candidate).as_ref() == Ok(identity)
                    || approved_candidate_identity(candidate).as_ref() == Ok(identity)
            })
}

/// True only when a QEPR configuration in the active portfolio is exactly
/// loaded, registered, and covered by a current paper approval. This drives
/// the execution-cycle scheduler; observations alone never start it.
fn has_enabled_qepr_execution_candidate(settings: &Settings, now_ms: u64) -> bool {
    let Some(revision) = settings.active_portfolio_revision.as_ref() else {
        return false;
    };
    settings
        .approved_candidate_configurations
        .values()
        .filter_map(|candidate| {
            loaded_candidate_identity(candidate)
                .ok()
                .map(|identity| (identity, candidate))
        })
        .any(|(identity, candidate)| {
            candidate.configuration.source == strategy::CandidateSource::QeprFrozen
                && frozen_qepr_candidate_is_registered(settings, &identity)
                && qepr_identity_enabled_in_active_portfolio(settings, &identity)
                && revision
                    .entries
                    .get(&identity.candidate_id)
                    .is_some_and(|entry| {
                        entry.configuration_hash.as_deref() == Some(identity.content_hash.as_str())
                            && entry.implementation_version
                                == identity.configuration_version.to_string()
                            && entry.execution_mode == strategy::PortfolioExecutionMode::Paper
                            && entry.execution_destination.as_deref() == Some("paper_exchange")
                    })
                && candidate_paper_parity_gate_enabled_at(settings, &identity, now_ms)
        })
}

#[cfg(test)]
fn test_qepr_paper_approval(
    identity: &strategy::CandidateConfigurationIdentity,
    issued_at_ms: u64,
    expires_at_ms: u64,
) -> QeprPaperApproval {
    let evidence = |name: &str, byte: char| QeprEvidenceAttestation {
        evidence_id: format!("test:{name}"),
        content_hash: format!("sha256:{}", byte.to_string().repeat(64)),
        verification_status: "verified".into(),
    };
    let approval = QeprPaperApproval {
        schema_version: 1,
        frozen_portfolio_id: QEPR_FROZEN_PORTFOLIO_ID.into(),
        candidate_configuration_identity: identity.clone(),
        source_causal_evidence: evidence("source-causal", '1'),
        source_event_count: 51,
        research_runtime_parity_evidence: evidence("parity", '2'),
        executable_entry_evidence: evidence("entry", '3'),
        executable_exit_evidence: evidence("exit", '4'),
        paper_execution_evidence: evidence("paper", '5'),
        paper_execution_status: "approved_paper_only".into(),
        approver_id: "qepr-test-authority".into(),
        issued_at_ms,
        expires_at_ms,
    };
    approval
}

/// Execution eligibility for QEPR is additionally bound to the exact
/// selected-candidate identity held by the separate observation registry.
/// Observation registration never grants execution; it only proves frozen
/// portfolio membership for the independently approved executable copy.
fn frozen_qepr_candidate_is_registered(
    settings: &Settings,
    identity: &strategy::CandidateConfigurationIdentity,
) -> bool {
    settings
        .qepr_observation_registry
        .values()
        .any(|registration| {
            registration.candidate_configuration_identity == *identity
                && registration.configuration.candidate_id == identity.candidate_id
                && registration
                    .configuration
                    .content_hash()
                    .is_ok_and(|hash| hash == identity.content_hash)
                && registration.configuration.source == strategy::CandidateSource::QeprFrozen
        })
}

fn active_portfolio_entry<'a>(
    settings: &'a Settings,
    strategy_id: &str,
) -> Option<&'a strategy::PortfolioEntry> {
    settings
        .active_portfolio_revision
        .as_ref()?
        .entries
        .get(strategy_id)
}

pub(super) fn strategy_enabled_in_active_portfolio(settings: &Settings, strategy_id: &str) -> bool {
    active_portfolio_entry(settings, strategy_id)
        .is_some_and(|entry| entry.status == strategy::PortfolioEntryStatus::Enabled)
}

pub(super) fn qepr_identity_enabled_in_active_portfolio(
    settings: &Settings,
    identity: &strategy::CandidateConfigurationIdentity,
) -> bool {
    active_portfolio_entry(settings, &identity.candidate_id).is_some_and(|entry| {
        entry.status == strategy::PortfolioEntryStatus::Enabled
            && entry.configuration_hash.as_deref() == Some(identity.content_hash.as_str())
            && entry.implementation_version == identity.configuration_version.to_string()
    })
}

fn active_portfolio_parameter_values(
    settings: &Settings,
    strategy_id: &str,
) -> Option<(String, u64, String, BTreeMap<String, f64>)> {
    active_portfolio_parameter_values_from_revision(
        settings.active_portfolio_revision.as_ref(),
        strategy_id,
    )
}

fn active_portfolio_parameter_values_from_revision(
    revision: Option<&strategy::PortfolioRevision>,
    strategy_id: &str,
) -> Option<(String, u64, String, BTreeMap<String, f64>)> {
    let revision = revision?;
    let entry = revision.entries.get(strategy_id)?;
    if entry.status != strategy::PortfolioEntryStatus::Enabled
        || !matches!(
            entry.execution_mode,
            strategy::PortfolioExecutionMode::Paper
                | strategy::PortfolioExecutionMode::PaperLongOnly
        )
        || entry.execution_destination.as_deref() != Some("paper_exchange")
    {
        return None;
    }
    let configuration_hash = entry.configuration_hash.as_ref()?.clone();
    let parameters = entry.parameters.get("parameters")?.as_object()?;
    let parameters = parameters
        .iter()
        .map(|(key, value)| Some((key.clone(), value.as_f64()?)))
        .collect::<Option<BTreeMap<_, _>>>()?;
    Some((
        revision.revision_id.clone(),
        revision.revision,
        configuration_hash,
        parameters,
    ))
}

fn validate_portfolio_runtime_readiness(
    settings: &Settings,
    revision: &strategy::PortfolioRevision,
    now_ms: u64,
) -> Result<(), String> {
    let catalogue = strategy::canonical_strategy_catalogue()
        .map_err(|error| format!("canonical strategy catalogue failed: {error}"))?;
    // Report a missing production capability before general schema/readiness
    // errors so callers get the concrete fail-closed execution blocker. This
    // does not make an otherwise invalid portfolio acceptable: the canonical
    // validation below still runs for long-side and supported entries.
    for entry in revision.entries.values().filter(|entry| {
        entry.status == strategy::PortfolioEntryStatus::Enabled
            && catalogue.iter().any(|definition| {
                definition.strategy_id == entry.strategy_id && definition.provenance != "historical"
            })
    }) {
        let configured_direction = entry
            .parameters
            .get("market")
            .and_then(|market| market.get("direction"))
            .and_then(serde_json::Value::as_str);
        if configured_direction != Some("long") {
            return Err(format!(
                "{} requires authenticated derivative/short Paper Exchange capability; the active spot execution contract is long-only",
                entry.strategy_id
            ));
        }
    }
    for entry in revision.entries.values().filter(|entry| {
        entry.status == strategy::PortfolioEntryStatus::Enabled
            && catalogue.iter().any(|definition| {
                definition.strategy_id == entry.strategy_id && definition.provenance == "historical"
            })
    }) {
        if let Some(historical_strategy) = Strategy::from_name(&entry.strategy_id) {
            if historical_strategy.accepts_live_short_entries()
                && (!historical_strategy.supports_paper_long_only_execution()
                    || entry.execution_mode != strategy::PortfolioExecutionMode::PaperLongOnly)
            {
                return Err(format!(
                    "historical strategy {} accepts bearish entries; spot Paper Exchange activation requires the explicit paper_long_only portfolio mode",
                    entry.strategy_id
                ));
            }
        }
    }
    revision
        .validate_against_catalogue(&catalogue)
        .map_err(|error| format!("portfolio schema/readiness validation failed: {error:?}"))?;
    for entry in revision.entries.values() {
        if entry.status != strategy::PortfolioEntryStatus::Enabled {
            continue;
        }
        let definition = catalogue
            .iter()
            .find(|definition| definition.strategy_id == entry.strategy_id)
            .ok_or_else(|| format!("{} is not in the canonical catalogue", entry.strategy_id))?;
        if definition.provenance == "historical" {
            let Some(historical_strategy) = Strategy::from_name(&entry.strategy_id) else {
                return Err(format!(
                    "historical strategy {} has no registered AutoTrader evaluator",
                    entry.strategy_id
                ));
            };
            // Only strategies consumed by the production live-insight signal
            // path can be activated from this UI. Historical catalogue
            // presence alone is not an execution contract; dated carry and
            // offline/composite evaluators remain blocked until their own
            // production order contracts are represented here.
            if !historical_strategy.has_production_entry_signal_contract() {
                return Err(format!(
                    "historical strategy {} has no supported AutoTrader signal execution contract (dated carry requires its separate futures execution contract)",
                    entry.strategy_id
                ));
            }
            if historical_strategy.accepts_live_short_entries()
                && (!historical_strategy.supports_paper_long_only_execution()
                    || entry.execution_mode != strategy::PortfolioExecutionMode::PaperLongOnly)
            {
                return Err(format!(
                    "historical strategy {} accepts bearish entries; spot Paper Exchange activation requires the explicit paper_long_only portfolio mode",
                    entry.strategy_id
                ));
            }
            if !historical_strategy.supports_paper_long_only_execution()
                && entry.execution_mode == strategy::PortfolioExecutionMode::PaperLongOnly
            {
                return Err(format!(
                    "historical strategy {} does not support the paper_long_only execution contract",
                    entry.strategy_id
                ));
            }
            continue;
        }
        let configuration_version = entry.implementation_version.parse::<u64>().map_err(|_| {
            format!(
                "{} has an invalid implementation version",
                entry.strategy_id
            )
        })?;
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: entry.strategy_id.clone(),
            configuration_version,
            content_hash: entry
                .configuration_hash
                .clone()
                .ok_or_else(|| format!("{} has no configuration hash", entry.strategy_id))?,
        };
        let registration_key = candidate_configuration_registry_key(&identity);
        let registered = settings
            .approved_candidate_configurations
            .get(&registration_key)
            .is_some_and(|candidate| {
                loaded_candidate_identity(candidate).as_ref() == Ok(&identity)
            });
        if !registered {
            return Err(format!(
                "{} exact executable configuration is not registered",
                entry.strategy_id
            ));
        }
        if !candidate_paper_parity_gate_enabled_at(settings, &identity, now_ms) {
            return Err(format!(
                "{} exact-hash paper approval is absent, expired or revoked",
                entry.strategy_id
            ));
        }
    }
    Ok(())
}

fn activate_validated_portfolio_revision(
    settings: &mut Settings,
    mut proposed: strategy::PortfolioRevision,
    now_ms: u64,
    provenance: &str,
) -> Result<String, String> {
    let current_revision = settings
        .active_portfolio_revision
        .as_ref()
        .map(|revision| revision.revision)
        .unwrap_or_default();
    let next_revision = current_revision.saturating_add(1);
    proposed.revision = next_revision;
    proposed.revision_id = next_portfolio_revision_id(next_revision, now_ms);
    proposed.created_at_ms = now_ms.max(1);
    proposed.provenance = provenance.to_owned();
    validate_portfolio_runtime_readiness(settings, &proposed, now_ms)?;

    if let Some(previous) = settings.active_portfolio_revision.take() {
        settings
            .portfolio_revision_history
            .entry(previous.revision_id.clone())
            .or_insert(previous);
    }
    let revision_id = proposed.revision_id.clone();
    settings
        .portfolio_revision_history
        .insert(revision_id.clone(), proposed.clone());
    settings.active_portfolio_revision = Some(proposed);
    synchronize_legacy_selection_mirror(settings);
    settings.advance_entry_decision_revision();
    Ok(revision_id)
}

fn next_portfolio_revision_id(revision: u64, now_ms: u64) -> String {
    format!("portfolio-r{revision}-{}", now_ms.max(1))
}

fn synchronize_legacy_selection_mirror(settings: &mut Settings) {
    settings.strategies = settings
        .active_portfolio_revision
        .as_ref()
        .into_iter()
        .flat_map(|revision| revision.entries.values())
        .filter(|entry| {
            entry.status == strategy::PortfolioEntryStatus::Enabled
                && Strategy::from_name(&entry.strategy_id).is_some_and(|strategy| {
                    strategy.is_live_insight()
                        || strategy.is_dated_carry()
                        || strategy.is_legacy_composite()
                })
        })
        .filter_map(|entry| Strategy::from_name(&entry.strategy_id))
        .collect();
}

/// One-time, idempotent conversion from the previously persisted selectors to
/// the durable active portfolio. Existing exact registrations and approvals
/// are preserved; observation-only candidates remain disabled and candidates
/// without an executable registration are blocked.
pub(super) fn initialize_active_portfolio_revision(
    settings: &mut Settings,
    now_ms: u64,
) -> Result<bool, String> {
    if let Some(active) = &settings.active_portfolio_revision {
        let catalogue = strategy::canonical_strategy_catalogue()
            .map_err(|error| format!("canonical strategy catalogue failed: {error}"))?;
        active
            .validate_against_catalogue(&catalogue)
            .map_err(|error| format!("active portfolio revision is invalid: {error:?}"))?;
        synchronize_legacy_selection_mirror(settings);
        return Ok(false);
    }

    let catalogue = strategy::canonical_strategy_catalogue()
        .map_err(|error| format!("canonical strategy catalogue failed: {error}"))?;
    let mut entries = BTreeMap::new();
    for definition in &catalogue {
        let historical = definition.provenance == "historical";
        let metadata_only = definition.definition["kind"] == "research_metadata_only";
        let identity = definition
            .configuration_hash
            .as_ref()
            .zip(definition.configuration_version)
            .map(|(content_hash, configuration_version)| {
                strategy::CandidateConfigurationIdentity {
                    candidate_id: definition.strategy_id.clone(),
                    configuration_version,
                    content_hash: content_hash.clone(),
                }
            });

        let exact_qepr_registration = !historical
            && identity.as_ref().is_some_and(|identity| {
                settings
                    .qepr_observation_registry
                    .values()
                    .any(|registration| {
                        registration.candidate_configuration_identity == *identity
                            && registration.configuration.candidate_id == identity.candidate_id
                            && registration
                                .configuration
                                .content_hash()
                                .is_ok_and(|hash| hash == identity.content_hash)
                    })
            });
        let exact_qepr_approval = !historical
            && identity.as_ref().is_some_and(|identity| {
                candidate_paper_parity_gate_enabled_at(settings, identity, now_ms)
            });

        let status = if metadata_only {
            strategy::PortfolioEntryStatus::Blocked
        } else if historical {
            // Historical worker-selection fields are migration inputs only;
            // never turn a legacy strategy back on while creating the first
            // canonical portfolio revision.
            strategy::PortfolioEntryStatus::Disabled
        } else if exact_qepr_registration && exact_qepr_approval {
            strategy::PortfolioEntryStatus::Enabled
        } else if exact_qepr_registration {
            strategy::PortfolioEntryStatus::Disabled
        } else {
            strategy::PortfolioEntryStatus::Blocked
        };

        let parameters = if historical {
            definition.definition["configuration"].clone()
        } else if metadata_only {
            serde_json::Value::Null
        } else {
            definition.definition.clone()
        };
        let enabled = status == strategy::PortfolioEntryStatus::Enabled;
        let symbols = definition.symbol.iter().cloned().collect();
        let entry = strategy::PortfolioEntry {
            strategy_id: definition.strategy_id.clone(),
            implementation_version: definition
                .configuration_version
                .map(|version| version.to_string())
                .unwrap_or_else(|| "blocked".to_owned()),
            status,
            configuration_hash: definition.configuration_hash.clone(),
            parameters,
            symbols,
            timeframe: definition.timeframe.clone(),
            market_universe: None,
            execution_mode: if enabled {
                strategy::PortfolioExecutionMode::Paper
            } else {
                strategy::PortfolioExecutionMode::Disabled
            },
            execution_destination: enabled.then(|| "paper_exchange".to_owned()),
            allocation_pool_id: (enabled && !historical).then(|| "qepr_shared".to_owned()),
        };
        entries.insert(definition.strategy_id.clone(), entry);
    }

    let revision = strategy::PortfolioRevision {
        schema_version: 1,
        revision_id: format!("portfolio-migration-{}", now_ms.max(1)),
        revision: 1,
        created_at_ms: now_ms.max(1),
        provenance: "migration_from_persisted_runtime_selection".to_owned(),
        entries,
    };
    revision
        .validate_against_catalogue(&catalogue)
        .map_err(|error| format!("migrated portfolio revision is invalid: {error:?}"))?;
    settings
        .portfolio_revision_history
        .insert(revision.revision_id.clone(), revision.clone());
    settings.active_portfolio_revision = Some(revision);
    synchronize_legacy_selection_mirror(settings);
    Ok(true)
}

fn valid_evidence_hash(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn configured_candidate_observation_key(
    identity: &strategy::CandidateConfigurationIdentity,
    symbol: &str,
    timeframe: &str,
) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        identity.candidate_id,
        identity.configuration_version,
        identity.content_hash,
        symbol,
        timeframe
    )
}

fn configured_candidate_execution_evaluation_key(
    identity: &strategy::CandidateConfigurationIdentity,
    symbol: &str,
    timeframe: &str,
    portfolio_revision_id: &str,
    source_candle_identity: &str,
) -> String {
    format!(
        "{}:portfolio:{}:source:{}",
        configured_candidate_observation_key(identity, symbol, timeframe),
        portfolio_revision_id,
        source_candle_identity
    )
}

impl Settings {
    fn start_new_paper_account_epoch(&mut self, epoch: &paper_account_epoch::PaperAccountEpoch) {
        self.paper_account_epoch_id = epoch.epoch_id.clone();
        self.paper_account_epoch_started_at_ms = epoch.started_at_ms;
        // A reset must leave the account inert until the operator explicitly
        // resumes paper entries after validating the new epoch.
        self.entries_paused = true;
        self.used_notional_today = 0.0;
        self.dated_carry_reserved_usd = 0.0;
        self.realized_pnl = 0.0;
        self.daily_loss_limit_reduced = false;
        self.closed_trade_returns_percent.clear();
        self.closed_trade_timestamps_ms.clear();
        self.closed_trade_realized_usd.clear();
        self.closed_trade_fees_usd.clear();
        self.closed_trade_audit.clear();
        self.closed_trade_metrics_version = 0;
        self.daily_realized_pnl = 0.0;
        self.pnl_utc_day.clear();
        self.utc_day.clear();
        self.orders.clear();
        self.canonical_lifecycle_links.clear();
        self.canonical_lifecycle_sequence = 0;
        self.canonical_lifecycle_epoch = epoch.epoch_id.clone();
        self.exploratory_event_reservations.clear();
        self.scout_execution_assignments.clear();
        self.post_stop_reentry_cooldowns.clear();
        self.strategy_episode_reset_generations.clear();
        self.positions.clear();
        self.strategy_positions.clear();
        self.learning.clear();
        self.paper_learning_exploration_until_ms = 0;
        self.contextual_stop_loss_percents.clear();
        self.learned_context_stats.clear();
        self.learned_context_thresholds.clear();
        self.learned_execution_stats.clear();
        self.risk_limited_sizing = false;
        self.feedback_outbox.clear();
        self.post_exit_observations.clear();
        self.post_exit_adaptation_history.clear();
        self.closed_position_candle_evidence.clear();
        self.exit_timing_feedback_outbox.clear();
        self.exit_timing_history_backfill_version = 0;
        self.recent_profile_context_returns.clear();
        self.execution_learning.clear();
        self.execution_learning_imported = false;
        self.execution_learning_order_ids.clear();
        self.execution_feedback_outbox.clear();
        self.execution_fill_evidence_by_order.clear();
        self.learning_feedback_stats.clear();
        self.last_hedge_at.clear();
        self.last_decision.clear();
        self.last_decision_at = 0;
        self.entry_diagnostic_history.clear();
        self.entry_diagnostic_history_checkpoint_requested_through_ms = None;
        self.entry_diagnostic_history_checkpoint_requested_cycles = 0;
        self.entry_diagnostic_history_checkpoint_requested_bytes = 0;
        self.last_risk_note.clear();
        self.last_signal_at.clear();
        self.last_signal_direction.clear();
        self.last_signal_strength.clear();
        self.entry_floor_lift_until_ms.clear();
        self.daily_strategy_signal_cursors.clear();
        self.advance_entry_decision_revision();
    }

    pub(super) fn entry_decision_revision(&self) -> u64 {
        self.entry_decision_revision
    }

    /// Advance after a decision-relevant mutation and before releasing the
    /// Settings guard. Do not call for persistence-only or reservation-only
    /// writes.
    pub(super) fn advance_entry_decision_revision(&mut self) -> u64 {
        self.entry_decision_revision = self.entry_decision_revision.saturating_add(1);
        self.entry_decision_revision
    }

    /// Exact execution-learning fee input used by exploratory entry selection.
    /// This deliberately remains derivable from the full order ledger rather
    /// than copying historical orders into `EntryDecisionContext`; callers
    /// that captured it before planning can recompute it under the reservation
    /// lock only when the durable settings generation changed.
    pub(super) fn recent_exploratory_exit_fee_rate(
        &self,
        symbol: &str,
        strategy: &str,
        now_ms: u64,
    ) -> Option<(f64, usize)> {
        const FEE_HISTORY_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
        const MIN_COMPLETED_TRADES: usize = 5;
        let mut completed_trades = BTreeSet::new();
        let mut total_notional = 0.0;
        let mut weighted_fee = 0.0;
        for order in &self.orders {
            if !order.exploratory
                || order.symbol != symbol
                || order.strategy.as_deref() != Some(strategy)
                || order.purpose == "signal"
                || !matches!(
                    order.status.as_str(),
                    "filled" | "partially_filled_closed" | "expired_or_cancelled"
                )
                || order.timestamp > now_ms
                || now_ms.saturating_sub(order.timestamp) > FEE_HISTORY_WINDOW_MS
            {
                continue;
            }
            let Some(decision_id) = order.decision_id.as_deref() else {
                continue;
            };
            let Some(notional) = order
                .average_price
                .filter(|price| price.is_finite() && *price > 0.0)
                .map(|price| order.filled_quantity * price)
                .filter(|notional| notional.is_finite() && *notional > 0.0)
            else {
                continue;
            };
            let fee_rate = if order.order_type.starts_with("PostOnlyLimit")
                || order.order_type.starts_with("Gtd")
            {
                configured_maker_fee_rate()
            } else {
                configured_taker_fee_rate()
            };
            completed_trades.insert(decision_id.to_owned());
            total_notional += notional;
            weighted_fee += notional * fee_rate;
        }
        if completed_trades.len() < MIN_COMPLETED_TRADES || total_notional <= 0.0 {
            return None;
        }
        Some((weighted_fee / total_notional, completed_trades.len()))
    }
}

/// Immutable point-in-time settings required by the signal entry decision.
/// It deliberately excludes historical orders, audit/feedback queues, and
/// unrelated operational state. Only still-active orders are retained because
/// pending capital reservations are part of the allocation contract.
#[derive(Clone)]
struct EntryDecisionContext {
    settings_revision: u64,
    strategies: Vec<Strategy>,
    active_portfolio_revision: Option<strategy::PortfolioRevision>,
    max_order_notional: f64,
    daily_notional_limit: f64,
    daily_strategy_notional_limit: f64,
    dated_carry_reserved_usd: f64,
    usd_rates: BTreeMap<String, f64>,
    exploration_percent: f64,
    risk_appetite: f64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    vwap_duration_minutes: u64,
    vwap_participation_percent: f64,
    limit_offset_bps: f64,
    trigger_offset_bps: f64,
    trailing_distance_percent: f64,
    positions: BTreeMap<String, TraderPosition>,
    strategy_positions: BTreeMap<String, BTreeMap<String, TraderPosition>>,
    closed_trade_returns_percent: Vec<f64>,
    closed_trade_audit: Vec<ClosedTradeAuditRecord>,
    orders: Vec<TraderOrder>,
    learned_profiles: BTreeMap<String, strategy::StrategyProfile>,
    learned_exit_protection_policies: BTreeMap<String, strategy::LearnedExitProtectionPolicy>,
    learned_structure_policies: BTreeMap<String, strategy::LearnedStructurePolicy>,
    learned_scout_parameter_variants: Vec<strategy::ScoutParameterVariant>,
    strategy_parameter_overrides: BTreeMap<String, f64>,
    learned_strategy_size_multipliers: BTreeMap<String, f64>,
    paper_learning_exploration_until_ms: u64,
    recent_profile_context_returns: BTreeMap<String, Vec<(u64, f64)>>,
    contextual_stop_loss_percents: BTreeMap<String, f64>,
    learned_execution_stats: BTreeMap<String, strategy::ExecutionLearningStat>,
    execution_learning: BTreeMap<String, ExecutionLearningStats>,
    risk_limited_sizing: bool,
    #[cfg(test)]
    test_only_structure_policy_token: Option<String>,
    #[cfg(test)]
    test_only_synthetic_walk_forward_token: Option<String>,
}

impl EntryDecisionContext {
    fn from_settings(settings: &Settings, settings_revision: u64) -> Self {
        let orders = settings
            .orders
            .iter()
            .filter(|order| {
                matches!(
                    order.status.as_str(),
                    "submitting" | "accepted" | "resting" | "partially_filled"
                ) && order.quantity > order.filled_quantity + 1e-12
            })
            .cloned()
            .collect();
        Self {
            settings_revision,
            strategies: settings
                .active_portfolio_revision
                .as_ref()
                .into_iter()
                .flat_map(|revision| revision.entries.values())
                .filter(|entry| entry.status == strategy::PortfolioEntryStatus::Enabled)
                .filter_map(|entry| Strategy::from_name(&entry.strategy_id))
                .collect(),
            active_portfolio_revision: settings.active_portfolio_revision.clone(),
            max_order_notional: settings.max_order_notional,
            daily_notional_limit: settings.daily_notional_limit,
            daily_strategy_notional_limit: settings.daily_strategy_notional_limit,
            dated_carry_reserved_usd: settings.dated_carry_reserved_usd,
            usd_rates: settings.usd_rates.clone(),
            exploration_percent: settings.exploration_percent,
            risk_appetite: settings.risk_appetite,
            stop_loss_percent: settings.stop_loss_percent,
            take_profit_percent: settings.take_profit_percent,
            vwap_duration_minutes: settings.vwap_duration_minutes,
            vwap_participation_percent: settings.vwap_participation_percent,
            limit_offset_bps: settings.limit_offset_bps,
            trigger_offset_bps: settings.trigger_offset_bps,
            trailing_distance_percent: settings.trailing_distance_percent,
            positions: settings.positions.clone(),
            strategy_positions: settings.strategy_positions.clone(),
            closed_trade_returns_percent: settings.closed_trade_returns_percent.clone(),
            closed_trade_audit: settings.closed_trade_audit.clone(),
            orders,
            learned_profiles: settings.learned_profiles.clone(),
            learned_exit_protection_policies: settings.learned_exit_protection_policies.clone(),
            learned_structure_policies: settings.learned_structure_policies.clone(),
            learned_scout_parameter_variants: settings.learned_scout_parameter_variants.clone(),
            strategy_parameter_overrides: settings.strategy_parameter_overrides.clone(),
            learned_strategy_size_multipliers: settings.learned_strategy_size_multipliers.clone(),
            paper_learning_exploration_until_ms: settings.paper_learning_exploration_until_ms,
            recent_profile_context_returns: settings.recent_profile_context_returns.clone(),
            contextual_stop_loss_percents: settings.contextual_stop_loss_percents.clone(),
            learned_execution_stats: settings.learned_execution_stats.clone(),
            execution_learning: settings.execution_learning.clone(),
            risk_limited_sizing: settings.risk_limited_sizing,
            #[cfg(test)]
            test_only_structure_policy_token: settings.test_only_structure_policy_token.clone(),
            #[cfg(test)]
            test_only_synthetic_walk_forward_token: settings
                .test_only_synthetic_walk_forward_token
                .clone(),
        }
    }

    fn settings_revision(&self) -> u64 {
        self.settings_revision
    }
}

/// Read-only view shared by full Settings consumers and the smaller immutable
/// entry context. Keeping helper algorithms generic avoids parallel logic.
trait EntryDecisionSettings {
    fn entry_settings(&self) -> EntryDecisionSettingsRef<'_>;
}

#[derive(Clone, Copy)]
struct EntryDecisionSettingsRef<'a> {
    strategies: &'a [Strategy],
    active_portfolio_revision: Option<&'a strategy::PortfolioRevision>,
    max_order_notional: f64,
    daily_notional_limit: f64,
    daily_strategy_notional_limit: f64,
    dated_carry_reserved_usd: f64,
    usd_rates: &'a BTreeMap<String, f64>,
    exploration_percent: f64,
    risk_appetite: f64,
    stop_loss_percent: f64,
    take_profit_percent: f64,
    vwap_duration_minutes: u64,
    vwap_participation_percent: f64,
    limit_offset_bps: f64,
    trigger_offset_bps: f64,
    trailing_distance_percent: f64,
    positions: &'a BTreeMap<String, TraderPosition>,
    strategy_positions: &'a BTreeMap<String, BTreeMap<String, TraderPosition>>,
    closed_trade_returns_percent: &'a [f64],
    closed_trade_audit: &'a [ClosedTradeAuditRecord],
    orders: &'a [TraderOrder],
    learned_profiles: &'a BTreeMap<String, strategy::StrategyProfile>,
    learned_exit_protection_policies: &'a BTreeMap<String, strategy::LearnedExitProtectionPolicy>,
    learned_structure_policies: &'a BTreeMap<String, strategy::LearnedStructurePolicy>,
    learned_scout_parameter_variants: &'a [strategy::ScoutParameterVariant],
    strategy_parameter_overrides: &'a BTreeMap<String, f64>,
    learned_strategy_size_multipliers: &'a BTreeMap<String, f64>,
    paper_learning_exploration_until_ms: u64,
    recent_profile_context_returns: &'a BTreeMap<String, Vec<(u64, f64)>>,
    contextual_stop_loss_percents: &'a BTreeMap<String, f64>,
    learned_execution_stats: &'a BTreeMap<String, strategy::ExecutionLearningStat>,
    execution_learning: &'a BTreeMap<String, ExecutionLearningStats>,
    risk_limited_sizing: bool,
    #[cfg(test)]
    test_only_structure_policy_token: Option<&'a str>,
    #[cfg(test)]
    test_only_synthetic_walk_forward_token: Option<&'a str>,
}

impl EntryDecisionSettings for EntryDecisionSettingsRef<'_> {
    fn entry_settings(&self) -> EntryDecisionSettingsRef<'_> {
        *self
    }
}

impl EntryDecisionSettings for Settings {
    fn entry_settings(&self) -> EntryDecisionSettingsRef<'_> {
        EntryDecisionSettingsRef {
            strategies: &self.strategies,
            active_portfolio_revision: self.active_portfolio_revision.as_ref(),
            max_order_notional: self.max_order_notional,
            daily_notional_limit: self.daily_notional_limit,
            daily_strategy_notional_limit: self.daily_strategy_notional_limit,
            dated_carry_reserved_usd: self.dated_carry_reserved_usd,
            usd_rates: &self.usd_rates,
            exploration_percent: self.exploration_percent,
            risk_appetite: self.risk_appetite,
            stop_loss_percent: self.stop_loss_percent,
            take_profit_percent: self.take_profit_percent,
            vwap_duration_minutes: self.vwap_duration_minutes,
            vwap_participation_percent: self.vwap_participation_percent,
            limit_offset_bps: self.limit_offset_bps,
            trigger_offset_bps: self.trigger_offset_bps,
            trailing_distance_percent: self.trailing_distance_percent,
            positions: &self.positions,
            strategy_positions: &self.strategy_positions,
            closed_trade_returns_percent: &self.closed_trade_returns_percent,
            closed_trade_audit: &self.closed_trade_audit,
            orders: &self.orders,
            learned_profiles: &self.learned_profiles,
            learned_exit_protection_policies: &self.learned_exit_protection_policies,
            learned_structure_policies: &self.learned_structure_policies,
            learned_scout_parameter_variants: &self.learned_scout_parameter_variants,
            strategy_parameter_overrides: &self.strategy_parameter_overrides,
            learned_strategy_size_multipliers: &self.learned_strategy_size_multipliers,
            paper_learning_exploration_until_ms: self.paper_learning_exploration_until_ms,
            recent_profile_context_returns: &self.recent_profile_context_returns,
            contextual_stop_loss_percents: &self.contextual_stop_loss_percents,
            learned_execution_stats: &self.learned_execution_stats,
            execution_learning: &self.execution_learning,
            risk_limited_sizing: self.risk_limited_sizing,
            #[cfg(test)]
            test_only_structure_policy_token: self.test_only_structure_policy_token.as_deref(),
            #[cfg(test)]
            test_only_synthetic_walk_forward_token: self
                .test_only_synthetic_walk_forward_token
                .as_deref(),
        }
    }
}

impl EntryDecisionSettings for tokio::sync::MutexGuard<'_, Settings> {
    fn entry_settings(&self) -> EntryDecisionSettingsRef<'_> {
        Settings::entry_settings(&**self)
    }
}

impl EntryDecisionSettings for EntryDecisionContext {
    fn entry_settings(&self) -> EntryDecisionSettingsRef<'_> {
        EntryDecisionSettingsRef {
            strategies: &self.strategies,
            active_portfolio_revision: self.active_portfolio_revision.as_ref(),
            max_order_notional: self.max_order_notional,
            daily_notional_limit: self.daily_notional_limit,
            daily_strategy_notional_limit: self.daily_strategy_notional_limit,
            dated_carry_reserved_usd: self.dated_carry_reserved_usd,
            usd_rates: &self.usd_rates,
            exploration_percent: self.exploration_percent,
            risk_appetite: self.risk_appetite,
            stop_loss_percent: self.stop_loss_percent,
            take_profit_percent: self.take_profit_percent,
            vwap_duration_minutes: self.vwap_duration_minutes,
            vwap_participation_percent: self.vwap_participation_percent,
            limit_offset_bps: self.limit_offset_bps,
            trigger_offset_bps: self.trigger_offset_bps,
            trailing_distance_percent: self.trailing_distance_percent,
            positions: &self.positions,
            strategy_positions: &self.strategy_positions,
            closed_trade_returns_percent: &self.closed_trade_returns_percent,
            closed_trade_audit: &self.closed_trade_audit,
            orders: &self.orders,
            learned_profiles: &self.learned_profiles,
            learned_exit_protection_policies: &self.learned_exit_protection_policies,
            learned_structure_policies: &self.learned_structure_policies,
            learned_scout_parameter_variants: &self.learned_scout_parameter_variants,
            strategy_parameter_overrides: &self.strategy_parameter_overrides,
            learned_strategy_size_multipliers: &self.learned_strategy_size_multipliers,
            paper_learning_exploration_until_ms: self.paper_learning_exploration_until_ms,
            recent_profile_context_returns: &self.recent_profile_context_returns,
            contextual_stop_loss_percents: &self.contextual_stop_loss_percents,
            learned_execution_stats: &self.learned_execution_stats,
            execution_learning: &self.execution_learning,
            risk_limited_sizing: self.risk_limited_sizing,
            #[cfg(test)]
            test_only_structure_policy_token: self.test_only_structure_policy_token.as_deref(),
            #[cfg(test)]
            test_only_synthetic_walk_forward_token: self
                .test_only_synthetic_walk_forward_token
                .as_deref(),
        }
    }
}

const UNATTRIBUTED_POSITION_MANAGER_CONTEXT: &str = "unattributed:position-manager-reconciliation";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PostStopReentryCooldown {
    stopped_at_ms: u64,
    cooldown_until_ms: u64,
    profile_id: Option<String>,
    event_identity_version: u16,
    stopped_event_id: Option<String>,
    stopped_episode_id: Option<String>,
    #[serde(default)]
    scout_family_id: Option<String>,
    #[serde(default)]
    scout_comparison_id: Option<String>,
    #[serde(default)]
    scout_source_insight_event_id: Option<String>,
    #[serde(default)]
    scout_opportunity_cluster_id: Option<String>,
    #[serde(default)]
    scout_arm_role: Option<String>,
    #[serde(default)]
    scout_assignment_expires_at_ms: Option<u64>,
    #[serde(default)]
    episode_reset_generation: Option<u64>,
    /// New v1 stops require the worker to acknowledge reset before re-entry.
    /// Legacy cooldowns remain best-effort and use their original event gate.
    #[serde(default)]
    episode_reset_required: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StrategyEpisodeResetState {
    symbol: String,
    strategy: String,
    profile_id: String,
    generation: u64,
    last_reset_episode_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ClosedTradeAuditStatus {
    #[default]
    Eligible,
    NeedsAudit,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ClosedTradeAuditRecord {
    #[serde(default)]
    status: ClosedTradeAuditStatus,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    trade_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LearningFeedbackQueueStats {
    #[serde(default)]
    attempts: u64,
    #[serde(default)]
    acknowledged: u64,
    #[serde(default)]
    rejected: u64,
    #[serde(default)]
    transient_errors: u64,
    #[serde(default)]
    terminal_drops: u64,
    #[serde(default)]
    evicted_oldest: u64,
    #[serde(default)]
    outcome_capacity_rejections: u64,
    #[serde(default)]
    permanent_rejections: u64,
    #[serde(default)]
    last_attempt_at_ms: Option<u64>,
    #[serde(default)]
    latest_reason: Option<String>,
    #[serde(default)]
    latest_reason_at_ms: Option<u64>,
}

fn deserialize_strategies<'de, D>(deserializer: D) -> Result<Vec<Strategy>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;

    let values = Vec::<serde_json::Value>::deserialize(deserializer)?;
    let mut strategies = Vec::new();
    for value in values {
        if value.as_str() == Some("live-insights") {
            strategies.extend([
                Strategy::LiveMomentum,
                Strategy::LiveTradeFlow,
                Strategy::LiveOrderBook,
                Strategy::LiveVwapDislocation,
                Strategy::LiveAbsorptionPressure,
                Strategy::LiveRangeMeanReversion,
            ]);
        } else {
            strategies.push(serde_json::from_value(value).map_err(D::Error::custom)?);
        }
    }
    Ok(strategies)
}
fn default_order_limit() -> f64 {
    DEFAULT_MAX_ORDER_NOTIONAL
}
fn default_daily_loss_limit() -> f64 {
    DEFAULT_DAILY_REALIZED_LOSS_LIMIT
}
fn default_exploration_percent() -> f64 {
    EXPLORATION_NOTIONAL_FRACTION * 100.0
}
fn default_risk_appetite() -> f64 {
    50.0
}
fn default_max_open_positions() -> usize {
    20
}
fn default_max_intraday_open_positions() -> usize {
    DEFAULT_MAX_INTRADAY_OPEN_POSITIONS
}
fn default_max_daily_open_positions() -> usize {
    DEFAULT_MAX_DAILY_OPEN_POSITIONS
}
fn default_intraday_notional_limit() -> f64 {
    DEFAULT_INTRADAY_NOTIONAL_LIMIT
}
fn default_daily_strategy_notional_limit() -> f64 {
    DEFAULT_DAILY_STRATEGY_NOTIONAL_LIMIT
}
fn default_max_entries_per_auto_position() -> u32 {
    DEFAULT_MAX_ENTRIES_PER_AUTO_POSITION
}
fn default_stop_loss_percent() -> f64 {
    DEFAULT_STOP_LOSS_PERCENT
}
fn default_take_profit_percent() -> f64 {
    DEFAULT_TAKE_PROFIT_PERCENT
}
fn default_vwap_duration() -> u64 {
    5
}
fn default_vwap_participation() -> f64 {
    20.0
}
fn default_limit_offset() -> f64 {
    0.0
}
fn default_trigger_offset() -> f64 {
    20.0
}
fn default_trailing_distance() -> f64 {
    0.10
}
fn default_closed_trade_window() -> usize {
    200
}
fn default_daily_limit() -> f64 {
    DEFAULT_DAILY_NOTIONAL
}
fn default_usd_rates() -> BTreeMap<String, f64> {
    BTreeMap::from([
        ("USD".to_owned(), 1.0),
        ("USDT".to_owned(), 1.0),
        ("USDC".to_owned(), 1.0),
    ])
}
fn default_strategies() -> Vec<Strategy> {
    std::iter::once(Strategy::default())
        .chain(Strategy::live_strategies().filter(|strategy| !strategy.is_legacy_composite()))
        .collect()
}
fn default_signal_strategies_enabled() -> bool {
    true
}
fn default_entries_paused() -> bool {
    std::env::var("AUTO_TRADER_ENTRIES_PAUSED")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}
fn default_learning_observation_only() -> bool {
    strategy::learning_observation_only_enabled()
}
fn default_promotion_approval_mode() -> String {
    "manual".to_owned()
}
fn default_live_scout_parameter_samples() -> usize {
    3
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            paper_account_epoch_id: "legacy".into(),
            paper_account_epoch_started_at_ms: 0,
            enabled: false,
            entries_paused: default_entries_paused(),
            learning_enabled: false,
            exploratory_execution_authorized: false,
            learning_observation_only: default_learning_observation_only(),
            promotion_approval_mode: default_promotion_approval_mode(),
            learning_control_audit: Vec::new(),
            strategies: default_strategies(),
            active_portfolio_revision: None,
            portfolio_revision_history: BTreeMap::new(),
            portfolio_revision_proposals: BTreeMap::new(),
            learning_portfolio_promotion_enabled: false,
            signal_strategies_enabled: default_signal_strategies_enabled(),
            max_order_notional: default_order_limit(),
            daily_notional_limit: default_daily_limit(),
            used_notional_today: 0.0,
            dated_carry_reserved_usd: 0.0,
            usd_rates: default_usd_rates(),
            realized_pnl: 0.0,
            daily_realized_loss_limit: default_daily_loss_limit(),
            exploration_percent: default_exploration_percent(),
            risk_appetite: default_risk_appetite(),
            max_open_positions: default_max_open_positions(),
            max_intraday_open_positions: default_max_intraday_open_positions(),
            max_daily_open_positions: default_max_daily_open_positions(),
            intraday_notional_limit: default_intraday_notional_limit(),
            daily_strategy_notional_limit: default_daily_strategy_notional_limit(),
            daily_strategy_budgets: BTreeMap::new(),
            intraday_strategy_budgets: BTreeMap::new(),
            max_entries_per_auto_position: default_max_entries_per_auto_position(),
            stop_loss_percent: default_stop_loss_percent(),
            take_profit_percent: default_take_profit_percent(),
            daily_loss_limit_reduced: false,
            vwap_duration_minutes: default_vwap_duration(),
            vwap_participation_percent: default_vwap_participation(),
            limit_offset_bps: default_limit_offset(),
            trigger_offset_bps: default_trigger_offset(),
            trailing_distance_percent: default_trailing_distance(),
            closed_trade_window: default_closed_trade_window(),
            minimum_live_scout_parameter_samples: default_live_scout_parameter_samples(),
            closed_trade_returns_percent: Vec::new(),
            closed_trade_timestamps_ms: Vec::new(),
            closed_trade_realized_usd: Vec::new(),
            closed_trade_fees_usd: Vec::new(),
            closed_trade_audit: Vec::new(),
            closed_trade_metrics_version: 4,
            daily_realized_pnl: 0.0,
            pnl_utc_day: utc_day(),
            utc_day: utc_day(),
            orders: Vec::new(),
            canonical_lifecycle_links: BTreeMap::new(),
            canonical_lifecycle_sequence: 0,
            canonical_lifecycle_epoch: new_canonical_lifecycle_epoch(),
            exploratory_event_reservations: BTreeMap::new(),
            scout_execution_assignments: BTreeMap::new(),
            post_stop_reentry_cooldowns: BTreeMap::new(),
            strategy_episode_reset_generations: BTreeMap::new(),
            positions: BTreeMap::new(),
            strategy_positions: BTreeMap::new(),
            learning: BTreeMap::new(),
            feedback_outbox: Vec::new(),
            post_exit_observations: Vec::new(),
            post_exit_adaptation_history: Vec::new(),
            closed_position_candle_evidence: Vec::new(),
            exit_timing_feedback_outbox: Vec::new(),
            exit_timing_history_backfill_version: 0,
            profile_registration_outbox: Vec::new(),
            profile_registration_enqueued_at_ms: BTreeMap::new(),
            registered_profile_ids: BTreeSet::new(),
            learned_profiles: BTreeMap::new(),
            learned_exit_protection_policies: BTreeMap::new(),
            learned_structure_policies: BTreeMap::new(),
            #[cfg(test)]
            test_only_structure_policy_token: None,
            learned_exit_policy_assessments: BTreeMap::new(),
            learned_walk_forward_evidence: BTreeMap::new(),
            #[cfg(test)]
            test_only_synthetic_walk_forward_token: None,
            learned_context_thresholds: BTreeMap::new(),
            active_live_strategy_profiles: BTreeMap::new(),
            approved_candidate_configurations: BTreeMap::new(),
            approved_candidate_loaded_at_ms: BTreeMap::new(),
            candidate_paper_parity_gates: BTreeMap::new(),
            configured_candidate_observations: BTreeMap::new(),
            configured_candidate_execution_evaluations: BTreeMap::new(),
            qepr_observation_registry: BTreeMap::new(),
            qepr_observation_records: BTreeMap::new(),
            qepr_observation_evaluation_counts: BTreeMap::new(),
            qepr_observation_blockers: BTreeMap::new(),
            learned_scout_parameter_variants: Vec::new(),
            learned_strategy_size_multipliers: BTreeMap::new(),
            paper_learning_exploration_until_ms: 0,
            recent_profile_context_returns: BTreeMap::new(),
            contextual_stop_loss_percents: BTreeMap::new(),
            learned_context_stats: BTreeMap::new(),
            learned_execution_stats: BTreeMap::new(),
            execution_learning: BTreeMap::new(),
            execution_learning_imported: false,
            execution_learning_order_ids: BTreeSet::new(),
            execution_feedback_outbox: Vec::new(),
            execution_fill_evidence_by_order: BTreeMap::new(),
            learning_feedback_stats: BTreeMap::new(),
            strategy_parameter_overrides: BTreeMap::new(),
            last_hedge_at: BTreeMap::new(),
            last_decision: String::new(),
            last_decision_at: 0,
            entry_diagnostic_history: Vec::new(),
            entry_diagnostic_history_checkpoint_requested_through_ms: None,
            entry_diagnostic_history_checkpoint_requested_cycles: 0,
            entry_diagnostic_history_checkpoint_requested_bytes: 0,
            last_risk_note: String::new(),
            risk_limited_sizing: false,
            entry_decision_revision: 0,
            last_signal_at: BTreeMap::new(),
            last_signal_direction: BTreeMap::new(),
            last_signal_strength: BTreeMap::new(),
            entry_floor_lift_until_ms: BTreeMap::new(),
            daily_strategy_signal_cursors: BTreeMap::new(),
        }
    }
}

fn new_canonical_lifecycle_epoch() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{nanos}", std::process::id())
}

/// Hash the complete declared strategy parameter set using a versioned,
/// sorted JSON representation. Partial or non-finite profiles remain unknown.
fn canonical_profile_hash_v1(
    symbol: &str,
    strategy: &str,
    profile_id: &str,
    parameters: &BTreeMap<String, f64>,
) -> Option<String> {
    let strategy_kind = Strategy::from_name(strategy)?;
    let specs = strategy_kind.parameter_specs();
    if specs.is_empty() {
        return None;
    }
    let canonical_parameters = specs
        .iter()
        .map(|spec| {
            parameters
                .get(spec.key.as_str())
                .filter(|value| value.is_finite())
                .map(|value| (spec.key.as_str(), *value))
        })
        .collect::<Option<BTreeMap<_, _>>>()?;
    let encoded = serde_json::to_vec(&serde_json::json!({
        "canonical_hash_version": 1,
        "symbol": symbol,
        "strategy": strategy,
        "profile_id": profile_id,
        "parameters": canonical_parameters,
    }))
    .ok()?;
    use sha2::Digest;
    Some(format!("sha256:v1:{:x}", sha2::Sha256::digest(encoded)))
}

fn canonical_lifecycle_identity_for_reservation(
    settings: &mut Settings,
    decision_key: &str,
    profile_id: Option<String>,
    profile_hash: Option<String>,
    profile_version: Option<u64>,
    structure_attribution: Option<strategy::StructureAttribution>,
    structure_policy_reference: Option<strategy::StructurePolicyReference>,
    exploratory: bool,
    existing_trade_id: Option<String>,
    source_episode_id: Option<String>,
) -> Option<CanonicalLifecycleIdentity> {
    if let Some(existing) = settings.canonical_lifecycle_links.get(decision_key) {
        return Some(existing.clone());
    }
    if settings.canonical_lifecycle_epoch.is_empty() {
        settings.canonical_lifecycle_epoch = new_canonical_lifecycle_epoch();
    }
    settings.canonical_lifecycle_sequence = settings.canonical_lifecycle_sequence.checked_add(1)?;
    let sequence = settings.canonical_lifecycle_sequence;
    let epoch = settings.canonical_lifecycle_epoch.as_str();
    let identity = CanonicalLifecycleIdentity {
        schema_version: 1,
        opportunity_id: format!("autotrader:v1:opportunity:{epoch}:{sequence}"),
        // The versioned strategy worker owns thesis continuation/reset
        // semantics. Preserve its stable episode across distinct accepted
        // decisions; legacy callers without a versioned episode retain the
        // conservative per-reservation identity.
        episode_id: source_episode_id
            .unwrap_or_else(|| format!("autotrader:v1:episode:{epoch}:{sequence}")),
        trade_id: existing_trade_id
            .unwrap_or_else(|| format!("autotrader:v1:trade:{epoch}:{sequence}")),
        profile_id,
        profile_hash,
        profile_version,
        structure_attribution,
        structure_policy_reference,
        execution_mode: "paper".to_owned(),
        entry_policy: if exploratory { "exploratory" } else { "strict" }.to_owned(),
        source: "auto_trader_entry_reservation".to_owned(),
    };
    settings
        .canonical_lifecycle_links
        .insert(decision_key.to_owned(), identity.clone());
    Some(identity)
}

fn prune_canonical_lifecycle_links(settings: &mut Settings) {
    let mut retained_keys = settings
        .orders
        .iter()
        .filter_map(|order| order.decision_id.clone())
        .collect::<BTreeSet<_>>();
    let mut retain_position = |position: &TraderPosition| {
        if position.quantity.abs() > 1e-12 {
            retained_keys.extend(position.entry_decision_id.iter().cloned());
            retained_keys.extend(position.trade_id.iter().cloned());
        }
    };
    for position in settings.positions.values() {
        retain_position(position);
    }
    for position in settings
        .strategy_positions
        .values()
        .flat_map(|lots| lots.values())
    {
        retain_position(position);
    }
    settings
        .canonical_lifecycle_links
        .retain(|key, _| retained_keys.contains(key));
}

#[cfg(test)]
mod canonical_lifecycle_identity_tests {
    use super::*;

    #[test]
    fn executable_evaluation_identity_is_revision_and_source_candle_scoped() {
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: "DAY001".into(),
            configuration_version: 1,
            content_hash: format!("sha256:{}", "a".repeat(64)),
        };
        let first = configured_candidate_execution_evaluation_key(
            &identity,
            "BTCUSDT",
            "1d",
            "portfolio-r3",
            "epoch:source-1",
        );
        assert_ne!(
            first,
            configured_candidate_execution_evaluation_key(
                &identity,
                "BTCUSDT",
                "1d",
                "portfolio-r4",
                "epoch:source-1",
            )
        );
        assert_ne!(
            first,
            configured_candidate_execution_evaluation_key(
                &identity,
                "BTCUSDT",
                "1d",
                "portfolio-r3",
                "epoch:source-2",
            )
        );
    }

    #[test]
    fn executable_evaluation_deduplication_survives_settings_restart() {
        let identity = strategy::CandidateConfigurationIdentity {
            candidate_id: "DAY004".into(),
            configuration_version: 1,
            content_hash: format!("sha256:{}", "b".repeat(64)),
        };
        let source_candle_identity = "binance:ETHUSDT:1d:2026-12-28";
        let key = configured_candidate_execution_evaluation_key(
            &identity,
            "ETHUSDT",
            "1d",
            "portfolio-r3-1798547175253",
            source_candle_identity,
        );
        let evaluation = ConfiguredCandidateExecutionEvaluation {
            candidate_configuration_identity: identity.clone(),
            portfolio_revision_id: "portfolio-r3-1798547175253".into(),
            symbol: "ETHUSDT".into(),
            timeframe: "1d".into(),
            evaluated_at_ms: 1_798_473_600_000,
            signal_close_time_ms: 1_798_473_599_999,
            entry_conditions_met: false,
            regime_conditions_met: false,
            eligible: false,
            eligible_signal_emitted: false,
            predicate_evidence: serde_json::json!({"price_above": false}),
            source_candle_identity: source_candle_identity.into(),
        };
        let mut before_restart = Settings::default();
        before_restart
            .configured_candidate_execution_evaluations
            .insert(key.clone(), evaluation);

        // Settings is the durable AutoTrader snapshot loaded on process start.
        let snapshot = serde_json::to_vec(&before_restart).unwrap();
        let mut after_restart: Settings = serde_json::from_slice(&snapshot).unwrap();
        assert!(
            after_restart
                .configured_candidate_execution_evaluations
                .contains_key(&key)
        );

        let duplicate_source_key = configured_candidate_execution_evaluation_key(
            &identity,
            "ETHUSDT",
            "1d",
            "portfolio-r3-1798547175253",
            source_candle_identity,
        );
        assert_eq!(duplicate_source_key, key);

        let next_source_key = configured_candidate_execution_evaluation_key(
            &identity,
            "ETHUSDT",
            "1d",
            "portfolio-r3-1798547175253",
            "binance:ETHUSDT:1d:2026-12-29",
        );
        assert_ne!(next_source_key, key);
        assert!(
            !after_restart
                .configured_candidate_execution_evaluations
                .contains_key(&next_source_key)
        );
        let next_evaluation = after_restart
            .configured_candidate_execution_evaluations
            .get(&key)
            .unwrap()
            .clone();
        after_restart
            .configured_candidate_execution_evaluations
            .insert(next_source_key.clone(), next_evaluation);
        assert!(
            after_restart
                .configured_candidate_execution_evaluations
                .contains_key(&next_source_key)
        );
    }

    #[test]
    fn qepr_cycle_requires_exact_loaded_candidate_active_paper_entry_and_approval() {
        let configuration: strategy::StrategyConfiguration = serde_json::from_str(include_str!(
            "../../../strategy/tests/fixtures/qepr_v1/configurations/day001.json"
        ))
        .unwrap();
        let mut candidate = strategy::ConfiguredCandidate::new(configuration.clone()).unwrap();
        candidate.validation_state = strategy::ConfigurationValidationState::SchemaValid;
        candidate.promotion_state = strategy::PromotionState::Approved;
        candidate.approval = Some(strategy::ConfigurationApproval {
            approver_id: "unit-test-approver".into(),
            approved_content_hash: candidate.content_hash.clone(),
            approved_at_ms: 1,
        });
        let identity = candidate.identity();
        let registry_key = candidate_configuration_registry_key(&identity);
        let qepr_approval = test_qepr_paper_approval(&identity, 1, 1_000);
        let mut settings = Settings::default();
        settings
            .approved_candidate_configurations
            .insert(registry_key.clone(), candidate);
        settings.qepr_observation_registry.insert(
            registry_key.clone(),
            QeprObservationRegistration {
                candidate_configuration_identity: identity.clone(),
                configuration,
                registered_at_ms: 1,
                research_source: "test fixture".into(),
                research_reference_trade_sha256: format!("sha256:{}", "a".repeat(64)),
            },
        );
        settings.candidate_paper_parity_gates.insert(
            registry_key,
            CandidatePaperParityGateReceipt {
                candidate_configuration_identity: Some(identity.clone()),
                enabled: true,
                approved_by: qepr_approval.approver_id.clone(),
                paper_evidence_id: qepr_approval.paper_execution_evidence.evidence_id.clone(),
                paper_evidence_hash: qepr_approval.paper_execution_evidence.content_hash.clone(),
                parity_evidence_id: qepr_approval
                    .research_runtime_parity_evidence
                    .evidence_id
                    .clone(),
                parity_evidence_hash: qepr_approval
                    .research_runtime_parity_evidence
                    .content_hash
                    .clone(),
                enabled_at_ms: 1,
                approval: Some(qepr_approval),
            },
        );

        initialize_active_portfolio_revision(&mut settings, 10).unwrap();
        assert!(has_enabled_qepr_execution_candidate(&settings, 100));
        settings
            .active_portfolio_revision
            .as_mut()
            .unwrap()
            .entries
            .get_mut("DAY001")
            .unwrap()
            .status = strategy::PortfolioEntryStatus::Disabled;
        assert!(!has_enabled_qepr_execution_candidate(&settings, 100));
    }

    #[test]
    fn captured_structure_lineage_is_immutable_and_restores_with_reservation() {
        let attribution = strategy::StructureAttribution {
            schema_version: strategy::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "swing-failure".into(),
            detector_version: "1".into(),
            variant_id: "baseline".into(),
            parameters_sha256: format!("sha256:{}", "0".repeat(64)),
            parameters: None,
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "baseline".into(),
            context: None,
        };
        // Hash-only attribution is valid provenance but remains explicitly
        // incomplete according to the Strategy contract.
        assert!(attribution.is_valid());
        let policy = strategy::StructurePolicyReference {
            policy_id: "policy-1".into(),
            policy_version: 2,
            policy_hash: format!("sha256:{}", "0".repeat(64)),
            profile_id: "profile-a".into(),
            profile_version: 3,
        };
        let mut settings = Settings::default();
        let first = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            "decision-a",
            Some("profile-a".into()),
            None,
            Some(3),
            Some(attribution.clone()),
            Some(policy.clone()),
            false,
            None,
            None,
        )
        .unwrap();
        let encoded = serde_json::to_value(&settings).unwrap();
        let mut restarted: Settings = serde_json::from_value(encoded).unwrap();
        let retried = canonical_lifecycle_identity_for_reservation(
            &mut restarted,
            "decision-a",
            Some("profile-a".into()),
            None,
            Some(3),
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap();
        assert_eq!(first, retried);
        assert_eq!(retried.structure_attribution, Some(attribution));
        assert_eq!(retried.structure_policy_reference, Some(policy));
    }

    #[test]
    fn reservation_identity_is_idempotent_and_survives_settings_restart() {
        let mut settings = Settings::default();
        let first = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            "decision-a",
            Some("profile-a".into()),
            None,
            None,
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap();
        let persisted = serde_json::to_value(&settings).unwrap();
        let mut restarted: Settings = serde_json::from_value(persisted).unwrap();
        let retried = canonical_lifecycle_identity_for_reservation(
            &mut restarted,
            "decision-a",
            Some("profile-a".into()),
            None,
            None,
            None,
            None,
            false,
            None,
            None,
        )
        .unwrap();
        let next = canonical_lifecycle_identity_for_reservation(
            &mut restarted,
            "decision-b",
            None,
            None,
            None,
            None,
            None,
            true,
            None,
            None,
        )
        .unwrap();
        assert_eq!(first, retried);
        assert_ne!(first.opportunity_id, next.opportunity_id);
        assert_ne!(first.episode_id, next.episode_id);
        assert_eq!(restarted.canonical_lifecycle_sequence, 2);
    }

    #[test]
    fn distinct_reservations_in_one_worker_episode_keep_distinct_trade_ids() {
        let mut settings = Settings::default();
        let source_episode = "strategy:v1:episode:sha256:v1:stable-thesis".to_owned();
        let first = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            "decision-a",
            Some("profile-a".into()),
            None,
            None,
            None,
            None,
            false,
            None,
            Some(source_episode.clone()),
        )
        .unwrap();
        let second = canonical_lifecycle_identity_for_reservation(
            &mut settings,
            "decision-b",
            Some("profile-a".into()),
            None,
            None,
            None,
            None,
            false,
            None,
            Some(source_episode.clone()),
        )
        .unwrap();

        assert_eq!(first.episode_id, source_episode);
        assert_eq!(second.episode_id, first.episode_id);
        assert_ne!(first.opportunity_id, second.opportunity_id);
        assert_ne!(first.trade_id, second.trade_id);
    }

    #[test]
    fn canonical_profile_hash_is_versioned_deterministic_and_requires_full_profile() {
        let kind = Strategy::LiveMomentum;
        let parameters = kind
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let first =
            canonical_profile_hash_v1("BTC-USDT", kind.as_str(), "profile-1", &parameters).unwrap();
        let second =
            canonical_profile_hash_v1("BTC-USDT", kind.as_str(), "profile-1", &parameters).unwrap();
        assert_eq!(first, second);
        assert!(first.starts_with("sha256:v1:"));
        let mut incomplete = parameters.clone();
        incomplete.pop_first();
        assert_eq!(
            canonical_profile_hash_v1("BTC-USDT", kind.as_str(), "profile-1", &incomplete),
            None
        );
        let mut invalid = parameters;
        let key = invalid.keys().next().unwrap().clone();
        invalid.insert(key, f64::NAN);
        assert_eq!(
            canonical_profile_hash_v1("BTC-USDT", kind.as_str(), "profile-1", &invalid),
            None
        );
    }

    #[test]
    fn legacy_settings_keep_absent_lifecycle_links_unattributed() {
        let settings: Settings = serde_json::from_value(serde_json::json!({
            "enabled": true, "orders": []
        }))
        .unwrap();
        assert!(settings.canonical_lifecycle_links.is_empty());
        assert_eq!(settings.canonical_lifecycle_sequence, 0);
    }
}

#[cfg(test)]
mod paper_account_epoch_reset_tests {
    use super::*;

    #[test]
    fn new_epoch_clears_operational_learning_but_preserves_strategy_configuration() {
        let mut settings = Settings::default();
        let strategy_config = settings.strategies.clone();
        settings.enabled = true;
        settings.entries_paused = false;
        settings.used_notional_today = 125.0;
        settings.realized_pnl = 24.0;
        settings.paper_learning_exploration_until_ms = 99;
        settings.risk_limited_sizing = true;
        settings
            .contextual_stop_loss_percents
            .insert("BTC-USDT".into(), 0.02);
        settings.learned_context_stats.insert(
            "old-context".into(),
            strategy::ContextLearningStat {
                samples: 1,
                positive: 1,
                realized_pnl: 24.0,
                updated_at_ms: 5,
            },
        );
        settings.learned_context_thresholds.insert(
            "old-context".into(),
            strategy::ContextThresholds {
                strength_floor: 0.5,
                exploration_score_floor: 0.5,
                learning_samples: 1,
                positive_rate: Some(1.0),
                scout_outcome_samples: 1,
                scout_outcome_positive_rate: Some(1.0),
                scout_outcome_realized_pnl: 24.0,
            },
        );
        settings.learned_execution_stats.insert(
            "old-context".into(),
            strategy::ExecutionLearningStat {
                samples: 1,
                filled_samples: 1,
                fill_rate_total: 1.0,
                cost_notional: 0.0,
                all_in_cost_notional_bps: 0.0,
                updated_at_ms: 5,
            },
        );
        settings
            .strategy_parameter_overrides
            .insert("BTC-USDT".into(), 1.25);
        settings
            .exploratory_event_reservations
            .insert("old-event".into(), 5);
        settings
            .daily_strategy_signal_cursors
            .insert("BTC-USDT".into(), 9);
        settings.learning.insert(
            "old-strategy".into(),
            LearningStats {
                samples: 1,
                positive: 1,
                realized_pnl: 24.0,
                ..LearningStats::default()
            },
        );

        let epoch = paper_account_epoch::PaperAccountEpoch {
            epoch_id: "reset-test-epoch".into(),
            started_at_ms: 1_800_000_000_000,
            initial_balance_usd: 10_000.0,
            previous_epoch_id: Some("legacy".into()),
        };
        settings.start_new_paper_account_epoch(&epoch);

        assert_eq!(settings.paper_account_epoch_id, "reset-test-epoch");
        assert_eq!(
            settings.paper_account_epoch_started_at_ms,
            epoch.started_at_ms
        );
        assert_eq!(settings.strategies, strategy_config);
        assert!(settings.enabled);
        assert!(settings.entries_paused);
        assert_eq!(settings.used_notional_today, 0.0);
        assert_eq!(settings.realized_pnl, 0.0);
        assert_eq!(settings.paper_learning_exploration_until_ms, 0);
        assert!(!settings.risk_limited_sizing);
        assert!(settings.contextual_stop_loss_percents.is_empty());
        assert!(settings.learned_context_stats.is_empty());
        assert!(settings.learned_context_thresholds.is_empty());
        assert!(settings.learned_execution_stats.is_empty());
        assert_eq!(
            settings.strategy_parameter_overrides.get("BTC-USDT"),
            Some(&1.25)
        );
        assert!(settings.orders.is_empty());
        assert!(settings.positions.is_empty());
        assert!(settings.strategy_positions.is_empty());
        assert!(settings.exploratory_event_reservations.is_empty());
        assert!(settings.daily_strategy_signal_cursors.is_empty());
        assert!(settings.learning.is_empty());
    }
}

#[cfg(test)]
mod strategy_settings_migration_tests {
    use super::*;

    fn simulate_javascript_json_number_round_trip(value: &serde_json::Value) -> serde_json::Value {
        match value {
            serde_json::Value::Number(number) if number.is_f64() => {
                let Some(number) = number.as_f64() else {
                    return value.clone();
                };
                const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
                if number.is_finite() && number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER {
                    serde_json::json!(number as i64)
                } else {
                    serde_json::json!(number)
                }
            }
            serde_json::Value::Array(values) => serde_json::Value::Array(
                values
                    .iter()
                    .map(simulate_javascript_json_number_round_trip)
                    .collect(),
            ),
            serde_json::Value::Object(values) => serde_json::Value::Object(
                values
                    .iter()
                    .map(|(key, value)| {
                        (
                            key.clone(),
                            simulate_javascript_json_number_round_trip(value),
                        )
                    })
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    #[test]
    fn first_active_portfolio_migration_covers_catalogue_once_and_fails_closed_for_qepr() {
        let mut settings = Settings::default();
        assert!(initialize_active_portfolio_revision(&mut settings, 123).unwrap());
        let revision = settings.active_portfolio_revision.as_ref().unwrap();
        assert_eq!(revision.revision, 1);
        assert_eq!(revision.entries.len(), 44);
        assert_eq!(settings.portfolio_revision_history.len(), 1);
        assert!(!settings.learning_portfolio_promotion_enabled);
        let revision_id = revision.revision_id.clone();
        for entry in revision
            .entries
            .values()
            .filter(|entry| entry.strategy_id.starts_with("QEPR"))
        {
            assert_ne!(entry.status, strategy::PortfolioEntryStatus::Enabled);
        }
        assert!(!initialize_active_portfolio_revision(&mut settings, 456).unwrap());
        assert_eq!(
            settings
                .active_portfolio_revision
                .as_ref()
                .unwrap()
                .revision_id,
            revision_id
        );
    }

    #[test]
    fn activation_is_validated_before_mutation_and_keeps_immutable_history() {
        let mut settings = Settings::default();
        initialize_active_portfolio_revision(&mut settings, 123).unwrap();
        let previous = settings.active_portfolio_revision.as_ref().unwrap().clone();
        let mut invalid = previous.clone();
        invalid.entries.remove(Strategy::Donchian20Btc200.as_str());
        assert!(activate_validated_portfolio_revision(
            &mut settings,
            invalid,
            456,
            "manual_activation",
        )
        .is_err());
        assert_eq!(settings.active_portfolio_revision.as_ref(), Some(&previous));
        assert_eq!(settings.portfolio_revision_history.len(), 1);

        let mut transport_round_tripped = previous.clone();
        for entry in transport_round_tripped.entries.values_mut() {
            entry.parameters = simulate_javascript_json_number_round_trip(&entry.parameters);
        }
        let de001_hash = previous.entries["DE001"].configuration_hash.clone();
        let serialized = serde_json::to_value(&transport_round_tripped).unwrap();
        transport_round_tripped = serde_json::from_value(serialized).unwrap();
        assert_eq!(
            transport_round_tripped.entries["DE001"].configuration_hash,
            de001_hash
        );
        let first_id = activate_validated_portfolio_revision(
            &mut settings,
            transport_round_tripped.clone(),
            456,
            "manual_activation",
        )
        .unwrap();

        let active = settings.active_portfolio_revision.as_ref().unwrap();
        assert_eq!(active.revision, previous.revision + 1);
        assert_eq!(active.revision_id, first_id);
        assert_eq!(
            settings.portfolio_revision_history[&previous.revision_id],
            previous
        );
        assert_eq!(active.entries, transport_round_tripped.entries);
        assert!(!settings.learning_portfolio_promotion_enabled);

        let target = settings.portfolio_revision_history[&previous.revision_id].clone();
        let rollback_id = activate_validated_portfolio_revision(
            &mut settings,
            target.clone(),
            789,
            &format!("manual_rollback:{}", target.revision_id),
        )
        .unwrap();
        let rolled_back = settings.active_portfolio_revision.as_ref().unwrap();
        assert_eq!(rolled_back.revision, 3);
        assert_eq!(rolled_back.revision_id, rollback_id);
        assert_ne!(rolled_back.revision_id, target.revision_id);
        assert_eq!(rolled_back.entries, target.entries);
        assert_eq!(
            settings.portfolio_revision_history[&target.revision_id],
            target
        );
    }

    #[test]
    fn active_portfolio_runtime_readiness_requires_explicit_long_only_for_bidirectional_insight() {
        let mut settings = Settings::default();
        initialize_active_portfolio_revision(&mut settings, 123).unwrap();
        let mut proposed = settings.active_portfolio_revision.clone().unwrap();
        let supported = proposed
            .entries
            .get_mut(Strategy::LiveMomentum.as_str())
            .unwrap();
        supported.status = strategy::PortfolioEntryStatus::Enabled;
        supported.execution_mode = strategy::PortfolioExecutionMode::Paper;
        supported.execution_destination = Some("paper_exchange".into());
        assert!(
            validate_portfolio_runtime_readiness(&settings, &proposed, 456)
                .unwrap_err()
                .contains("requires the explicit paper_long_only portfolio mode")
        );

        proposed
            .entries
            .get_mut(Strategy::LiveMomentum.as_str())
            .unwrap()
            .execution_mode = strategy::PortfolioExecutionMode::PaperLongOnly;
        validate_portfolio_runtime_readiness(&settings, &proposed, 456)
            .expect("explicit long-only mode keeps the existing authenticated spot execution path");

        let mut daily = settings.active_portfolio_revision.clone().unwrap();
        let daily_strategy = daily
            .entries
            .get_mut(Strategy::Donchian20Btc200.as_str())
            .unwrap();
        daily_strategy.status = strategy::PortfolioEntryStatus::Enabled;
        daily_strategy.execution_mode = strategy::PortfolioExecutionMode::Paper;
        daily_strategy.execution_destination = Some("paper_exchange".into());
        validate_portfolio_runtime_readiness(&settings, &daily, 456)
            .expect("Insights daily-worker signal has a strict spot execution contract");

        let mut unsupported = settings.active_portfolio_revision.clone().unwrap();
        let dated_carry = unsupported
            .entries
            .get_mut(Strategy::DatedCarry.as_str())
            .unwrap();
        dated_carry.status = strategy::PortfolioEntryStatus::Enabled;
        dated_carry.execution_mode = strategy::PortfolioExecutionMode::Paper;
        dated_carry.execution_destination = Some("paper_exchange".into());
        assert!(
            validate_portfolio_runtime_readiness(&settings, &unsupported, 456)
                .unwrap_err()
                .contains("dated carry requires its separate futures execution contract")
        );
    }

    #[test]
    fn portfolio_activation_rejects_short_qepr_without_authenticated_derivative_capability() {
        let mut settings = Settings::default();
        initialize_active_portfolio_revision(&mut settings, 123).unwrap();
        let mut proposed = settings.active_portfolio_revision.clone().unwrap();
        let short = proposed.entries.get_mut("MR012").unwrap();
        short.status = strategy::PortfolioEntryStatus::Enabled;
        short.execution_mode = strategy::PortfolioExecutionMode::Paper;
        short.execution_destination = Some("paper_exchange".into());

        let error = validate_portfolio_runtime_readiness(&settings, &proposed, 456)
            .expect_err("spot-only runtime must fail closed for short entries");
        assert!(error.contains("authenticated derivative/short Paper Exchange capability"));
    }

    #[test]
    fn missing_learning_queue_telemetry_fields_migrate_to_defaults() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value
            .as_object_mut()
            .unwrap()
            .remove("learning_feedback_stats");
        value
            .as_object_mut()
            .unwrap()
            .remove("profile_registration_enqueued_at_ms");
        value.as_object_mut().unwrap().remove("closed_trade_audit");
        value["closed_trade_returns_percent"] = serde_json::json!([-0.5]);
        value["closed_trade_timestamps_ms"] = serde_json::json!([123]);
        let settings: Settings = serde_json::from_value(value).unwrap();
        assert!(settings.learning_feedback_stats.is_empty());
        assert!(settings.profile_registration_enqueued_at_ms.is_empty());
        assert!(settings.closed_trade_audit.is_empty());
        assert_eq!(settings.closed_trade_returns_percent, vec![-0.5]);
        assert_eq!(settings.closed_trade_timestamps_ms, vec![123]);
    }

    #[test]
    fn expands_removed_live_insights_setting_into_component_strategies() {
        let mut value = serde_json::to_value(Settings::default()).unwrap();
        value["strategies"] = serde_json::json!(["live-insights"]);
        let settings: Settings = serde_json::from_value(value).unwrap();
        assert_eq!(
            settings.strategies,
            vec![
                Strategy::LiveMomentum,
                Strategy::LiveTradeFlow,
                Strategy::LiveOrderBook,
                Strategy::LiveVwapDislocation,
                Strategy::LiveAbsorptionPressure,
                Strategy::LiveRangeMeanReversion,
            ]
        );
    }
}

#[cfg(test)]
mod entry_decision_revision_tests {
    use super::*;

    #[test]
    fn decision_revision_is_process_local_and_advances_for_plan_input_changes() {
        let mut settings = Settings::default();
        let initial_revision = settings.entry_decision_revision();
        let decision = EntryDecisionContext::from_settings(&settings, initial_revision);

        // Pending-order mutations are persisted separately and are
        // authoritatively rechecked under the reservation lock.
        settings.orders.push(
            serde_json::from_value(serde_json::json!({
                "timestamp": 10,
                "symbol": "BTC-USDT",
                "side": "buy",
                "order_type": "Ioc",
                "purpose": "signal",
                "strategy": "live-momentum",
                "quantity": 1.0,
                "filled_quantity": 0.0,
                "status": "accepted",
                "realized_pnl": 0.0
            }))
            .unwrap(),
        );
        assert_eq!(settings.entry_decision_revision(), initial_revision);
        assert_eq!(decision.settings_revision(), initial_revision);

        settings.risk_appetite = 75.0;
        let updated_revision = settings.advance_entry_decision_revision();
        assert!(updated_revision > initial_revision);
        assert_ne!(decision.settings_revision(), updated_revision);

        let serialized = serde_json::to_value(&settings).unwrap();
        assert!(serialized.get("entry_decision_revision").is_none());
        let restored: Settings = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.entry_decision_revision(), 0);
    }

    #[test]
    fn entry_pause_round_trips_and_legacy_settings_use_the_configured_default() {
        let mut settings = Settings::default();
        settings.entries_paused = true;
        let encoded = serde_json::to_value(&settings).unwrap();
        assert_eq!(encoded["entries_paused"], true);
        let restored: Settings = serde_json::from_value(encoded).unwrap();
        assert!(restored.entries_paused);

        let legacy: Settings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(legacy.entries_paused, default_entries_paused());
    }

    #[test]
    fn exploratory_fee_history_ignores_reservations_but_tracks_completed_order_mix() {
        let now_ms = 1_800_000_000_000_u64;
        let mut settings = Settings::default();
        for index in 0..5 {
            let order_type = if index == 4 { "Ioc" } else { "PostOnlyLimit" };
            settings.orders.push(
                serde_json::from_value(serde_json::json!({
                    "timestamp": now_ms - index,
                    "symbol": "BTC-USDT",
                    "side": "sell",
                    "order_type": order_type,
                    "purpose": "take-profit",
                    "exploratory": true,
                    "strategy": "live-momentum",
                    "decision_id": format!("fee-history-{index}"),
                    "quantity": 1.0,
                    "filled_quantity": 1.0,
                    "average_price": 100.0,
                    "status": "filled",
                    "realized_pnl": 0.0
                }))
                .unwrap(),
            );
        }
        let mixed_rate = settings
            .recent_exploratory_exit_fee_rate("BTC-USDT", "live-momentum", now_ms)
            .unwrap();
        let expected_mixed_rate =
            (4.0 * configured_maker_fee_rate() + configured_taker_fee_rate()) / 5.0;
        assert_eq!(mixed_rate.1, 5);
        assert!(
            (mixed_rate.0 - expected_mixed_rate).abs() < 1e-15,
            "expected mixed fee rate {expected_mixed_rate}, got {}",
            mixed_rate.0
        );

        settings.orders.push(
            serde_json::from_value(serde_json::json!({
                "timestamp": now_ms,
                "symbol": "BTC-USDT",
                "side": "buy",
                "order_type": "Ioc",
                "purpose": "signal",
                "exploratory": true,
                "strategy": "live-momentum",
                "decision_id": "reservation-only",
                "quantity": 1.0,
                "filled_quantity": 0.0,
                "status": "submitting",
                "realized_pnl": 0.0
            }))
            .unwrap(),
        );
        assert_eq!(
            settings.recent_exploratory_exit_fee_rate("BTC-USDT", "live-momentum", now_ms),
            Some(mixed_rate),
            "a reservation-only signal order cannot invalidate historical fee evidence"
        );

        settings.orders[4].order_type = "PostOnlyLimit".into();
        assert_eq!(
            settings.recent_exploratory_exit_fee_rate("BTC-USDT", "live-momentum", now_ms),
            Some((configured_maker_fee_rate(), 5)),
            "a completed history change that alters the fee mix must invalidate the captured scalar"
        );
    }

    #[tokio::test]
    async fn decision_inputs_and_revision_are_observed_under_the_same_mutex_guard() {
        let settings = Arc::new(tokio::sync::Mutex::new(Settings::default()));
        let writer_settings = Arc::clone(&settings);
        tokio::spawn(async move {
            let mut guard = writer_settings.lock().await;
            guard.risk_appetite = 80.0;
            guard.advance_entry_decision_revision();
        })
        .await
        .unwrap();

        let guard = settings.lock().await;
        let decision = EntryDecisionContext::from_settings(&guard, guard.entry_decision_revision());
        assert_eq!(decision.risk_appetite, 80.0);
        assert_eq!(
            decision.settings_revision(),
            guard.entry_decision_revision()
        );
    }
}
