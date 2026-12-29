// Keep daily-strategy pauses, while clearing legacy strategy-wide zeros for
// live strategies. Their risk now belongs to the entry's local context.
fn preserve_paused_strategy_multipliers(
    previous: &BTreeMap<String, f64>,
    mut incoming: BTreeMap<String, f64>,
) -> BTreeMap<String, f64> {
    for (strategy, multiplier) in &mut incoming {
        if Strategy::from_name(strategy).is_some_and(|kind| kind.is_live_insight()) {
            *multiplier = 1.0;
        }
    }
    for (strategy, multiplier) in previous {
        if Strategy::from_name(strategy).is_some_and(|kind| kind.is_live_insight()) {
            incoming.insert(strategy.clone(), 1.0);
            continue;
        }
        if multiplier.is_finite()
            && *multiplier <= 0.0
            && !incoming
                .get(strategy)
                .is_some_and(|value| value.is_finite() && *value > 0.0)
        {
            incoming.insert(strategy.clone(), 0.0);
        }
    }
    incoming
}

fn should_apply_learned_profile_snapshot(
    previous: Option<&strategy::StrategyProfile>,
    incoming: &strategy::StrategyProfile,
) -> bool {
    if incoming.version == 0 || !profile_identity_and_parameters_are_valid(incoming) {
        return false;
    }
    previous.is_none_or(|previous| {
        if incoming.version > previous.version {
            true
        } else if incoming.version < previous.version {
            false
        } else {
            // A version is immutable and cannot be reused for a different
            // profile. At the same version only repair a corrupted local
            // projection when its original identity is unchanged.
            previous.profile_id == incoming.profile_id
                && !profile_identity_and_parameters_are_valid(previous)
        }
    })
}

fn profile_identity_and_parameters_are_valid(profile: &strategy::StrategyProfile) -> bool {
    let Some(kind) = Strategy::from_name(&profile.strategy) else {
        return false;
    };
    let specs = kind.parameter_specs();
    profile.parameters.len() == specs.len()
        && specs.iter().all(|spec| {
            profile
                .parameters
                .get(&spec.key.as_str().to_owned())
                .is_some_and(|value| {
                    value.is_finite()
                        && spec.step > 0.0
                        && spec.step.is_finite()
                        && *value >= spec.min
                        && *value <= spec.max
                        && (((*value - spec.min) / spec.step).round()
                            - (*value - spec.min) / spec.step)
                            .abs()
                            <= 1e-6
                })
        })
        && strategy::profile_id(&profile.symbol, &profile.strategy, &profile.parameters)
            == profile.profile_id
}

fn validate_persisted_learned_profiles(settings: &mut Settings) {
    settings.learned_profiles.retain(|key, profile| {
        profile.version > 0
            && key == &format!("{}:{}", profile.symbol, profile.strategy)
            && strategy::is_autotrader_symbol_allowed(&profile.symbol)
            && profile_identity_and_parameters_are_valid(profile)
    });
}

fn sync_registered_profile_ids(settings: &mut Settings, incoming: BTreeSet<String>) -> bool {
    if settings.registered_profile_ids == incoming {
        return false;
    }
    settings.registered_profile_ids = incoming;
    true
}

async fn apply_learning_snapshot(
    state: &AutoTraderState,
    snapshot: strategy::LearnedProfileSnapshot,
) {
    apply_learning_snapshot_inner(
        state,
        snapshot,
        false,
        strategy::learning_observation_only_enabled(),
    )
    .await;
}

#[cfg(test)]
pub(crate) async fn apply_test_only_synthetic_walk_forward_snapshot(
    state: &AutoTraderState,
    mut snapshot: strategy::LearnedProfileSnapshot,
    capability: &str,
) -> bool {
    const CAPABILITY: &str = "TEST_ONLY_SYNTHETIC_WALK_FORWARD_MECHANISM_V1";
    if capability != CAPABILITY {
        return false;
    }
    let has_marker = snapshot.walk_forward_evidence.values().any(|evidence| {
        evidence
            .validation_lineage
            .as_ref()
            .and_then(|lineage| lineage.source_certificate_id.as_deref())
            .is_some_and(|id| id.starts_with("test-only-synthetic-walk-forward:"))
    });
    if !has_marker {
        return false;
    }
    // Exercise the production ingestion and qualification gates in memory;
    // never persist or serialize this synthetic capability path.
    apply_learning_snapshot_inner(
        state,
        snapshot,
        true,
        strategy::learning_observation_only_enabled(),
    )
    .await;
    state
        .settings
        .lock()
        .await
        .test_only_synthetic_walk_forward_token = Some(CAPABILITY.into());
    true
}

async fn apply_learning_snapshot_inner(
    state: &AutoTraderState,
    mut snapshot: strategy::LearnedProfileSnapshot,
    test_only_synthetic_walk_forward: bool,
    observation_only: bool,
) {
    let controls = state.settings.lock().await;
    if !controls.learning_enabled
        || controls.learning_observation_only
        || controls.promotion_approval_mode != "automatic"
    {
        return;
    }
    drop(controls);
    // Observation-only is an adoption boundary, not an evidence-ingestion
    // boundary: Learning continues persisting and analyzing snapshots, while
    // AutoTrader retains its last durable active policy set unchanged.
    if observation_only {
        return;
    }
    const MAX_EXIT_POLICY_ASSESSMENTS: usize = 512;
    let exit_protection_policies =
        apply_exit_protection_policies(snapshot.exit_protection_policies, current_time_ms());
    let structure_policies =
        apply_structure_policies(snapshot.structure_policies, current_time_ms());
    snapshot.exit_policy_assessments.retain(|assessment| {
        strategy::is_autotrader_symbol_allowed(&assessment.symbol)
            && Strategy::from_name(&assessment.strategy).is_some()
    });
    let exit_policy_assessments = snapshot
        .exit_policy_assessments
        .into_iter()
        .take(MAX_EXIT_POLICY_ASSESSMENTS)
        .map(|assessment| {
            (
                format!("{}:{}", assessment.symbol, assessment.strategy),
                assessment,
            )
        })
        .collect::<BTreeMap<_, _>>();
    snapshot
        .profiles
        .retain(|profile| strategy::is_autotrader_symbol_allowed(&profile.symbol));
    snapshot
        .scout_parameter_variants
        .retain(|variant| strategy::is_autotrader_symbol_allowed(&variant.symbol));
    let allowed_profile_ids = snapshot.registered_profile_ids.clone();
    snapshot.walk_forward_evidence.retain(|key, _| {
        key.split('|').next().is_some_and(|identity| {
            strategy::is_autotrader_symbol_allowed(identity)
                || allowed_profile_ids.contains(identity)
        })
    });
    if !test_only_synthetic_walk_forward {
        snapshot.walk_forward_evidence.retain(|_, evidence| {
            !evidence
                .validation_lineage
                .as_ref()
                .and_then(|lineage| lineage.source_certificate_id.as_deref())
                .is_some_and(|id| id.starts_with("test-only-synthetic-walk-forward:"))
        });
    }
    snapshot.recent_profile_context_returns.retain(|key, _| {
        key.split('|')
            .next()
            .is_some_and(|profile_id| allowed_profile_ids.contains(profile_id))
    });
    let mut settings = state.settings.lock().await;
    let mut changed = false;
    let mut decision_inputs_changed = false;
    changed |= sync_registered_profile_ids(&mut settings, snapshot.registered_profile_ids);
    if settings.learned_scout_parameter_variants != snapshot.scout_parameter_variants {
        settings.learned_scout_parameter_variants = snapshot.scout_parameter_variants;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_exit_protection_policies != exit_protection_policies {
        settings.learned_exit_protection_policies = exit_protection_policies;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_structure_policies != structure_policies {
        settings.learned_structure_policies = structure_policies;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_exit_policy_assessments != exit_policy_assessments {
        settings.learned_exit_policy_assessments = exit_policy_assessments;
        changed = true;
    }
    for profile in snapshot.profiles {
        let key = format!("{}:{}", profile.symbol, profile.strategy);
        if queue_snapshot_profile_registration(&mut settings, &profile) {
            changed = true;
        }
        if should_apply_learned_profile_snapshot(settings.learned_profiles.get(&key), &profile) {
            settings.learned_profiles.insert(key, profile);
            changed = true;
            decision_inputs_changed = true;
        }
    }
    let multipliers = preserve_paused_strategy_multipliers(
        &settings.learned_strategy_size_multipliers,
        snapshot.strategy_size_multipliers,
    );
    if settings.learned_strategy_size_multipliers != multipliers {
        settings.learned_strategy_size_multipliers = multipliers;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.recent_profile_context_returns != snapshot.recent_profile_context_returns {
        settings.recent_profile_context_returns = snapshot.recent_profile_context_returns;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.contextual_stop_loss_percents != snapshot.contextual_stop_loss_percents {
        settings.contextual_stop_loss_percents = snapshot.contextual_stop_loss_percents;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_context_stats != snapshot.context_learning {
        settings.learned_context_stats = snapshot.context_learning;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_context_thresholds != snapshot.context_thresholds {
        settings.learned_context_thresholds = snapshot.context_thresholds;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_walk_forward_evidence != snapshot.walk_forward_evidence {
        settings.learned_walk_forward_evidence = snapshot.walk_forward_evidence;
        changed = true;
        decision_inputs_changed = true;
    }
    if settings.learned_execution_stats != snapshot.execution_learning {
        settings.learned_execution_stats = snapshot.execution_learning;
        changed = true;
        decision_inputs_changed = true;
    }
    if decision_inputs_changed {
        settings.advance_entry_decision_revision();
    }
    // Publish both decision and persistence generations while the mutated
    // Settings value is still locked. Otherwise a reservation could observe
    // new Learning inputs with the pre-update generation and submit a stale
    // prepared plan in the interval before this request.
    if changed && !test_only_synthetic_walk_forward {
        if let Err(error) = request_settings_persist(state) {
            crate::service_log!(
                "WARN",
                "Could not persist pushed Learning snapshot: {}",
                error.1
            );
        }
    }
    drop(settings);
    if changed && !test_only_synthetic_walk_forward {
        notify_live_profile_updates(state);
    }
}

fn queue_snapshot_profile_registration(
    settings: &mut Settings,
    profile: &strategy::StrategyProfile,
) -> bool {
    let Some(kind) = Strategy::from_name(&profile.strategy) else {
        return false;
    };
    if kind.is_legacy_composite()
        || strategy::profile_id(&profile.symbol, &profile.strategy, &profile.parameters)
            != profile.profile_id
        || settings
            .registered_profile_ids
            .contains(&profile.profile_id)
        || settings
            .profile_registration_outbox
            .iter()
            .any(|registration| registration.profile.profile_id == profile.profile_id)
    {
        return false;
    }
    let specs = kind
        .parameter_specs()
        .into_iter()
        .filter(|spec| profile.parameters.contains_key(spec.key.as_str()))
        .map(|spec| strategy::ParameterSpec {
            key: spec.key.as_str().to_owned(),
            label: spec.label.to_owned(),
            default: spec.default,
            min: spec.min,
            max: spec.max,
            step: spec.step,
            unit: spec.unit.to_owned(),
            learning_direction: spec.learning_direction,
        })
        .collect();
    settings
        .profile_registration_outbox
        .push(strategy::StrategyProfileRegistration {
            profile: profile.clone(),
            specs,
        });
    settings
        .profile_registration_enqueued_at_ms
        .insert(profile.profile_id.clone(), current_time_ms());
    true
}

fn next_profile_registration_for_feedback(
    registrations: &[strategy::StrategyProfileRegistration],
    feedback: Option<&FeedbackEvent>,
) -> Option<strategy::StrategyProfileRegistration> {
    match feedback {
        None => registrations.first().cloned(),
        Some(
            FeedbackEvent::TradeOutcome { profile_id, .. }
            | FeedbackEvent::ScoutOutcome { profile_id, .. },
        ) => registrations
            .iter()
            .find(|registration| &registration.profile.profile_id == profile_id)
            .cloned(),
    }
}

fn next_feedback_event(feedback: &[FeedbackEvent]) -> Option<&FeedbackEvent> {
    feedback.first()
}

const FEEDBACK_OUTBOX_CAPACITY: usize = 10_000;

#[cfg(test)]
mod strategy_pause_snapshot_tests {
    use super::*;

    #[test]
    fn live_strategy_zeros_are_cleared_from_learning_snapshots() {
        let prior = BTreeMap::from([
            ("live-momentum".to_owned(), 0.0),
            ("live-trade-flow".to_owned(), 0.8),
        ]);
        let incoming = BTreeMap::from([
            ("live-momentum".to_owned(), 1.0),
            ("live-trade-flow".to_owned(), 1.2),
        ]);
        let merged = preserve_paused_strategy_multipliers(&prior, incoming.clone());
        assert_eq!(merged["live-momentum"], 1.0);
        assert_eq!(merged["live-trade-flow"], 1.0);
        assert_eq!(
            preserve_paused_strategy_multipliers(&prior, BTreeMap::new())["live-momentum"],
            1.0
        );
        assert_eq!(
            preserve_paused_strategy_multipliers(&merged, BTreeMap::new())["live-momentum"],
            1.0
        );
        assert_eq!(
            preserve_paused_strategy_multipliers(&BTreeMap::new(), incoming)["live-momentum"],
            1.0
        );
    }

    #[test]
    fn changed_profile_identity_cannot_bypass_monotonic_version_validation() {
        let kind = Strategy::from_name("live-order-book").expect("known strategy");
        let profile = |version, take_profit| {
            let mut parameters = kind
                .parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>();
            *parameters
                .get_mut("take_profit_percent")
                .expect("strategy has take profit") = take_profit;
            strategy::StrategyProfile {
                profile_id: strategy::profile_id("LINK-USDT", kind.as_str(), &parameters),
                version,
                symbol: "LINK-USDT".into(),
                strategy: kind.as_str().into(),
                parameters,
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            }
        };
        let previous = profile(1_299, 0.8);
        let stale_new_identity = profile(1_298, 0.9);
        assert_ne!(previous.profile_id, stale_new_identity.profile_id);
        assert!(profile_identity_and_parameters_are_valid(&previous));
        assert!(profile_identity_and_parameters_are_valid(
            &stale_new_identity
        ));
        assert!(!should_apply_learned_profile_snapshot(
            Some(&previous),
            &stale_new_identity,
        ));
        assert!(!should_apply_learned_profile_snapshot(
            Some(&previous),
            &profile(0, 0.9),
        ));
        assert!(!should_apply_learned_profile_snapshot(
            None,
            &profile(0, 0.9),
        ));
        assert!(!should_apply_learned_profile_snapshot(
            Some(&previous),
            &previous,
        ));
        let mut malformed = profile(1_300, 0.9);
        *malformed
            .parameters
            .get_mut("take_profit_percent")
            .expect("strategy has take profit") = 0.911;
        assert!(!should_apply_learned_profile_snapshot(
            Some(&previous),
            &malformed,
        ));
        assert!(should_apply_learned_profile_snapshot(
            Some(&previous),
            &profile(1_300, 0.9),
        ));
        assert!(should_apply_learned_profile_snapshot(
            None,
            &profile(1, 0.9),
        ));
    }

    #[test]
    fn same_version_snapshot_repairs_only_invalid_stored_identity() {
        let kind = Strategy::from_name("live-trade-flow").expect("known strategy");
        let parameters = || {
            kind.parameter_specs()
                .into_iter()
                .map(|spec| (spec.key.as_str().to_owned(), spec.default))
                .collect::<BTreeMap<_, _>>()
        };
        let make_profile = |parameters: BTreeMap<String, f64>| strategy::StrategyProfile {
            profile_id: strategy::profile_id("LTC-USDT", kind.as_str(), &parameters),
            version: 1,
            symbol: "LTC-USDT".into(),
            strategy: kind.as_str().into(),
            parameters,
            learning_samples: 11,
            positive_samples: 8,
            realized_pnl: 0.0,
        };

        let incoming = make_profile(parameters());
        let mut malformed_parameters = incoming.parameters.clone();
        malformed_parameters.insert("minimum_signal_strength".into(), 0.34994512934331845);
        let stored = strategy::StrategyProfile {
            // Same identity/version, but the stored parameter map is off-grid
            // and therefore cannot be the profile represented by this ID.
            parameters: malformed_parameters,
            ..incoming.clone()
        };
        assert!(profile_identity_and_parameters_are_valid(&incoming));
        assert!(!profile_identity_and_parameters_are_valid(&stored));
        assert!(should_apply_learned_profile_snapshot(
            Some(&stored),
            &incoming
        ));

        let mut conflicting_parameters = incoming.parameters.clone();
        let signal_strength = conflicting_parameters
            .get_mut("minimum_signal_strength")
            .expect("parameter in strategy catalog");
        *signal_strength = 0.35;
        let conflicting = make_profile(conflicting_parameters);
        assert!(profile_identity_and_parameters_are_valid(&incoming));
        assert!(profile_identity_and_parameters_are_valid(&conflicting));
        assert_ne!(incoming.profile_id, conflicting.profile_id);
        assert!(!should_apply_learned_profile_snapshot(
            Some(&incoming),
            &conflicting
        ));
    }

    #[test]
    fn registered_profile_snapshot_drops_active_profiles_without_variant_registration() {
        let mut settings = Settings::default();
        settings
            .registered_profile_ids
            .extend(["registered".into(), "stale-active-only".into()]);
        assert!(sync_registered_profile_ids(
            &mut settings,
            BTreeSet::from(["registered".into(), "newly-registered".into()]),
        ));
        assert_eq!(
            settings.registered_profile_ids,
            BTreeSet::from(["registered".into(), "newly-registered".into()]),
        );
        assert!(!sync_registered_profile_ids(
            &mut settings,
            BTreeSet::from(["registered".into(), "newly-registered".into()]),
        ));
    }

    #[test]
    fn unregistered_active_learning_profile_is_queued_before_it_can_collect_scout_evidence() {
        let strategy = Strategy::LiveMomentum;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = strategy::StrategyProfile {
            profile_id: strategy::profile_id("LINK-USDT", strategy.as_str(), &parameters),
            version: 0,
            symbol: "LINK-USDT".into(),
            strategy: strategy.as_str().into(),
            parameters,
            learning_samples: 0,
            positive_samples: 0,
            realized_pnl: 0.0,
        };
        let mut settings = Settings::default();
        assert!(queue_snapshot_profile_registration(&mut settings, &profile));
        assert_eq!(settings.profile_registration_outbox.len(), 1);
        assert_eq!(
            settings.profile_registration_outbox[0].profile.profile_id,
            profile.profile_id
        );
        assert!(
            !settings
                .registered_profile_ids
                .contains(&profile.profile_id)
        );
        assert!(!queue_snapshot_profile_registration(
            &mut settings,
            &profile
        ));
        assert_eq!(settings.profile_registration_outbox.len(), 1);
    }

    #[test]
    fn feedback_is_not_blocked_by_unrelated_profile_registrations() {
        let registration = |id: &str| strategy::StrategyProfileRegistration {
            profile: strategy::StrategyProfile {
                profile_id: id.into(),
                version: 0,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::new(),
                learning_samples: 0,
                positive_samples: 0,
                realized_pnl: 0.0,
            },
            specs: vec![],
        };
        let registrations = vec![registration("unrelated"), registration("needed")];
        let event = FeedbackEvent::TradeOutcome {
            event_id: "trade".into(),
            schema_version: None,
            trade_id: None,
            opportunity_id: None,
            episode_id: None,
            profile_hash: None,
            profile_version: Some(4),
            execution_mode: None,
            entry_policy: None,
            source: None,
            entry_profile_id: None,
            observed_at_ms: 1,
            learning_context: None,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "needed".into(),
            parameters: BTreeMap::new(),
            specs: vec![],
            scout: false,
            realized_pnl_usd: -1.0,
            net_return_percent: -0.1,
            threshold_observations: vec![],
            replay_context: None,
        };
        assert_eq!(
            next_profile_registration_for_feedback(&registrations, Some(&event))
                .unwrap()
                .profile
                .profile_id,
            "needed"
        );
        assert!(
            next_profile_registration_for_feedback(&registrations[..1], Some(&event)).is_none()
        );
        assert_eq!(
            next_profile_registration_for_feedback(&registrations, None)
                .unwrap()
                .profile
                .profile_id,
            "unrelated"
        );
    }

    #[test]
    fn queue_lifecycle_stats_count_attempts_acknowledgements_rejections_and_drops() {
        let mut stats = LearningFeedbackQueueStats::default();
        stats.attempts = 3;
        apply_feedback_delivery_stats(&mut stats, FeedbackDeliveryResult::Acknowledged, 10);
        apply_feedback_delivery_stats(
            &mut stats,
            FeedbackDeliveryResult::Rejected {
                status: 422,
                reason: "invalid sample".into(),
            },
            20,
        );
        apply_feedback_delivery_stats(
            &mut stats,
            FeedbackDeliveryResult::TransientError {
                reason: "timeout".into(),
            },
            30,
        );
        apply_feedback_terminal_drop_stats(
            &mut stats,
            "evicted oldest",
            FeedbackTerminalDropKind::EvictedOldest,
            40,
        );
        assert_eq!(stats.acknowledged, 1);
        assert_eq!(stats.rejected, 1);
        assert_eq!(stats.transient_errors, 1);
        assert_eq!(stats.terminal_drops, 1);
        assert_eq!(stats.evicted_oldest, 1);
        assert_eq!(stats.latest_reason.as_deref(), Some("evicted oldest"));
        assert_eq!(stats.latest_reason_at_ms, Some(40));

        let mut permanent = LearningFeedbackQueueStats::default();
        apply_feedback_terminal_drop_stats(
            &mut permanent,
            "permanent HTTP 422 rejection",
            FeedbackTerminalDropKind::PermanentRejection,
            50,
        );
        assert_eq!(permanent.terminal_drops, 1);
        assert_eq!(permanent.permanent_rejections, 1);
        assert_eq!(permanent.outcome_capacity_rejections, 0);
    }

    #[test]
    fn permanent_feedback_rejections_are_skipped_without_losing_trade_outcomes() {
        assert!(is_permanent_learning_rejection(400));
        assert!(is_permanent_learning_rejection(413));
        assert!(is_permanent_learning_rejection(422));
        assert!(!is_permanent_learning_rejection(429));
        assert!(!is_permanent_learning_rejection(503));

        let mut feedback = vec![
            FeedbackEvent::ScoutOutcome {
                event_id: "bad-scout".into(),
                observed_at_ms: 1,
                source_insight_event_id: None,
                learning_context: None,
                market_regime: None,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                source_profile_id: None,
                source_profile_version: None,
                horizon_seconds: None,
                profile_id: "profile".into(),
                parameters: BTreeMap::new(),
                baseline_parameters: BTreeMap::new(),
                comparison: strategy::ScoutComparisonMetadata::Independent,
                specs: vec![],
                net_return_percent: 0.0,
                structure_attribution: None,
                structure_observation: None,
                structure_observation_disposition: None,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                executable_arm_evidence: None,
            },
            FeedbackEvent::TradeOutcome {
                event_id: "trade-outcome".into(),
                schema_version: None,
                trade_id: None,
                opportunity_id: None,
                episode_id: None,
                profile_hash: None,
                profile_version: None,
                execution_mode: None,
                entry_policy: None,
                source: None,
                entry_profile_id: None,
                observed_at_ms: 2,
                learning_context: None,
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                profile_id: "profile".into(),
                parameters: BTreeMap::new(),
                specs: vec![],
                scout: false,
                realized_pnl_usd: 1.0,
                net_return_percent: 0.1,
                threshold_observations: vec![],
                replay_context: None,
            },
        ];

        feedback.swap(0, 1);
        assert_eq!(feedback_event_id(&feedback[0]), "trade-outcome");
        assert!(rotate_feedback_event_to_back(
            &mut feedback,
            "trade-outcome"
        ));
        assert_eq!(feedback_event_id(&feedback[0]), "bad-scout");
        assert_eq!(feedback_event_id(&feedback[1]), "trade-outcome");
    }

    #[test]
    fn feedback_diagnostic_checkpoints_are_limited_to_one_per_minute() {
        let start = std::time::Instant::now();
        let mut last_requested = None;
        assert!(feedback_stats_checkpoint_is_due(&mut last_requested, start));
        assert!(!feedback_stats_checkpoint_is_due(
            &mut last_requested,
            start + Duration::from_secs(59)
        ));
        assert!(feedback_stats_checkpoint_is_due(
            &mut last_requested,
            start + Duration::from_secs(60)
        ));
    }

    #[tokio::test]
    async fn canonical_feedback_is_committed_once_before_first_delivery() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "auto-trader-durable-feedback-{}-{nonce}.sqlite",
            std::process::id(),
        ));
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        let event = FeedbackEvent::TradeOutcome {
            event_id: "trade:durable-before-send".into(),
            schema_version: Some(1),
            trade_id: Some("trade-v1".into()),
            opportunity_id: Some("opportunity-v1".into()),
            episode_id: Some("episode-v1".into()),
            profile_hash: None,
            profile_version: Some(4),
            execution_mode: Some("paper".into()),
            entry_policy: Some("strict".into()),
            source: Some("auto_trader_entry_reservation".into()),
            observed_at_ms: 2,
            learning_context: None,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "derived-profile".into(),
            entry_profile_id: Some("entry-profile".into()),
            parameters: BTreeMap::new(),
            specs: vec![],
            scout: false,
            realized_pnl_usd: 1.0,
            net_return_percent: 1.0,
            threshold_observations: vec![],
            replay_context: None,
        };
        state.settings.lock().await.feedback_outbox.push(event);

        assert!(
            ensure_feedback_event_durable(&state, "trade:durable-before-send")
                .await
                .unwrap()
        );
        assert!(
            !ensure_feedback_event_durable(&state, "trade:durable-before-send")
                .await
                .unwrap()
        );
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert!(
            feedback_event_ids_after_committed_startup_snapshot(&restored, true)
                .contains("trade:durable-before-send")
        );
        assert!(feedback_event_ids_after_committed_startup_snapshot(&restored, false).is_empty());
        let Some(FeedbackEvent::TradeOutcome {
            trade_id,
            opportunity_id,
            episode_id,
            profile_version,
            entry_profile_id,
            ..
        }) = restored.feedback_outbox.first()
        else {
            panic!("canonical feedback was not committed before delivery")
        };
        assert_eq!(trade_id.as_deref(), Some("trade-v1"));
        assert_eq!(opportunity_id.as_deref(), Some("opportunity-v1"));
        assert_eq!(episode_id.as_deref(), Some("episode-v1"));
        assert_eq!(*profile_version, Some(4));
        assert_eq!(entry_profile_id.as_deref(), Some("entry-profile"));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}

fn rotate_feedback_event_to_back(feedback: &mut Vec<FeedbackEvent>, event_id: &str) -> bool {
    let Some(index) = feedback
        .iter()
        .position(|event| feedback_event_id(event) == event_id)
    else {
        return false;
    };
    if index + 1 < feedback.len() {
        let event = feedback.remove(index);
        feedback.push(event);
    }
    true
}

#[cfg(test)]
fn scout_feedback_parameter_keys(
    strategy: Strategy,
    parameter_key: Option<&str>,
) -> BTreeSet<String> {
    match parameter_key {
        Some(key) if key.starts_with("combo:") => parse_scout_combination(key, strategy)
            .map(|parameters| parameters.into_keys().collect())
            .unwrap_or_default(),
        Some(key)
            if strategy
                .parameter_specs()
                .iter()
                .any(|spec| spec.key.as_str() == key) =>
        {
            BTreeSet::from([key.to_owned()])
        }
        _ => BTreeSet::new(),
    }
}

fn start_learning_feedback_worker(state: &AutoTraderState) {
    let learning_url = std::env::var("LEARNING_RSOCKET_URL").ok();
    if learning_url.is_none() {
        return;
    }

    let publisher_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_millis(500));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut service_lane = 0u8;
        loop {
            ticker.tick().await;
            let lane = service_lane;
            service_lane = (service_lane + 1) % 4;
            if !publisher_state.settings.lock().await.learning_enabled {
                continue;
            }
            if lane == 0 {
                let registration = {
                    let settings = publisher_state.settings.lock().await;
                    next_profile_registration_for_feedback(
                        &settings.profile_registration_outbox,
                        None,
                    )
                };
                if let Some(registration) = registration {
                    let delivery = deliver_learning_payload(
                        &publisher_state,
                        "profile_registration",
                        "/profiles",
                        serde_json::to_value(&registration).unwrap_or(serde_json::Value::Null),
                    )
                    .await;
                    if delivery == FeedbackDeliveryOutcome::Acknowledged {
                        let profile_id = registration.profile.profile_id;
                        let mut settings = publisher_state.settings.lock().await;
                        settings
                            .profile_registration_outbox
                            .retain(|pending| pending.profile.profile_id != profile_id);
                        settings
                            .profile_registration_enqueued_at_ms
                            .remove(&profile_id);
                        settings.registered_profile_ids.insert(profile_id);
                        drop(settings);
                        if let Err(error) = request_settings_persist(&publisher_state) {
                            crate::service_log!(
                                "WARN",
                                "Could not persist profile-registration acknowledgement: {}",
                                error.1
                            );
                        }
                    } else if matches!(delivery, FeedbackDeliveryOutcome::PermanentRejection { .. })
                    {
                        let mut settings = publisher_state.settings.lock().await;
                        if let Some(index) =
                            settings
                                .profile_registration_outbox
                                .iter()
                                .position(|pending| {
                                    pending.profile.profile_id == registration.profile.profile_id
                                })
                        {
                            if index + 1 < settings.profile_registration_outbox.len() {
                                let rejected = settings.profile_registration_outbox.remove(index);
                                settings.profile_registration_outbox.push(rejected);
                                drop(settings);
                                let _ = request_settings_persist(&publisher_state);
                            }
                        }
                    }
                }
            }
            if lane == 1 {
                let event = {
                    let settings = publisher_state.settings.lock().await;
                    next_feedback_event(&settings.feedback_outbox).cloned()
                };
                if let Some(event) = event {
                    let event_id = feedback_event_id(&event).to_owned();
                    if let Err(error) =
                        ensure_feedback_event_durable(&publisher_state, &event_id).await
                    {
                        crate::service_log!(
                            "WARN",
                            "Could not durably persist Learning feedback before delivery: {}",
                            error.1
                        );
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                    let class = match &event {
                        FeedbackEvent::ScoutOutcome { .. } => "scout_outcome",
                        FeedbackEvent::TradeOutcome { .. } => "trade_outcome",
                    };
                    match deliver_learning_payload(
                        &publisher_state,
                        class,
                        "/feedback",
                        serde_json::to_value(&event).unwrap_or(serde_json::Value::Null),
                    )
                    .await
                    {
                        FeedbackDeliveryOutcome::Acknowledged => {
                            let mut settings = publisher_state.settings.lock().await;
                            settings
                                .feedback_outbox
                                .retain(|pending| feedback_event_id(pending) != event_id);
                            drop(settings);
                            if let Err(error) = request_settings_persist(&publisher_state) {
                                crate::service_log!(
                                    "WARN",
                                    "Could not persist Scout/trade feedback acknowledgement: {}",
                                    error.1
                                );
                            }
                            publisher_state
                                .durable_feedback_event_ids
                                .lock()
                                .await
                                .remove(&event_id);
                        }
                        FeedbackDeliveryOutcome::PermanentRejection { status, reason } => {
                            let mut settings = publisher_state.settings.lock().await;
                            rotate_feedback_event_to_back(&mut settings.feedback_outbox, &event_id);
                            drop(settings);
                            request_feedback_stats_persist_if_due(&publisher_state);
                        }
                        FeedbackDeliveryOutcome::Retained => {
                            // A transient 5xx/queue-full response must not pin
                            // this event at the head of its lane forever.
                            // Rotate it so later independent candidates get a
                            // delivery attempt when Learning capacity returns.
                            let event_id = feedback_event_id(&event).to_owned();
                            let mut settings = publisher_state.settings.lock().await;
                            let rotated = rotate_feedback_event_to_back(
                                &mut settings.feedback_outbox,
                                &event_id,
                            );
                            drop(settings);
                            if rotated {
                                request_feedback_stats_persist_if_due(&publisher_state);
                            }
                        }
                    }
                }
            }
            if lane == 2 {
                let execution_event = publisher_state
                    .settings
                    .lock()
                    .await
                    .execution_feedback_outbox
                    .first()
                    .cloned();
                if let Some(mut event) = execution_event {
                    if event.horizon_status
                        == Some(strategy::ExecutionOutcomeHorizonStatus::Pending)
                    {
                        let horizon_observed_at_ms = current_time_ms();
                        match resolve_execution_outcome_horizon(&mut event, horizon_observed_at_ms)
                            .await
                        {
                            Ok(true) => {
                                event.observed_at_ms = horizon_observed_at_ms;
                                if let Err(error) =
                                    persist_resolved_execution_outcome(&publisher_state, &event)
                                        .await
                                {
                                    crate::service_log!(
                                        "WARN",
                                        "Could not commit execution horizon before delivery: {}",
                                        error.1
                                    );
                                    continue;
                                }
                            }
                            Ok(false) => {
                                if let Err(error) = rotate_execution_outcome_durably(
                                    &publisher_state,
                                    &event.event_id,
                                )
                                .await
                                {
                                    crate::service_log!(
                                        "WARN",
                                        "Could not rotate pending execution horizon: {}",
                                        error.1
                                    );
                                }
                                continue;
                            }
                            Err(error) => {
                                crate::service_log!(
                                    "WARN",
                                    "Could not resolve Paper Exchange execution outcome horizon: {error:#}"
                                );
                                if let Err(rotate_error) = rotate_execution_outcome_durably(
                                    &publisher_state,
                                    &event.event_id,
                                )
                                .await
                                {
                                    crate::service_log!(
                                        "WARN",
                                        "Could not rotate temporarily unresolved execution outcome: {}",
                                        rotate_error.1
                                    );
                                }
                                continue;
                            }
                        }
                    }
                    let prior_after_cost_status = event.after_cost_status;
                    update_execution_after_cost_status(&mut event);
                    if event.after_cost_status != prior_after_cost_status {
                        if let Err(error) =
                            persist_resolved_execution_outcome(&publisher_state, &event).await
                        {
                            crate::service_log!(
                                "WARN",
                                "Could not commit execution after-cost coverage before delivery: {}",
                                error.1
                            );
                            continue;
                        }
                    }
                    match deliver_learning_payload(
                        &publisher_state,
                        "execution_outcome",
                        "/execution-outcomes",
                        serde_json::to_value(&event).unwrap_or(serde_json::Value::Null),
                    )
                    .await
                    {
                        FeedbackDeliveryOutcome::Acknowledged => {
                            let event_id = event.event_id.clone();
                            let mut settings = publisher_state.settings.lock().await;
                            settings
                                .execution_feedback_outbox
                                .retain(|pending| pending.event_id != event_id);
                            drop(settings);
                            if let Err(error) = request_settings_persist(&publisher_state) {
                                crate::service_log!(
                                    "WARN",
                                    "Could not persist execution-learning acknowledgement: {}",
                                    error.1
                                );
                            }
                        }
                        FeedbackDeliveryOutcome::PermanentRejection { .. } => {
                            let event_id = event.event_id.clone();
                            let mut settings = publisher_state.settings.lock().await;
                            if let Some(index) = settings
                                .execution_feedback_outbox
                                .iter()
                                .position(|pending| pending.event_id == event_id)
                            {
                                if index + 1 < settings.execution_feedback_outbox.len() {
                                    let rejected = settings.execution_feedback_outbox.remove(index);
                                    settings.execution_feedback_outbox.push(rejected);
                                }
                            }
                            drop(settings);
                            let _ = request_settings_persist(&publisher_state);
                        }
                        FeedbackDeliveryOutcome::Retained => {
                            if let Err(error) =
                                rotate_execution_outcome_durably(&publisher_state, &event.event_id)
                                    .await
                            {
                                crate::service_log!(
                                    "WARN",
                                    "Could not rotate retained execution outcome: {}",
                                    error.1
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

const EXECUTION_OUTCOME_HORIZON_MS: u64 = 5_000;
const EXECUTION_MARK_SAMPLE_INTERVAL_MS: u64 = 4_000;
const EXECUTION_MARK_MAX_GAP_MS: u64 = 8_000;
const EXECUTION_MARK_RETENTION_MS: u64 = 30 * 60 * 1_000;

fn rotate_execution_outcome_to_back(
    outbox: &mut Vec<strategy::ExecutionOutcomeEvent>,
    event_id: &str,
) -> bool {
    let Some(index) = outbox.iter().position(|event| event.event_id == event_id) else {
        return false;
    };
    if index + 1 >= outbox.len() {
        return false;
    }
    let pending = outbox.remove(index);
    outbox.push(pending);
    true
}

async fn rotate_execution_outcome_durably(
    state: &AutoTraderState,
    event_id: &str,
) -> Result<(), (StatusCode, String)> {
    let mut settings = state.settings.lock().await;
    let rotated =
        rotate_execution_outcome_to_back(&mut settings.execution_feedback_outbox, event_id);
    drop(settings);
    if rotated {
        request_settings_persist(state)?;
        persist_settings_snapshot_durable(state).await?;
    }
    Ok(())
}

async fn persist_resolved_execution_outcome(
    state: &AutoTraderState,
    event: &strategy::ExecutionOutcomeEvent,
) -> Result<(), (StatusCode, String)> {
    let mut settings = state.settings.lock().await;
    let Some(pending) = settings
        .execution_feedback_outbox
        .iter_mut()
        .find(|pending| pending.event_id == event.event_id)
    else {
        return Err((StatusCode::CONFLICT, "execution outcome left outbox".into()));
    };
    *pending = event.clone();
    drop(settings);
    request_settings_persist(state)?;
    persist_settings_snapshot_durable(state).await
}

fn execution_market_mark_valid(mark: &strategy::ExecutionMarketMark) -> bool {
    mark.source_system == "paper_exchange.market_data_cache"
        && !mark.symbol.trim().is_empty()
        && mark.symbol.len() <= 64
        && mark
            .symbol
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && mark.quote_timestamp_ms > 0
        && mark.bid.is_finite()
        && mark.bid > 0.0
        && mark.ask.is_finite()
        && mark.ask >= mark.bid
        && !mark.source_epoch.trim().is_empty()
        && mark.source_epoch.len() <= 256
        && mark.source_cursor > 0
        && !mark.source_record_id.trim().is_empty()
        && mark.source_record_id.len() <= 512
        && mark.source_record_id
            == format!(
                "paper-book:v1:{}:{}:{}",
                mark.source_epoch, mark.symbol, mark.source_cursor
            )
}

fn update_execution_after_cost_status(event: &mut strategy::ExecutionOutcomeEvent) {
    event.after_cost_status = Some(match event.horizon_status {
        Some(strategy::ExecutionOutcomeHorizonStatus::Pending) | None => {
            strategy::ExecutionAfterCostStatus::Pending
        }
        Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable) => {
            strategy::ExecutionAfterCostStatus::UnknownHorizon
        }
        Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
            if event.fee_data_complete != Some(true) =>
        {
            strategy::ExecutionAfterCostStatus::UnknownFeeEvidence
        }
        Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
            if event.cost_data_complete != Some(true) =>
        {
            strategy::ExecutionAfterCostStatus::UnknownCostEvidence
        }
        Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
            if event.filled && event.filled_quantity.is_some_and(|quantity| quantity > 0.0) =>
        {
            strategy::ExecutionAfterCostStatus::Complete
        }
        Some(strategy::ExecutionOutcomeHorizonStatus::Complete) => {
            strategy::ExecutionAfterCostStatus::UnknownOutcomeMetric
        }
    });
}

fn execution_outcome_mark_from_value(
    value: &serde_json::Value,
    symbol: &str,
) -> Option<strategy::ExecutionMarketMark> {
    let mark = strategy::ExecutionMarketMark {
        symbol: value["symbol"].as_str()?.to_owned(),
        quote_timestamp_ms: value["quote_timestamp_ms"].as_u64()?,
        bid: value["bid"].as_f64()?,
        ask: value["ask"].as_f64()?,
        source_system: "paper_exchange.market_data_cache".to_owned(),
        source_epoch: value["source_epoch"].as_str()?.to_owned(),
        source_cursor: value["source_cursor"].as_u64()?,
        source_record_id: value["source_record_id"].as_str()?.to_owned(),
    };
    (mark.symbol == symbol && execution_market_mark_valid(&mark)).then_some(mark)
}

#[derive(Debug, PartialEq)]
enum ExecutionHorizonResolution {
    Pending,
    Complete(strategy::ExecutionMarketMark),
    Unavailable,
}

/// Resolve a bounded, ordered page set without network or persistence effects.
/// Rows are kept in source order so cursor/time disorder is treated as a gap.
fn resolve_execution_horizon_pages(
    decision: &strategy::ExecutionMarketMark,
    horizon_ms: u64,
    now_ms: u64,
    pages: &[serde_json::Value],
) -> ExecutionHorizonResolution {
    if !execution_market_mark_valid(decision) || horizon_ms != EXECUTION_OUTCOME_HORIZON_MS {
        return ExecutionHorizonResolution::Unavailable;
    }
    let target_ms = decision.quote_timestamp_ms.saturating_add(horizon_ms);
    if now_ms < target_ms {
        return ExecutionHorizonResolution::Pending;
    }
    if now_ms.saturating_sub(decision.quote_timestamp_ms) > EXECUTION_MARK_RETENTION_MS {
        return ExecutionHorizonResolution::Unavailable;
    }

    let mut previous_timestamp = decision.quote_timestamp_ms;
    let mut previous_cursor = decision.source_cursor;
    for page in pages {
        let Some(evidence) = page["evidence"].as_array() else {
            return ExecutionHorizonResolution::Unavailable;
        };
        for value in evidence {
            let Some(timestamp) = value["quote_timestamp_ms"].as_u64() else {
                return ExecutionHorizonResolution::Unavailable;
            };
            if timestamp <= decision.quote_timestamp_ms {
                continue;
            }
            let Some(mark) = execution_outcome_mark_from_value(value, &decision.symbol) else {
                return ExecutionHorizonResolution::Unavailable;
            };
            if mark.source_epoch != decision.source_epoch
                || mark.source_cursor <= previous_cursor
                || mark.quote_timestamp_ms <= previous_timestamp
                || mark.quote_timestamp_ms.saturating_sub(previous_timestamp)
                    > EXECUTION_MARK_MAX_GAP_MS
            {
                return ExecutionHorizonResolution::Unavailable;
            }
            previous_timestamp = mark.quote_timestamp_ms;
            previous_cursor = mark.source_cursor;
            if mark.quote_timestamp_ms >= target_ms {
                let latest_allowed_ms = target_ms.saturating_add(EXECUTION_MARK_SAMPLE_INTERVAL_MS);
                return if mark.quote_timestamp_ms <= latest_allowed_ms {
                    ExecutionHorizonResolution::Complete(mark)
                } else {
                    ExecutionHorizonResolution::Unavailable
                };
            }
        }
    }
    if now_ms > target_ms.saturating_add(EXECUTION_MARK_MAX_GAP_MS) {
        ExecutionHorizonResolution::Unavailable
    } else {
        ExecutionHorizonResolution::Pending
    }
}

/// Resolve only a real Paper Exchange mark after the declared horizon. Pending
/// events remain durable in AutoTrader's existing outbox until complete or late.
async fn resolve_execution_outcome_horizon(
    event: &mut strategy::ExecutionOutcomeEvent,
    now_ms: u64,
) -> anyhow::Result<bool> {
    if event.horizon_status != Some(strategy::ExecutionOutcomeHorizonStatus::Pending) {
        return Ok(true);
    }
    let Some(decision) = event.decision_mark.as_ref() else {
        event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
        return Ok(true);
    };
    if event.horizon_ms != Some(EXECUTION_OUTCOME_HORIZON_MS)
        || !execution_market_mark_valid(decision)
    {
        event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
        return Ok(true);
    }
    let target_ms = decision
        .quote_timestamp_ms
        .saturating_add(EXECUTION_OUTCOME_HORIZON_MS);
    if now_ms < target_ms {
        return Ok(false);
    }
    if now_ms.saturating_sub(decision.quote_timestamp_ms) > EXECUTION_MARK_RETENTION_MS {
        event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
        return Ok(true);
    }
    let mut after_cursor = 0i64;
    let mut pages = Vec::new();
    let mut all_pages_read = false;
    for _ in 0..4 {
        let path = format!(
            "/internal/market-mark-evidence?symbol={}&after_cursor={after_cursor}&limit=500",
            decision.symbol
        );
        let page = crate::service_rpc::execution_get(&path).await?;
        if page["contract_version"].as_u64() != Some(1)
            || page["sample_interval_ms"].as_u64() != Some(EXECUTION_MARK_SAMPLE_INTERVAL_MS)
            || page["retention_ms"].as_u64() != Some(EXECUTION_MARK_RETENTION_MS)
        {
            event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
            return Ok(true);
        }
        page["evidence"].as_array().ok_or_else(|| {
            anyhow::anyhow!("Paper Exchange market-mark page omitted evidence rows")
        })?;
        pages.push(page.clone());
        if page["has_more"].as_bool() != Some(true) {
            all_pages_read = true;
            break;
        }
        let Some(next_cursor) = page["next_cursor"]
            .as_i64()
            .filter(|cursor| *cursor > after_cursor)
        else {
            event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
            return Ok(true);
        };
        after_cursor = next_cursor;
    }
    if !all_pages_read {
        event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
        return Ok(true);
    }
    match resolve_execution_horizon_pages(
        decision,
        event.horizon_ms.unwrap_or_default(),
        now_ms,
        &pages,
    ) {
        ExecutionHorizonResolution::Complete(mark) => {
            event.outcome_mark = Some(mark);
            event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Complete);
            Ok(true)
        }
        ExecutionHorizonResolution::Unavailable => {
            event.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Unavailable);
            Ok(true)
        }
        ExecutionHorizonResolution::Pending => Ok(false),
    }
}

fn live_worker_entry_evidence_is_valid(report: &strategy::LiveStrategyDecisionReport) -> bool {
    if !report.strategy.is_live_insight()
        || report.signal.symbol != report.symbol
        || report.signal.strategy.as_deref() != Some(report.strategy.as_str())
        || report.event_identity_version != strategy::LIVE_STRATEGY_EVENT_ID_VERSION
        || report.episode_id.trim().is_empty()
    {
        return false;
    }
    let Some(metadata) = report
        .signal
        .strategy_decision
        .as_ref()
        .and_then(serde_json::Value::as_object)
    else {
        return false;
    };
    let text = |key: &str| metadata.get(key).and_then(serde_json::Value::as_str);
    let Some(parameters) = metadata
        .get("strategy_parameters")
        .cloned()
        .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
    else {
        return false;
    };
    let profile_symbol = text("learning_profile_symbol").unwrap_or(&report.symbol);
    let configured_profile_id =
        strategy::profile_id(profile_symbol, report.strategy.as_str(), &parameters);
    if text("live_worker_event_id") != Some(report.event_id.as_str())
        || text("live_worker_strategy") != Some(report.strategy.as_str())
        || text("live_worker_symbol") != Some(report.symbol.as_str())
        || text("live_worker_direction") != Some(report.signal.direction.as_str())
        || text("live_worker_episode_id") != Some(report.episode_id.as_str())
        || metadata
            .get("live_worker_event_identity_version")
            .and_then(serde_json::Value::as_u64)
            != Some(report.event_identity_version as u64)
        || metadata
            .get("live_worker_event_time_ms")
            .and_then(serde_json::Value::as_u64)
            != Some(report.event_time_ms)
        || metadata
            .get("learning_profile_version")
            .and_then(serde_json::Value::as_u64)
            != Some(report.profile_version)
        || text("learning_profile_id") != Some(report.profile_id.as_str())
        || profile_symbol != report.symbol
        || configured_profile_id != report.profile_id
        || report.parameter_hash != configured_profile_id
        || strategy::LiveStrategyEventIdentity::from_source_event_id(
            text("live_worker_source_event_id").unwrap_or_default(),
        )
        .event_id
            != report.event_id
    {
        return false;
    }
    let Some(source_event_id) = text("live_worker_source_event_id") else {
        return false;
    };
    let Some(digest) = source_event_id.strip_prefix("insights-event:v1:sha256:") else {
        return false;
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        || strategy::LiveStrategyEventIdentity::from_source_event_id(source_event_id).event_id
            != report.event_id
    {
        return false;
    }

    let input = strategy::StrategySignal::entry(&report.signal, &parameters);
    if !matches!(
        strategy::evaluate(report.strategy, &input),
        Ok(strategy::StrategyDecision::Enter)
    ) {
        return false;
    }
    let measurements = report.strategy.entry_rejection_gate_measurements(&input);
    if measurements.is_empty()
        || measurements
            .iter()
            .any(|measurement| measurement.status != "passed")
    {
        return false;
    }
    let Some(gates) = metadata
        .get("canonical_gate_evaluations")
        .and_then(serde_json::Value::as_array)
    else {
        return false;
    };
    let gate_matches = |gate: &serde_json::Value| {
        gate.get("decisionId").and_then(serde_json::Value::as_str) == Some(report.event_id.as_str())
            && gate.get("attemptId").and_then(serde_json::Value::as_str)
                == Some(report.event_id.as_str())
            && gate.get("strategyId").and_then(serde_json::Value::as_str)
                == Some(report.strategy.as_str())
            && gate
                .get("configurationVersion")
                .and_then(serde_json::Value::as_u64)
                == Some(report.profile_version)
            && gate
                .get("configurationHash")
                .and_then(serde_json::Value::as_str)
                == Some(report.parameter_hash.as_str())
            && gate
                .get("eventTimestampMs")
                .and_then(serde_json::Value::as_u64)
                == Some(report.event_time_ms)
    };
    let evaluator_gate_id = format!("strategy_evaluator:{}", report.strategy.as_str());
    let evaluator_passed = gates.iter().any(|gate| {
        gate_matches(gate)
            && gate.get("gateId").and_then(serde_json::Value::as_str)
                == Some(evaluator_gate_id.as_str())
            && gate.get("outcome").and_then(serde_json::Value::as_str) == Some("passed")
            && gate
                .get("observedValue")
                .and_then(serde_json::Value::as_str)
                == Some("enter")
    });
    evaluator_passed
        && measurements.iter().all(|measurement| {
            let gate_id = format!(
                "strategy_predicate:{}:{}",
                report.strategy.as_str(),
                measurement.gate_id
            );
            gates.iter().any(|gate| {
                gate_matches(gate)
                    && gate.get("gateId").and_then(serde_json::Value::as_str)
                        == Some(gate_id.as_str())
                    && gate.get("outcome").and_then(serde_json::Value::as_str) == Some("passed")
                    && gate
                        .get("observedValue")
                        .and_then(serde_json::Value::as_f64)
                        == measurement.observed
                    && gate
                        .get("threshold")
                        .and_then(|value| value.get("operator"))
                        .and_then(serde_json::Value::as_str)
                        == Some(measurement.operator.as_str())
                    && gate
                        .get("threshold")
                        .and_then(|value| value.get("value"))
                        .and_then(serde_json::Value::as_f64)
                        == Some(measurement.required)
            })
        })
}

async fn receive_strategy_decision(
    State(state): State<AutoTraderState>,
    Json(mut report): Json<strategy::LiveStrategyDecisionReport>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !strategy::is_autotrader_symbol_allowed(&report.symbol) {
        return Ok(StatusCode::NO_CONTENT);
    }
    let candidate_identity = report.candidate_configuration_identity().map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            "Invalid candidate configuration identity".into(),
        )
    })?;
    if let Some(identity) = candidate_identity.as_ref() {
        let settings = state.settings.lock().await;
        let registered = resolve_approved_candidate_configuration(&settings, identity).is_some()
            || resolve_loaded_candidate_configuration(&settings, identity).is_some();
        if !registered || !candidate_paper_parity_gate_enabled(&settings, identity) {
            return Err((
                StatusCode::CONFLICT,
                "Candidate identity is not active or explicitly paper/parity-gated for its exact hash".into(),
            ));
        }
    }
    if report.strategy == Strategy::DatedCarry {
        return receive_dated_carry_worker_report(state, report).await;
    }
    if report.contract_version != strategy::LIVE_EVALUATION_CONTRACT_VERSION
        || report.event_id.is_empty()
        || report.strategy.as_str() != report.signal.strategy.as_deref().unwrap_or_default()
        || report.symbol != report.signal.symbol
        || report.event_time_ms != report.signal.timestamp
        || report.parameter_hash != report.profile_id
        || report.signal.stale
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid strategy decision report".into(),
        ));
    }
    let now_ms = state.now_ms();
    if now_ms.saturating_sub(report.event_time_ms) > 10_000 || report.event_time_ms > now_ms + 5_000
    {
        return Err((StatusCode::CONFLICT, "Strategy decision is stale".into()));
    }
    let profile_symbol = report
        .signal
        .strategy_decision
        .as_ref()
        .and_then(|decision| {
            decision
                .get("learning_profile_symbol")
                .or_else(|| decision.get("scout_parameter_profile_symbol"))
        })
        .and_then(serde_json::Value::as_str)
        .unwrap_or(&report.signal.symbol)
        .to_owned();
    let enabled = {
        let settings = state.settings.lock().await;
        let signal_parameters = report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object)
            .map(|parameters| {
                parameters
                    .iter()
                    .filter_map(|(key, value)| value.as_f64().map(|value| (key.clone(), value)))
                    .collect::<BTreeMap<_, _>>()
            });
        let parameters_match = signal_parameters.as_ref().is_some_and(|parameters| {
            strategy::profile_id(&profile_symbol, report.strategy.as_str(), parameters)
                == report.profile_id
        });
        let version_match = if let Some(configured) = settings
            .active_live_strategy_profiles
            .get(report.strategy.as_str())
        {
            configured.iter().any(|profile| {
                profile.profile_id == report.profile_id
                    && profile.version == report.profile_version
                    && profile.profile_symbol == profile_symbol
            })
        } else {
            let profile = live_profile_for_symbol(&settings, &profile_symbol, report.strategy);
            profile.profile_id == report.profile_id && profile.version == report.profile_version
        };
        state.enabled.load(Ordering::Relaxed)
            && strategy_enabled_in_active_portfolio(&settings, report.strategy.as_str())
            && parameters_match
            && version_match
    };
    if !enabled {
        return Err((
            StatusCode::CONFLICT,
            "Strategy or profile is no longer enabled".into(),
        ));
    }
    if report.decision == strategy::LiveStrategyDecision::Enter
        && report.strategy.is_live_insight()
        && candidate_identity.is_some()
    {
        return Err((
            StatusCode::CONFLICT,
            "Candidate-identified decisions cannot receive strict-entry authorization".into(),
        ));
    }
    if report.decision == strategy::LiveStrategyDecision::Enter
        && report.strategy.is_live_insight()
        && !live_worker_entry_evidence_is_valid(&report)
    {
        return Err((
            StatusCode::CONFLICT,
            "Live strategy entry identity or predicate evidence is invalid".into(),
        ));
    }
    let event_key = (
        report.event_id.clone(),
        report.symbol.clone(),
        report.strategy.as_str().to_owned(),
        report.profile_id.clone(),
    );
    let mut selected = state.seen_worker_decision_events.lock().await;
    selected.retain(|_, timestamp| now_ms.saturating_sub(*timestamp) <= 60_000);
    if selected.contains_key(&event_key) {
        return Ok(StatusCode::ACCEPTED);
    }
    if selected.len() >= 8_192 {
        if let Some(oldest) = selected
            .iter()
            .min_by_key(|(_, timestamp)| *timestamp)
            .map(|(key, _)| key.clone())
        {
            selected.remove(&oldest);
        }
    }
    selected.insert(event_key, now_ms);
    drop(selected);
    let decision_key = (
        report.symbol.clone(),
        report.strategy.as_str().to_owned(),
        report.profile_id.clone(),
    );
    let signal_key = (report.symbol.clone(), report.strategy.as_str().to_owned());
    {
        let mut decisions = state.latest_worker_decisions.lock().await;
        decisions
            .retain(|_, previous| now_ms.saturating_sub(previous.event_time_ms) <= 10 * 60_000);
        if decisions.len() >= 512 && !decisions.contains_key(&decision_key) {
            if let Some(oldest) = decisions
                .iter()
                .min_by_key(|(_, report)| report.event_time_ms)
                .map(|(key, _)| key.clone())
            {
                decisions.remove(&oldest);
            }
        }
        decisions.insert(decision_key.clone(), report.clone());
    }
    {
        let mut diagnostics = state.latest_worker_diagnostics.lock().await;
        if diagnostics
            .get(&decision_key)
            .is_some_and(|diagnostic| diagnostic.event_time_ms <= report.event_time_ms)
        {
            diagnostics.remove(&decision_key);
        }
    }
    {
        let mut signals = state.latest_live_strategy_signals.lock().await;
        if signals.len() >= 512 && !signals.contains_key(&signal_key) {
            if let Some(oldest) = signals.keys().next().cloned() {
                signals.remove(&oldest);
            }
        }
        signals.insert(signal_key, vec![report.signal.clone()]);
    }
    if report.decision != strategy::LiveStrategyDecision::Enter {
        if report.decision == strategy::LiveStrategyDecision::Reject {
            let evaluated_reason = strategy_entry_rejection_reason(
                &report.signal,
                report.strategy,
                &signal_strategy_parameters(&report.signal),
            );
            let reason = report
                .reason
                .clone()
                .filter(|reason| {
                    !reason.contains("no rule explanation")
                        && !reason.contains("did not provide a rule explanation")
                        && !reason.contains("did not satisfy its entry rules")
                        && !reason.contains("the signal did not satisfy its entry rules")
                        && !reason.contains("entry conditions were not met")
                        && !reason.contains("Live strategy evaluator rejected the signal")
                })
                .unwrap_or(evaluated_reason);
            let audit_reason = reason.clone();
            let blocker = StrategyBlocker {
                strategy: report.strategy.as_str().to_owned(),
                symbol: report.symbol.clone(),
                reason: reason.clone(),
                timestamp_ms: report.event_time_ms,
            };
            {
                let mut blockers = state
                    .latest_strategy_blockers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if let Some(existing) = blockers.get_mut(&blocker.strategy) {
                    if existing.timestamp_ms < blocker.timestamp_ms {
                        *existing = blocker;
                    } else if existing.timestamp_ms == blocker.timestamp_ms {
                        let detail = format!("{} · {}", blocker.symbol, blocker.reason);
                        if !existing.reason.contains(&detail) {
                            existing.reason.push_str("; ");
                            existing.reason.push_str(&detail);
                        }
                        existing.symbol = "MULTIPLE".to_owned();
                    }
                } else {
                    blockers.insert(blocker.strategy.clone(), blocker);
                }
            }
            let diagnostic = strategy_rejection_entry_diagnostic(&report, &reason);
            let result = with_entry_diagnostic(skipped(&reason), diagnostic);
            record_cycle_gap_summary(&state, &Ok(result));
            let mut settings = state.settings.lock().await;
            if now_ms >= settings.last_decision_at {
                settings.last_decision = reason;
                settings.last_decision_at = now_ms;
            }
            let (stop_loss_percent, take_profit_percent) =
                (settings.stop_loss_percent, settings.take_profit_percent);
            drop(settings);
            let rejection_parameters = signal_strategy_parameters(&report.signal);
            let rejection_input =
                strategy::StrategySignal::entry(&report.signal, &rejection_parameters);
            let gate_measurements = report
                .strategy
                .entry_rejection_gate_measurements(&rejection_input);
            queue_strategy_rejection_audit_with_gate_measurements(
                &state,
                &report.signal,
                report.strategy.as_str(),
                &audit_reason,
                report.event_time_ms,
                stop_loss_percent,
                take_profit_percent,
                "live_worker",
                &gate_measurements,
            );
        }
        return Ok(StatusCode::ACCEPTED);
    }
    let Some(decision) = report
        .signal
        .strategy_decision
        .as_mut()
        .and_then(serde_json::Value::as_object_mut)
    else {
        return Err((
            StatusCode::BAD_REQUEST,
            "Live worker entry is missing strategy decision evidence".into(),
        ));
    };
    // This authorization is written only after the exact configured strategy
    // and active profile above have been validated against AutoTrader settings.
    // It is the production-entry certificate for an accepted live evaluator
    // pass; Learning/Scout walk-forward history remains an optional input.
    let Some(validated_parameters) = decision.get("strategy_parameters").cloned() else {
        return Err((
            StatusCode::CONFLICT,
            "Live worker entry is missing its validated parameter set".into(),
        ));
    };
    decision.insert(
        "autotrader_validated_entry_parameters".into(),
        validated_parameters,
    );
    decision.insert("live_worker_decision".into(), serde_json::json!("enter"));
    decision.insert(
        "live_worker_event_id".into(),
        serde_json::json!(report.event_id),
    );
    decision.insert(
        "live_worker_event_identity_version".into(),
        serde_json::json!(report.event_identity_version),
    );
    decision.insert(
        "live_worker_strategy".into(),
        serde_json::json!(report.strategy.as_str()),
    );
    decision.insert(
        "live_worker_profile_id".into(),
        serde_json::json!(report.profile_id),
    );
    decision.insert(
        "live_worker_profile_version".into(),
        serde_json::json!(report.profile_version),
    );
    decision.insert(
        "live_worker_parameter_hash".into(),
        serde_json::json!(report.parameter_hash),
    );
    decision.insert(
        "live_worker_symbol".into(),
        serde_json::json!(report.symbol),
    );
    decision.insert(
        "live_worker_direction".into(),
        serde_json::json!(report.signal.direction),
    );
    decision.insert(
        "live_worker_event_time_ms".into(),
        serde_json::json!(report.event_time_ms),
    );
    decision.insert(
        "autotrader_strict_entry_authorization_expires_at_ms".into(),
        serde_json::json!(report.event_time_ms.saturating_add(10_000)),
    );
    decision.insert(
        "autotrader_strict_entry_authorization_version".into(),
        serde_json::json!(1),
    );
    decision.insert(
        "strategy_walk_forward".into(),
        serde_json::to_value(report.walk_forward_evidence).unwrap_or(serde_json::Value::Null),
    );
    report.signal.strategy_candidate = true;
    let daily_strategy = is_independent_daily_strategy(report.strategy.as_str());
    let dashboard = Dashboard {
        best: vec![report.signal.clone()],
        markets: Arc::new(BTreeMap::new()),
        queued_at: None,
        queue_wait_ms: None,
    };
    if daily_strategy {
        let mut queue = state.pending_daily_signals.lock().await;
        queue_pending_signal_with_key(
            &mut queue,
            PendingSignalKind::Daily,
            format!("{}|{}", report.symbol, report.profile_id),
            report.symbol,
            dashboard,
            max_pending_live_signal_items(),
        );
        state.daily_signal_notify.notify_one();
    } else {
        let mut queue = state.pending_live_signals.lock().await;
        queue_pending_signal_with_key(
            &mut queue,
            PendingSignalKind::Live,
            format!("{}|{}", report.symbol, report.profile_id),
            report.symbol,
            dashboard,
            max_pending_live_signal_items(),
        );
        state.live_signal_notify.notify_one();
    }
    Ok(StatusCode::ACCEPTED)
}

async fn receive_strategy_worker_diagnostic(
    State(state): State<AutoTraderState>,
    Json(diagnostic): Json<strategy::LiveStrategyWorkerDiagnostic>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !diagnostic.strategy.is_live_insight()
        || !strategy::is_autotrader_symbol_allowed(&diagnostic.symbol)
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    if diagnostic.contract_version != strategy::LIVE_EVALUATION_CONTRACT_VERSION
        || diagnostic.event_id.is_empty()
        || diagnostic.reason.trim().is_empty()
        || diagnostic.reason.len() > 512
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid live worker diagnostic".into(),
        ));
    }
    let now_ms = state.now_ms();
    if now_ms.saturating_sub(diagnostic.event_time_ms) > 10_000
        || diagnostic.event_time_ms > now_ms + 5_000
    {
        return Err((
            StatusCode::CONFLICT,
            "Live worker diagnostic is stale".into(),
        ));
    }
    let (enabled, profile_is_known) = {
        let settings = state.settings.lock().await;
        let enabled = strategy_enabled_in_active_portfolio(&settings, diagnostic.strategy.as_str());
        let profile_is_known = diagnostic.profile_id.as_ref().is_none_or(|profile_id| {
            build_live_strategy_profile_set(
                &settings,
                state.enabled.load(Ordering::Relaxed),
                diagnostic.strategy,
            )
            .profiles
            .iter()
            .any(|profile| &profile.profile_id == profile_id)
        });
        (enabled, profile_is_known)
    };
    if !enabled {
        return Ok(StatusCode::NO_CONTENT);
    }
    if !profile_is_known {
        return Err((
            StatusCode::CONFLICT,
            "Live worker diagnostic profile is no longer enabled".into(),
        ));
    }

    let key = (
        diagnostic.symbol.clone(),
        diagnostic.strategy.as_str().to_owned(),
        diagnostic.profile_id.clone().unwrap_or_default(),
    );
    let mut diagnostics = state.latest_worker_diagnostics.lock().await;
    diagnostics.retain(|_, previous| now_ms.saturating_sub(previous.event_time_ms) <= 10 * 60_000);
    if state
        .latest_worker_decisions
        .lock()
        .await
        .get(&(key.0.clone(), key.1.clone(), key.2.clone()))
        .is_some_and(|report| report.event_time_ms >= diagnostic.event_time_ms)
    {
        return Ok(StatusCode::ACCEPTED);
    }
    if diagnostics.len() >= 512 && !diagnostics.contains_key(&key) {
        if let Some(oldest) = diagnostics
            .iter()
            .min_by_key(|(_, report)| report.event_time_ms)
            .map(|(key, _)| key.clone())
        {
            diagnostics.remove(&oldest);
        }
    }
    if diagnostics
        .get(&key)
        .is_none_or(|previous| previous.event_time_ms <= diagnostic.event_time_ms)
    {
        diagnostics.insert(key, diagnostic);
    }
    Ok(StatusCode::ACCEPTED)
}

async fn receive_dated_carry_worker_report(
    state: AutoTraderState,
    report: strategy::LiveStrategyDecisionReport,
) -> Result<StatusCode, (StatusCode, String)> {
    let now_ms = current_time_ms();
    if report.contract_version != strategy::LIVE_EVALUATION_CONTRACT_VERSION
        || report.event_id.is_empty()
        || now_ms.saturating_sub(report.event_time_ms) > 120_000
        || report.event_time_ms > now_ms + 5_000
    {
        return Err((
            StatusCode::CONFLICT,
            "Dated-carry worker result is stale or invalid".into(),
        ));
    }
    if let Some(scan) = report.dated_carry_scan {
        return receive_dated_carry_signal(
            State(state),
            Json(DatedCarrySignal::Scan {
                emitted_at_ms: scan.emitted_at_ms,
                candidates: scan.candidates,
                last_error: scan.last_error,
            }),
        )
        .await;
    }
    if let Some(candidate) = report.dated_carry_candidate {
        let fallback_profile_symbol = candidate.spot_symbol.replace("USDT", "-USDT");
        let profile_symbol = report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_symbol"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&fallback_profile_symbol)
            .to_owned();
        let parameters = report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object)
            .map(|parameters| {
                parameters
                    .iter()
                    .filter_map(|(key, value)| value.as_f64().map(|value| (key.clone(), value)))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        if report.symbol != candidate.spot_symbol
            || report.signal.strategy.as_deref() != Some(Strategy::DatedCarry.as_str())
            || report.profile_id
                != strategy::profile_id(&profile_symbol, Strategy::DatedCarry.as_str(), &parameters)
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Dated-carry entry profile identity is invalid".into(),
            ));
        }
        let profile_is_current = {
            let settings = state.settings.lock().await;
            if let Some(configured) = settings
                .active_live_strategy_profiles
                .get(Strategy::DatedCarry.as_str())
            {
                configured.iter().any(|profile| {
                    profile.profile_id == report.profile_id
                        && profile.version == report.profile_version
                        && profile.profile_symbol == profile_symbol
                })
            } else {
                let profile =
                    live_profile_for_symbol(&settings, &profile_symbol, Strategy::DatedCarry);
                profile.profile_id == report.profile_id && profile.version == report.profile_version
            }
        };
        if !profile_is_current {
            return Err((
                StatusCode::CONFLICT,
                "Dated-carry profile is no longer active".into(),
            ));
        }
        return receive_dated_carry_signal(
            State(state),
            Json(DatedCarrySignal::Entry {
                emitted_at_ms: report.event_time_ms,
                candidate,
                worker_decision: report.decision,
            }),
        )
        .await;
    }
    if let Some(settlement) = report.dated_carry_settlement {
        let fallback_profile_symbol = settlement.spot_symbol.replace("USDT", "-USDT");
        let profile_symbol = report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("learning_profile_symbol"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&fallback_profile_symbol);
        let parameters = report
            .signal
            .strategy_decision
            .as_ref()
            .and_then(|decision| decision.get("strategy_parameters"))
            .and_then(serde_json::Value::as_object)
            .map(|parameters| {
                parameters
                    .iter()
                    .filter_map(|(key, value)| value.as_f64().map(|value| (key.clone(), value)))
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        if report.decision != strategy::LiveStrategyDecision::Exit
            || report.signal.strategy.as_deref() != Some(Strategy::DatedCarry.as_str())
            || report.symbol != settlement.spot_symbol
            || report.profile_id
                != strategy::profile_id(profile_symbol, Strategy::DatedCarry.as_str(), &parameters)
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Dated-carry settlement decision is invalid".into(),
            ));
        }
        let profile_is_current = {
            let settings = state.settings.lock().await;
            if let Some(configured) = settings
                .active_live_strategy_profiles
                .get(Strategy::DatedCarry.as_str())
            {
                configured.iter().any(|profile| {
                    profile.profile_id == report.profile_id
                        && profile.version == report.profile_version
                        && profile.profile_symbol == profile_symbol
                })
            } else {
                let profile =
                    live_profile_for_symbol(&settings, profile_symbol, Strategy::DatedCarry);
                profile.profile_id == report.profile_id && profile.version == report.profile_version
            }
        };
        if !profile_is_current {
            return Err((
                StatusCode::CONFLICT,
                "Dated-carry settlement profile is stale".into(),
            ));
        }
        return receive_dated_carry_signal(
            State(state),
            Json(DatedCarrySignal::Settlement {
                emitted_at_ms: settlement.emitted_at_ms,
                spot_symbol: settlement.spot_symbol,
                future_symbol: settlement.future_symbol,
                expiry_ms: settlement.expiry_ms,
                spot_exit_twap: settlement.spot_exit_twap,
                settlement_price: settlement.settlement_price,
                settlement_source: settlement.settlement_source,
                worker_decision: report.decision,
            }),
        )
        .await;
    }
    Err((
        StatusCode::BAD_REQUEST,
        "Dated-carry report has no decision payload".into(),
    ))
}

fn migrate_closed_trade_metrics(settings: &mut Settings) {
    if settings.closed_trade_metrics_version >= 4 {
        return;
    }
    if settings.closed_trade_metrics_version < 3 {
        let count = settings.closed_trade_returns_percent.len();
        if settings.closed_trade_timestamps_ms.len() != count
            || settings.closed_trade_realized_usd.len() != count
            || settings.closed_trade_fees_usd.len() != count
        {
            settings.closed_trade_returns_percent.clear();
            settings.closed_trade_timestamps_ms.clear();
            settings.closed_trade_realized_usd.clear();
            settings.closed_trade_fees_usd.clear();
            settings.closed_trade_audit.clear();
        } else {
            let mut valid = Vec::with_capacity(count);
            for index in 0..count {
                let return_percent = settings.closed_trade_returns_percent[index];
                let realized = settings.closed_trade_realized_usd[index];
                let fees = settings.closed_trade_fees_usd[index];
                if return_percent.is_finite() && realized.is_finite() && fees.is_finite() {
                    valid.push((
                        index,
                        return_percent,
                        settings.closed_trade_timestamps_ms[index],
                        realized,
                        fees,
                    ));
                }
            }
            let prior_audit = settings.closed_trade_audit.clone();
            settings.closed_trade_returns_percent = valid.iter().map(|item| item.1).collect();
            settings.closed_trade_timestamps_ms = valid.iter().map(|item| item.2).collect();
            settings.closed_trade_realized_usd = valid.iter().map(|item| item.3).collect();
            settings.closed_trade_fees_usd = valid.iter().map(|item| item.4).collect();
            settings.closed_trade_audit = valid
                .iter()
                .map(|item| {
                    if item.1 < -100.0 {
                        ClosedTradeAuditRecord {
                            status: ClosedTradeAuditStatus::NeedsAudit,
                            reason: Some("closed_spot_return_below_minus_100_percent".into()),
                            ..ClosedTradeAuditRecord::default()
                        }
                    } else {
                        prior_audit.get(item.0).cloned().unwrap_or_default()
                    }
                })
                .collect();
        }
        settings.closed_trade_metrics_version = 3;
    }

    let count = settings.closed_trade_returns_percent.len();
    settings
        .closed_trade_audit
        .resize(count, ClosedTradeAuditRecord::default());
    settings.closed_trade_audit.truncate(count);
    for index in 0..count {
        if settings.closed_trade_audit[index].status == ClosedTradeAuditStatus::NeedsAudit {
            continue;
        }
        if settings.closed_trade_returns_percent[index] < -100.0 {
            settings.closed_trade_audit[index] = ClosedTradeAuditRecord {
                status: ClosedTradeAuditStatus::NeedsAudit,
                reason: Some("closed_spot_return_below_minus_100_percent".into()),
                ..ClosedTradeAuditRecord::default()
            };
            continue;
        }
        let timestamp = settings
            .closed_trade_timestamps_ms
            .get(index)
            .copied()
            .unwrap_or_default();
        let matching_orders = settings
            .orders
            .iter()
            .filter(|order| {
                order.purpose == "strategy-disabled"
                    && order.status == "filled"
                    && order.strategy.as_deref() == Some("unattributed")
                    && order.timestamp <= timestamp
                    && timestamp.saturating_sub(order.timestamp) <= 5_000
            })
            .collect::<Vec<_>>();
        if !matching_orders.is_empty() {
            let unique_symbol = matching_orders
                .iter()
                .map(|order| order.symbol.as_str())
                .collect::<BTreeSet<_>>();
            let unique_trade = matching_orders
                .iter()
                .filter_map(|order| order.decision_id.as_deref())
                .collect::<BTreeSet<_>>();
            settings.closed_trade_audit[index] = ClosedTradeAuditRecord {
                status: ClosedTradeAuditStatus::NeedsAudit,
                reason: Some(if matching_orders.len() == 1 {
                    "legacy_unattributed_strategy_disabled_close".into()
                } else {
                    "ambiguous_legacy_unattributed_close_match".into()
                }),
                symbol: (unique_symbol.len() == 1)
                    .then(|| (*unique_symbol.iter().next().unwrap()).to_owned()),
                trade_id: (unique_trade.len() == 1)
                    .then(|| (*unique_trade.iter().next().unwrap()).to_owned()),
            };
        }
    }
    settings.closed_trade_metrics_version = 4;
}

#[cfg(test)]
mod execution_horizon_contract_tests {
    use super::*;

    fn decision_mark() -> strategy::ExecutionMarketMark {
        strategy::ExecutionMarketMark {
            symbol: "BTC-USDT".into(),
            quote_timestamp_ms: 10_000,
            bid: 99.0,
            ask: 101.0,
            source_system: "paper_exchange.market_data_cache".into(),
            source_epoch: "epoch-1".into(),
            source_cursor: 5,
            source_record_id: "paper-book:v1:epoch-1:BTC-USDT:5".into(),
        }
    }

    fn evidence(timestamp: u64, cursor: u64) -> serde_json::Value {
        serde_json::json!({
            "symbol":"BTC-USDT",
            "quote_timestamp_ms":timestamp,
            "bid":99.0,
            "ask":101.0,
            "source_epoch":"epoch-1",
            "source_cursor":cursor,
            "source_record_id":format!("paper-book:v1:epoch-1:BTC-USDT:{cursor}")
        })
    }

    fn page(rows: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({"evidence":rows})
    }

    #[test]
    fn mark_evidence_requires_exact_identity_and_executable_quotes() {
        let value = serde_json::json!({
            "symbol":"BTC-USDT",
            "quote_timestamp_ms":10_000,
            "bid":99.0,
            "ask":101.0,
            "source_epoch":"epoch-1",
            "source_cursor":8,
            "source_record_id":"paper-book:v1:epoch-1:BTC-USDT:8"
        });
        let mark = execution_outcome_mark_from_value(&value, "BTC-USDT").unwrap();
        assert_eq!(mark.quote_timestamp_ms, 10_000);
        assert!(execution_market_mark_valid(&mark));

        let mut crossed = value.clone();
        crossed["ask"] = serde_json::json!(98.0);
        assert!(execution_outcome_mark_from_value(&crossed, "BTC-USDT").is_none());
        let mut wrong_source_id = value;
        wrong_source_id["source_record_id"] = serde_json::json!("quote-8");
        assert!(execution_outcome_mark_from_value(&wrong_source_id, "BTC-USDT").is_none());
    }

    #[test]
    fn first_real_mark_after_five_seconds_is_accepted_only_within_sampling_tolerance() {
        let decision = decision_mark();
        let pages = vec![page(vec![evidence(14_000, 6), evidence(18_000, 7)])];
        let result = resolve_execution_horizon_pages(&decision, 5_000, 20_000, &pages);
        let ExecutionHorizonResolution::Complete(mark) = result else {
            panic!("source-backed mark inside the 4s tolerance should complete the horizon")
        };
        assert_eq!(mark.quote_timestamp_ms, 18_000);
        assert_eq!(mark.source_cursor, 7);

        let late_pages = vec![page(vec![evidence(14_000, 6), evidence(20_000, 7)])];
        assert_eq!(
            resolve_execution_horizon_pages(&decision, 5_000, 21_000, &late_pages),
            ExecutionHorizonResolution::Unavailable
        );
    }

    #[test]
    fn no_pending_horizon_completes_before_target_even_if_a_future_mark_is_present() {
        let decision = decision_mark();
        let pages = vec![page(vec![evidence(15_000, 6)])];
        assert_eq!(
            resolve_execution_horizon_pages(&decision, 5_000, 14_999, &pages),
            ExecutionHorizonResolution::Pending
        );
        assert_eq!(
            resolve_execution_horizon_pages(&decision, 5_000, 23_001, &[]),
            ExecutionHorizonResolution::Unavailable
        );
    }

    #[test]
    fn malformed_epoch_disorder_and_large_gaps_are_unavailable() {
        let decision = decision_mark();

        let mut malformed = evidence(15_000, 6);
        malformed["source_record_id"] = serde_json::json!("wrong-id");
        assert_eq!(
            resolve_execution_horizon_pages(&decision, 5_000, 20_000, &[page(vec![malformed])]),
            ExecutionHorizonResolution::Unavailable
        );

        let mut reset = evidence(14_000, 6);
        reset["source_epoch"] = serde_json::json!("epoch-2");
        reset["source_record_id"] = serde_json::json!("paper-book:v1:epoch-2:BTC-USDT:6");
        assert_eq!(
            resolve_execution_horizon_pages(&decision, 5_000, 20_000, &[page(vec![reset])]),
            ExecutionHorizonResolution::Unavailable
        );

        assert_eq!(
            resolve_execution_horizon_pages(
                &decision,
                5_000,
                20_000,
                &[page(vec![evidence(14_000, 7), evidence(15_000, 6)])]
            ),
            ExecutionHorizonResolution::Unavailable
        );
        assert_eq!(
            resolve_execution_horizon_pages(
                &decision,
                5_000,
                20_000,
                &[page(vec![evidence(14_000, 6), evidence(13_000, 7)])]
            ),
            ExecutionHorizonResolution::Unavailable
        );
        assert_eq!(
            resolve_execution_horizon_pages(
                &decision,
                5_000,
                23_000,
                &[page(vec![evidence(14_000, 6), evidence(23_000, 7)])]
            ),
            ExecutionHorizonResolution::Unavailable
        );
    }

    #[tokio::test]
    async fn pending_front_rotates_and_later_complete_event_can_progress() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "auto-trader-execution-horizon-fairness-{}-{nonce}.sqlite",
            std::process::id(),
        ));
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        let mut first = strategy::ExecutionOutcomeEvent {
            event_id: "pending-first".into(),
            horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Pending),
            ..Default::default()
        };
        first.decision_mark = Some(decision_mark());
        let second = strategy::ExecutionOutcomeEvent {
            event_id: "complete-second".into(),
            horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Complete),
            ..Default::default()
        };
        state
            .settings
            .lock()
            .await
            .execution_feedback_outbox
            .extend([first, second]);

        rotate_execution_outcome_durably(&state, "pending-first")
            .await
            .unwrap();
        let selected = state
            .settings
            .lock()
            .await
            .execution_feedback_outbox
            .first()
            .cloned()
            .unwrap();
        assert_eq!(selected.event_id, "complete-second");
        assert!(
            resolve_execution_outcome_horizon(&mut selected.clone(), 20_000)
                .await
                .unwrap()
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn retained_complete_outcome_rotates_durably_for_later_event() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "auto-trader-execution-horizon-retained-{}-{nonce}.sqlite",
            std::process::id(),
        ));
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        state
            .settings
            .lock()
            .await
            .execution_feedback_outbox
            .extend([
                strategy::ExecutionOutcomeEvent {
                    event_id: "learning-503-first".into(),
                    horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Complete),
                    ..Default::default()
                },
                strategy::ExecutionOutcomeEvent {
                    event_id: "later-second".into(),
                    horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Complete),
                    ..Default::default()
                },
            ]);

        // FeedbackDeliveryOutcome::Retained follows this same durable rotation.
        rotate_execution_outcome_durably(&state, "learning-503-first")
            .await
            .unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert_eq!(
            restored.execution_feedback_outbox[0].event_id,
            "later-second"
        );
        assert_eq!(
            restored.execution_feedback_outbox[1].event_id,
            "learning-503-first"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn resolved_horizon_is_committed_in_outbox_before_delivery_can_follow() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "auto-trader-execution-horizon-durable-{}-{nonce}.sqlite",
            std::process::id(),
        ));
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        let pending = strategy::ExecutionOutcomeEvent {
            event_id: "horizon-durable".into(),
            horizon_status: Some(strategy::ExecutionOutcomeHorizonStatus::Pending),
            decision_mark: Some(decision_mark()),
            per_fill_fee_evidence: vec![serde_json::json!({
                "fill_id":"pm-fill:v1:epoch-1:7",
                "settled_pex_fill_id":"paper-match-7",
                "fee_known":true,
                "fee_amount":0.01,
                "fee_currency":"USDT"
            })],
            ..Default::default()
        };
        state
            .settings
            .lock()
            .await
            .execution_feedback_outbox
            .push(pending.clone());
        let mut resolved = pending;
        resolved.horizon_status = Some(strategy::ExecutionOutcomeHorizonStatus::Complete);
        resolved.observed_at_ms = 20_000;
        resolved.outcome_mark = Some(
            serde_json::from_value(serde_json::json!({
                "symbol":"BTC-USDT",
                "quote_timestamp_ms":18_000,
                "bid":99.0,
                "ask":101.0,
                "source_system":"paper_exchange.market_data_cache",
                "source_epoch":"epoch-1",
                "source_cursor":7,
                "source_record_id":"paper-book:v1:epoch-1:BTC-USDT:7"
            }))
            .unwrap(),
        );

        persist_resolved_execution_outcome(&state, &resolved)
            .await
            .unwrap();
        let restored = read_settings_database(&path).unwrap().unwrap();
        let persisted = restored
            .execution_feedback_outbox
            .iter()
            .find(|event| event.event_id == "horizon-durable")
            .unwrap();
        assert_eq!(
            persisted.horizon_status,
            Some(strategy::ExecutionOutcomeHorizonStatus::Complete)
        );
        assert_eq!(persisted.outcome_mark.as_ref().unwrap().source_cursor, 7);
        assert_eq!(
            persisted.per_fill_fee_evidence[0]["settled_pex_fill_id"],
            "paper-match-7"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}

#[cfg(test)]
mod closed_trade_metrics_migration_tests {
    use super::*;

    #[test]
    fn legacy_impossible_return_is_retained_for_audit_without_changing_ledger_pnl() {
        let mut settings = Settings {
            closed_trade_metrics_version: 3,
            closed_trade_returns_percent: vec![-2405.0],
            closed_trade_timestamps_ms: vec![123],
            closed_trade_realized_usd: vec![-0.89],
            closed_trade_fees_usd: vec![1.99],
            daily_realized_pnl: -11.15,
            ..Settings::default()
        };
        migrate_closed_trade_metrics(&mut settings);
        assert_eq!(settings.closed_trade_returns_percent, vec![-2405.0]);
        assert_eq!(settings.closed_trade_timestamps_ms, vec![123]);
        assert_eq!(settings.closed_trade_realized_usd, vec![-0.89]);
        assert_eq!(settings.closed_trade_fees_usd, vec![1.99]);
        assert_eq!(settings.closed_trade_audit.len(), 1);
        assert_eq!(
            settings.closed_trade_audit[0].status,
            ClosedTradeAuditStatus::NeedsAudit
        );
        assert_eq!(
            settings.closed_trade_audit[0].reason.as_deref(),
            Some("closed_spot_return_below_minus_100_percent")
        );
        assert_eq!(settings.daily_realized_pnl, -11.15);
        migrate_closed_trade_metrics(&mut settings);
        assert_eq!(settings.closed_trade_metrics_version, 4);
    }

    #[test]
    fn migration_marks_legacy_unattributed_closes_without_rewriting_normal_history() {
        let order: TraderOrder = serde_json::from_value(serde_json::json!({
            "timestamp": 1_000,
            "symbol": "BNB-USDT",
            "side": "sell",
            "order_type": "Ioc",
            "purpose": "strategy-disabled",
            "strategy": "unattributed",
            "quantity": 1.0,
            "filled_quantity": 1.0,
            "average_price": 10.0,
            "status": "filled",
            "realized_pnl": -0.01
        }))
        .unwrap();
        let mut settings = Settings {
            closed_trade_metrics_version: 3,
            closed_trade_returns_percent: vec![-90.0, 0.5],
            closed_trade_timestamps_ms: vec![1_100, 10_000],
            closed_trade_realized_usd: vec![-0.9, 0.05],
            closed_trade_fees_usd: vec![0.02, 0.01],
            orders: vec![order],
            ..Settings::default()
        };

        migrate_closed_trade_metrics(&mut settings);
        let metrics = calculate_activity_learning_metrics(&settings, 0);

        assert_eq!(settings.closed_trade_returns_percent, vec![-90.0, 0.5]);
        assert_eq!(
            settings.closed_trade_audit[0].status,
            ClosedTradeAuditStatus::NeedsAudit
        );
        assert_eq!(
            settings.closed_trade_audit[0].symbol.as_deref(),
            Some("BNB-USDT")
        );
        assert_eq!(
            settings.closed_trade_audit[1].status,
            ClosedTradeAuditStatus::Eligible
        );
        assert_eq!(metrics.exit_learning_samples, 1);
        assert_eq!(metrics.closed_trade_average_return_percent, Some(0.5));
        assert_eq!(metrics.closed_trade_realized_usd, Some(0.05));
        assert_eq!(metrics.closed_trade_needs_audit_count, 1);
        assert_eq!(
            metrics.closed_trade_needs_audit_recent[0].reason,
            "legacy_unattributed_strategy_disabled_close"
        );
    }

    #[test]
    fn scout_parameter_feedback_targets_only_the_tested_parameter_values() {
        let strategy = Strategy::from_name("live-momentum").unwrap();
        let specs = strategy.parameter_specs();
        let tested = specs[0].key.as_str();
        assert_eq!(
            scout_feedback_parameter_keys(strategy, Some(tested)),
            BTreeSet::from([tested.to_owned()])
        );
        assert!(scout_feedback_parameter_keys(strategy, None).is_empty());

        let full_profile = specs
            .iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let combination = BTreeMap::from([
            (specs[0].key.as_str().to_owned(), specs[0].default),
            (specs[1].key.as_str().to_owned(), specs[1].default),
        ]);
        let key = strategy::combination_key(&combination, &full_profile).unwrap();
        assert_eq!(
            scout_feedback_parameter_keys(strategy, Some(&key)),
            combination.keys().cloned().collect()
        );
    }
}

#[cfg(test)]
mod decision_audit_worker_tests {
    use super::*;

    #[tokio::test]
    async fn auto_trader_owns_durable_batched_decision_audits() {
        const EVENT_COUNT: usize = 256;
        let database_path = std::env::temp_dir().join(format!(
            "auto-trader-audit-owner-{}-{}.sqlite",
            std::process::id(),
            current_time_ms()
        ));
        let queue = AuditQueue::new(512, 4 * 1024 * 1024);
        let health = Arc::new(AtomicU64::new(1));
        for index in 0..EVENT_COUNT {
            let event = serde_json::json!({
                "record_schema_version": 4,
                "decision_id": format!("decision:v1:owner:{index}"),
                "stage": "decision",
                "timestamp": current_time_ms(),
                "symbol": "BTC-USDT",
                "strategy": "live-momentum",
                "learning_profile_id": "profile:v1",
                "learning_profile_version": 4,
                "status": "rejected",
                "reason": "risk_gate",
                "canonical_gate_evaluations": [{
                    "schemaVersion": 1,
                    "opportunityId": format!("strategy-episode:v1:opportunity-{index}"),
                    "decisionId": format!("decision:v1:owner:{index}"),
                    "attemptId": format!("decision:v1:owner:{index}"),
                    "strategyId": "live-momentum",
                    "configurationVersion": 4,
                    "configurationHash": "profile:v1",
                    "gateId": "strategy_evaluator:live-momentum",
                    "gateLabel": "live-momentum strategy evaluator",
                    "parentStage": "strategy_evaluation",
                    "sequence": 0,
                    "outcome": "failed",
                    "reasonCode": "strategy_rejected",
                    "eventTimestampMs": 1234,
                    "terminal": true
                }],
                "signal_components": {"large": "redundant market vector"},
            });
            assert_eq!(queue.enqueue(event), AuditEnqueueResult::Queued);
        }
        let execution_queue = AuditQueue::new(8, 64 * 1024);
        let worker = spawn_decision_audit_worker(
            database_path.clone(),
            queue.clone(),
            execution_queue,
            Arc::clone(&health),
        );
        let records = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let records = tokio::task::spawn_blocking({
                    let path = database_path.clone();
                    move || {
                        load_auto_trader_audit_events(&path, Some("decision"), None, EVENT_COUNT)
                    }
                })
                .await
                .unwrap()
                .unwrap();
                if records.len() == EVENT_COUNT {
                    break records;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("audit worker must persist every queued decision");
        let ids = records
            .iter()
            .filter_map(|event| event["decision_id"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(ids.len(), EVENT_COUNT);
        assert!(
            records
                .iter()
                .all(|event| event["learning_profile_id"] == "profile:v1")
        );
        assert!(
            records
                .iter()
                .all(|event| event.get("signal_components").is_none())
        );
        assert!(
            records
                .iter()
                .all(|event| event["canonical_gate_evaluations"][0]["gateId"]
                    == "strategy_evaluator:live-momentum")
        );
        assert_eq!(queue.depth(), 0);
        assert_eq!(health.load(Ordering::Relaxed) & 1, 1);
        worker.abort();

        let execution_queue = AuditQueue::new(8, 64 * 1024);
        let execution_worker = spawn_execution_audit_worker(
            database_path.clone(),
            execution_queue.clone(),
            Arc::clone(&health),
        );
        assert_eq!(
            execution_queue.enqueue(serde_json::json!({
                "decision_id": "decision:v1:owner:execution",
                "stage": "entry_fill",
                "timestamp": current_time_ms(),
                "symbol": "BTC-USDT",
                "trade_id": "trade-v1",
                "fill_id": "fill-v1",
                "fees": 0.12,
                "reason": "confirmed fill",
            })),
            AuditEnqueueResult::Queued
        );
        let executions = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let path = database_path.clone();
                let records = tokio::task::spawn_blocking(move || {
                    load_auto_trader_audit_events(&path, Some("entry_fill"), None, 10)
                })
                .await
                .unwrap()
                .unwrap();
                if !records.is_empty() {
                    break records;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("execution evidence must be durable");
        assert_eq!(executions[0]["fill_id"], "fill-v1");
        assert_eq!(executions[0]["fees"], 0.12);
        assert_eq!(execution_queue.depth(), 0);
        execution_worker.abort();
        let _ = std::fs::remove_file(database_path);
    }
}

pub fn router() -> Router {
    router_with_socket().0
}

fn spawn_execution_audit_worker(
    database_path: PathBuf,
    execution_queue: AuditQueue,
    execution_health: Arc<AtomicU64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let payload = execution_queue.recv().await;
            let estimated_bytes = estimate_json_value_bytes(&payload);
            store_execution_audit_until_saved(&database_path, &payload, &execution_health, 2).await;
            execution_queue.acknowledge_in_flight(1, estimated_bytes);
            if execution_queue.depth() == 0 {
                execution_health.fetch_or(2, Ordering::Relaxed);
            }
        }
    })
}

fn spawn_decision_audit_worker(
    database_path: PathBuf,
    decision_queue: AuditQueue,
    execution_queue: AuditQueue,
    decision_health: Arc<AtomicU64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        const MAX_BATCH_EVENTS: usize = 128;
        const MAX_BATCH_BYTES: usize = 2 * 1024 * 1024;
        const MAX_BATCH_WAIT: Duration = Duration::from_millis(2);
        const WATERMARK_INTERVAL: Duration = Duration::from_secs(5 * 60);
        let mut watermark_interval = tokio::time::interval_at(
            tokio::time::Instant::now() + WATERMARK_INTERVAL,
            WATERMARK_INTERVAL,
        );
        let watermark_in_flight = Arc::new(AtomicBool::new(false));
        loop {
            tokio::select! {
                first = decision_queue.recv() => {
                    let payloads = decision_queue.collect_batch(
                        first,
                        MAX_BATCH_EVENTS,
                        MAX_BATCH_BYTES,
                        MAX_BATCH_WAIT,
                    ).await;
                    let estimated_bytes = payloads.iter().fold(0usize, |total, payload| {
                        total.saturating_add(estimate_json_value_bytes(payload))
                    });
                    store_auto_trader_audit_batch_until_saved(&database_path, &payloads, &decision_health, 1).await;
                    decision_queue.acknowledge_in_flight(payloads.len(), estimated_bytes);
                    if decision_queue.depth() == 0 {
                        decision_health.fetch_or(1, Ordering::Relaxed);
                    }
                }
                _ = watermark_interval.tick() => {
                    if !watermark_in_flight.swap(true, Ordering::AcqRel) {
                        let observed_at_ms = current_epoch_ms();
                        let watermark = decision_queue.loss_watermark(observed_at_ms);
                        let execution_watermark = execution_queue.loss_watermark(observed_at_ms);
                        let payload = decision_audit_queue_loss_watermark_payload(
                            watermark,
                            execution_watermark,
                            observed_at_ms,
                        );
                        let in_flight = Arc::clone(&watermark_in_flight);
                        let watermark_database_path = database_path.clone();
                        tokio::spawn(async move {
                            let _ = store_auto_trader_audit(&watermark_database_path, &payload).await;
                            in_flight.store(false, Ordering::Release);
                        });
                    }
                }
            }
        }
    })
}

pub fn router_with_socket() -> (Router, AutoTraderSocketApi) {
    let base_state_file_path = base_settings_path();
    let state_file_path = settings_path();
    let settings_path = settings_database_path(&state_file_path);
    let database_state =
        load_settings_for_active_paper_epoch(&base_state_file_path, &state_file_path)
            .unwrap_or_else(|error| {
                panic!(
                    "Could not initialize AutoTrader paper account epoch at {}: {error:#}",
                    settings_path.display()
                )
            });
    let mut settings = database_state.unwrap_or_default();
    match seed_qepr_observation_registry(&mut settings, current_time_ms()) {
        Ok(inserted) if inserted > 0 => crate::service_log!(
            "INFO",
            "Registered {inserted} frozen QEPR candidate configurations for order-free observation"
        ),
        Ok(_) => {}
        Err(error) => crate::service_log!(
            "ERROR",
            "QEPR observation registry seeding failed closed: {error:#}"
        ),
    }
    match initialize_active_portfolio_revision(&mut settings, current_time_ms()) {
        Ok(true) => crate::service_log!(
            "INFO",
            "Created durable active portfolio revision {} from existing runtime state",
            settings
                .active_portfolio_revision
                .as_ref()
                .map(|revision| revision.revision_id.as_str())
                .unwrap_or("unavailable")
        ),
        Ok(false) => {}
        Err(error) => {
            // Portfolio state is authoritative for new entries. A failed or
            // invalid migration therefore closes entries but leaves exits,
            // protection, risk and durable account state untouched.
            settings.entries_paused = true;
            crate::service_log!(
                "ERROR",
                "Active portfolio initialization failed; new entries remain paused: {}",
                error
            );
        }
    }
    migrate_closed_trade_metrics(&mut settings);
    // The previous release defaulted this new cap to three, which can strand existing books above the cap.
    if settings.max_open_positions == 3 {
        settings.max_open_positions = default_max_open_positions();
    }
    for (symbol, position) in settings.positions.iter_mut() {
        if position.trade_id.is_none() {
            position.trade_id = position.entry_decision_id.clone();
        }
        if position.quantity.abs() > 1e-12 && position.strategy.is_none() {
            position.strategy = strategy_from_entry_context(&position.entry_context);
        }
        if position.quantity.abs() > 1e-12
            && position.entries > settings.max_entries_per_auto_position
        {
            let expected_strategy = position.strategy.as_deref();
            let actual_entry_count = settings
                .orders
                .iter()
                .filter(|order| {
                    order.symbol == *symbol
                        && matches!(order.purpose.as_str(), "signal" | "scout")
                        && order.filled_quantity > 1e-12
                })
                .filter(|order| match expected_strategy {
                    Some(strategy) => order.strategy.as_deref() == Some(strategy),
                    None => order.strategy.as_deref().is_none_or(|strategy| {
                        strategy == "generic-insight-signals" || strategy == "unattributed"
                    }),
                })
                .filter_map(|order| order.decision_id.as_ref())
                .collect::<BTreeSet<_>>()
                .len();
            position.entries = actual_entry_count
                .max(1)
                .min(settings.max_entries_per_auto_position as usize)
                as u32;
        } else if position.quantity.abs() > 1e-12 && position.entries == 0 {
            position.entries = 1;
        }
    }
    let legacy_positions = settings
        .positions
        .iter()
        .filter(|(_, position)| position.quantity.abs() > 1e-12)
        .map(|(symbol, position)| (symbol.clone(), position.clone()))
        .collect::<Vec<_>>();
    for (symbol, position) in legacy_positions {
        let strategy = position
            .strategy
            .clone()
            .unwrap_or_else(|| "unattributed".into());
        let lots = settings
            .strategy_positions
            .entry(symbol.clone())
            .or_default();
        if lots.is_empty() {
            lots.insert(strategy, position.clone());
        }
        let mut entries_by_category = BTreeMap::<String, u32>::new();
        for (strategy, lot) in lots.iter() {
            let category = strategy_category_key(strategy_category(Some(strategy)));
            *entries_by_category.entry(category.to_owned()).or_default() += lot.entries;
        }
        if let Some(aggregate) = settings.positions.get_mut(&symbol) {
            aggregate.entries_by_category = entries_by_category;
        }
    }
    for lots in settings.strategy_positions.values_mut() {
        for position in lots.values_mut() {
            if position.trade_id.is_none() {
                position.trade_id = position.entry_decision_id.clone();
            }
        }
    }
    let strategy_by_symbol = settings
        .positions
        .iter()
        .filter_map(|(symbol, position)| {
            position
                .strategy
                .as_ref()
                .map(|strategy| (symbol.clone(), strategy.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    for order in &mut settings.orders {
        if order.purpose == "stop-loss"
            && order.strategy.as_deref() == Some("generic-insight-signals")
        {
            if let Some(strategy) = strategy_by_symbol.get(&order.symbol) {
                order.strategy = Some(strategy.clone());
            }
        }
    }
    let initial_settings_snapshot_committed = match persist_settings(&settings_path, &settings) {
        Ok(()) => true,
        Err(error) => {
            crate::service_log!(
                "ERROR",
                "Could not persist AutoTrader SQLite state: {}",
                error.1
            );
            false
        }
    };
    settings.used_notional_today = allocated_notional(&settings);
    if settings.utc_day != utc_day() {
        settings.utc_day = utc_day();
    }
    let enabled = std::env::var("AUTO_TRADER_ENABLED")
        .map(|value| value == "true")
        .unwrap_or(settings.enabled);
    settings.enabled = enabled;
    let durable_feedback_event_ids = feedback_event_ids_after_committed_startup_snapshot(
        &settings,
        initial_settings_snapshot_committed,
    );
    let audit_tx = AuditQueue::new(
        DECISION_AUDIT_QUEUE_CAPACITY,
        DECISION_AUDIT_QUEUE_MAX_BYTES,
    );
    let execution_audit_tx = AuditQueue::new(
        EXECUTION_AUDIT_QUEUE_CAPACITY,
        EXECUTION_AUDIT_QUEUE_MAX_BYTES,
    );
    let audit_health = Arc::new(AtomicU64::new(3));
    let audit_failure_latched = Arc::new(AtomicBool::new(false));
    let _execution_audit_worker = spawn_execution_audit_worker(
        settings_path.clone(),
        execution_audit_tx.clone(),
        Arc::clone(&audit_health),
    );
    let decision_queue = audit_tx.clone();
    let decision_health = Arc::clone(&audit_health);
    let _decision_audit_worker = spawn_decision_audit_worker(
        settings_path.clone(),
        decision_queue,
        execution_audit_tx.clone(),
        decision_health,
    );
    let carry_legacy_path = std::env::var_os("POSITIONS_FILE")
        .map(PathBuf::from)
        .and_then(|path| {
            path.parent()
                .map(|parent| parent.join("auto_trader_state.dated_carry.json"))
        })
        .filter(|path| path.exists())
        .unwrap_or_else(|| dated_carry_legacy_path(&state_file_path));
    let carry_database_book = read_dated_carry_database(&settings_path)
        .unwrap_or_else(|error| panic!("Could not read AutoTrader dated-carry state: {error}"));
    let carry_book = match carry_database_book {
        Some(book) => book,
        None => {
            let legacy_bytes = std::fs::read(&carry_legacy_path).ok();
            let legacy = legacy_bytes
                .as_deref()
                .and_then(|bytes| serde_json::from_slice::<DatedCarryBook>(&bytes).ok());
            let was_migrated = legacy.is_some();
            let book = legacy.unwrap_or_default();
            if legacy_bytes.is_some() || !carry_legacy_path.exists() {
                persist_dated_carry_book(&settings_path, &book).unwrap_or_else(|error| {
                    panic!("Could not migrate dated-carry state to SQLite: {error}")
                });
                if was_migrated {
                    let _ = std::fs::remove_file(&carry_legacy_path);
                }
            }
            book
        }
    };
    reconcile_dated_carry_capital(&mut settings, &carry_book).unwrap_or_else(|error| {
        panic!("Could not reconcile dated-carry capital before startup: {error}")
    });
    persist_settings(&state_file_path, &settings).unwrap_or_else(|(_, error)| {
        panic!("Could not persist dated-carry capital reconciliation: {error}")
    });
    let (state_updates, _) = tokio::sync::broadcast::channel(64);
    let (live_profile_updates, _) = tokio::sync::broadcast::channel(16);
    let persisted_entry_diagnostic_history = settings.entry_diagnostic_history.clone();
    let state = AutoTraderState {
        #[cfg(any(feature = "benchmark-support", test))]
        benchmark_clock: None,
        #[cfg(test)]
        test_position_management_endpoint: None,
        #[cfg(test)]
        test_paper_exchange_endpoint: None,
        latest_live_strategy_signals: Arc::new(Mutex::new(BTreeMap::new())),
        strategy_diagnostic: Arc::new(std::sync::Mutex::new(Vec::new())),
        latest_strategy_blockers: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        latest_worker_decisions: Arc::new(Mutex::new(BTreeMap::new())),
        latest_worker_diagnostics: Arc::new(Mutex::new(BTreeMap::new())),
        seen_worker_decision_events: Arc::new(Mutex::new(BTreeMap::new())),
        enabled: Arc::new(AtomicBool::new(enabled)),
        entries_paused: Arc::new(AtomicBool::new(settings.entries_paused)),
        settings: Arc::new(Mutex::new(settings)),
        activity_snapshot: Arc::new(Mutex::new(None)),
        activity_snapshot_generated_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_attempt_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_failure_at_ms: Arc::new(AtomicU64::new(0)),
        activity_snapshot_failure_count: Arc::new(AtomicU64::new(0)),
        activity_snapshot_last_error: Arc::new(Mutex::new(None)),
        settings_persist_notify: Arc::new(Notify::new()),
        settings_persist_write_lock: Arc::new(Mutex::new(())),
        entry_diagnostic_history_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(
            None,
        )),
        learning_feedback_stats_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(None)),
        running_excursion_last_checkpoint_requested_at: Arc::new(std::sync::Mutex::new(None)),
        settings_persist_revision: Arc::new(AtomicU64::new(0)),
        settings_persist_durable_revision: Arc::new(AtomicU64::new(0)),
        settings_persist_durable_waiters: Arc::new(AtomicU64::new(0)),
        settings_persist_batch_notify: Arc::new(Notify::new()),
        durable_entry_reservation_batch: Arc::new(Mutex::new(Vec::new())),
        durable_entry_reservation_batch_scheduled: Arc::new(AtomicBool::new(false)),
        durable_feedback_event_ids: Arc::new(Mutex::new(durable_feedback_event_ids)),
        state_updates,
        live_profile_updates,
        settings_persist_timings_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        latest_execution_parameters: Arc::new(Mutex::new(None)),
        capital_allocation_snapshot: Arc::new(Mutex::new(CapitalAllocationSnapshot::default())),
        cycle_lock: Arc::new(Mutex::new(())),
        pending_daily_signals: Arc::new(Mutex::new(BTreeMap::new())),
        daily_signal_notify: Arc::new(Notify::new()),
        pending_live_signals: Arc::new(Mutex::new(BTreeMap::new())),
        live_signal_notify: Arc::new(Notify::new()),
        audit_tx,
        execution_audit_tx,
        audit_health,
        audit_failure_latched,
        gap_summary: Arc::new(std::sync::Mutex::new(
            GapSummary::with_entry_diagnostic_history(persisted_entry_diagnostic_history),
        )),
        stale_signal_candidates_total: Arc::new(AtomicU64::new(0)),
        stale_signal_cycles_total: Arc::new(AtomicU64::new(0)),
        insight_processing_ms: Arc::new(Mutex::new(Vec::new())),
        cycle_lock_wait_ms: Arc::new(Mutex::new(BTreeMap::new())),
        cycle_lock_hold_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        cycle_lock_scope_ms: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
        settings_path: settings_path.clone(),
        dated_carry: Arc::new(Mutex::new(carry_book)),
        dated_carry_work_lock: Arc::new(Mutex::new(())),
        dated_carry_path: settings_path.clone(),
    };
    start_settings_persistence_worker(&state);
    start_activity_snapshot_worker(&state);
    start_learning_feedback_worker(&state);
    start_post_exit_observation_worker(&state);
    start_qepr_observation_worker(&state);
    start_qepr_execution_cycle_worker(&state);
    let carry_sync_book = state.dated_carry.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(30));
        loop {
            ticker.tick().await;
            let book = carry_sync_book.lock().await.clone();
            if let Err(error) = sync_dated_carry_ledger(&book).await {
                crate::service_log!("WARN", "Dated-carry position-manager sync failed: {error}");
            }
        }
    });
    let rates_worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(error) = refresh_usd_rates(&rates_worker_state).await {
                crate::service_log!(
                    "WARN",
                    "USD allocation rates refresh failed; using cached rates: {}",
                    error.1
                );
            }
        }
    });

    let signal_worker_state = state.clone();
    tokio::spawn(async move {
        let mut prefer_daily = true;
        // Let the keyed queues absorb a short burst, then merge the freshest
        // reports into bounded dashboards before evaluating them. A small
        // number of these coalesced cycles can run in parallel; this avoids
        // repeating whole-dashboard work for every individual report.
        let cycle_slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SIGNAL_CYCLES));
        loop {
            let daily_notification = signal_worker_state.daily_signal_notify.notified();
            let live_notification = signal_worker_state.live_signal_notify.notified();
            tokio::pin!(daily_notification);
            tokio::pin!(live_notification);

            let stale_live_candidates = {
                let mut queue = signal_worker_state.pending_live_signals.lock().await;
                discard_expired_live_signal_dashboards(&mut queue, current_time_ms())
            };
            if stale_live_candidates > 0 {
                signal_worker_state
                    .stale_signal_candidates_total
                    .fetch_add(stale_live_candidates as u64, Ordering::Relaxed);
            }
            let has_pending = {
                !signal_worker_state
                    .pending_daily_signals
                    .lock()
                    .await
                    .is_empty()
                    || !signal_worker_state
                        .pending_live_signals
                        .lock()
                        .await
                        .is_empty()
            };
            if has_pending {
                // Wait for a cycle slot before removing a dashboard from the
                // coalescing queues. Otherwise a stale snapshot can sit outside
                // the queues while waiting, even as newer reports replace it.
                let Ok(permit) = Arc::clone(&cycle_slots).acquire_owned().await else {
                    continue;
                };
                tokio::time::sleep(SIGNAL_BATCH_COALESCE_WINDOW).await;
                // The queue may age while this task waits for a slot. Check it
                // again after coalescing, immediately before dequeue.
                let stale_live_candidates = {
                    let mut queue = signal_worker_state.pending_live_signals.lock().await;
                    discard_expired_live_signal_dashboards(&mut queue, current_time_ms())
                };
                if stale_live_candidates > 0 {
                    signal_worker_state
                        .stale_signal_candidates_total
                        .fetch_add(stale_live_candidates as u64, Ordering::Relaxed);
                }
                let pending = if prefer_daily {
                    let daily = {
                        let mut queue = signal_worker_state.pending_daily_signals.lock().await;
                        take_next_pending_signal_batch(&mut queue, MAX_SIGNAL_DASHBOARDS_PER_CYCLE)
                    };
                    if let Some(dashboard) = daily {
                        Some((PendingSignalKind::Daily, dashboard))
                    } else {
                        let live = {
                            let mut queue = signal_worker_state.pending_live_signals.lock().await;
                            take_next_pending_signal_batch(
                                &mut queue,
                                MAX_SIGNAL_DASHBOARDS_PER_CYCLE,
                            )
                        };
                        live.map(|dashboard| (PendingSignalKind::Live, dashboard))
                    }
                } else {
                    let live = {
                        let mut queue = signal_worker_state.pending_live_signals.lock().await;
                        take_next_pending_signal_batch(&mut queue, MAX_SIGNAL_DASHBOARDS_PER_CYCLE)
                    };
                    if let Some(dashboard) = live {
                        Some((PendingSignalKind::Live, dashboard))
                    } else {
                        let daily = {
                            let mut queue = signal_worker_state.pending_daily_signals.lock().await;
                            take_next_pending_signal_batch(
                                &mut queue,
                                MAX_SIGNAL_DASHBOARDS_PER_CYCLE,
                            )
                        };
                        daily.map(|dashboard| (PendingSignalKind::Daily, dashboard))
                    }
                };

                if let Some((kind, dashboard)) = pending {
                    prefer_daily = kind == PendingSignalKind::Live;
                    let enabled =
                        {
                            let settings = signal_worker_state.settings.lock().await;
                            signal_worker_state.enabled.load(Ordering::Relaxed)
                                && settings.active_portfolio_revision.as_ref().is_some_and(
                                    |revision| {
                                        revision.entries.values().any(|entry| {
                                            entry.status == strategy::PortfolioEntryStatus::Enabled
                                                && Strategy::from_name(&entry.strategy_id)
                                                    .is_some_and(|strategy| match kind {
                                                        PendingSignalKind::Daily => {
                                                            !strategy.is_live_insight()
                                                                && !strategy.is_dated_carry()
                                                        }
                                                        PendingSignalKind::Live => {
                                                            strategy.is_live_insight()
                                                        }
                                                    })
                                        })
                                    },
                                )
                        };
                    if enabled {
                        let worker = match kind {
                            PendingSignalKind::Daily => "Daily strategy",
                            PendingSignalKind::Live => "Live insight",
                        };
                        let state = signal_worker_state.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            if let Err(error) = run_cycle(&state, dashboard).await {
                                crate::service_log!("ERROR", "{worker} cycle failed: {}", error.1);
                            }
                        });
                    }
                } else {
                    drop(permit);
                }
            } else {
                tokio::select! {
                    _ = &mut daily_notification => {},
                    _ = &mut live_notification => {},
                }
            }
        }
    });

    let position_worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(5));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if position_worker_state.enabled.load(Ordering::Relaxed) {
                if let Err(error) = run_position_maintenance(&position_worker_state).await {
                    crate::service_log!(
                        "ERROR",
                        "Auto trader position maintenance failed: {}",
                        error.1
                    );
                }
            }
        }
    });

    let hedge_worker_state = state.clone();
    tokio::spawn(async move {
        let mut ticker = interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if hedge_worker_state.enabled.load(Ordering::Relaxed) {
                if let Err(error) = run_hedge_evaluation(&hedge_worker_state).await {
                    crate::service_log!(
                        "ERROR",
                        "Auto trader hedge evaluation failed: {}",
                        error.1
                    );
                }
            }
        }
    });
    let socket_api = AutoTraderSocketApi {
        state: state.clone(),
    };
    let router = Router::new()
        .route("/positions/auto-trader", get(get_status).put(set_enabled))
        .route(
            "/positions/auto-trader/entry-pause",
            axum::routing::put(set_entries_paused),
        )
        .route(
            "/positions/auto-trader/learning-control",
            get(get_learning_control).put(set_learning_control),
        )
        .route(
            "/positions/auto-trader/dated-carry",
            get(get_dated_carry)
                .put(update_dated_carry)
                .post(close_dated_carry),
        )
        .route(
            "/positions/auto-trader/parameters",
            get(get_decision_parameters),
        )
        .route(
            "/positions/auto-trader/parameters/v1",
            get(get_compact_decision_parameters),
        )
        .route(
            "/positions/auto-trader/parameters/scout-variants",
            get(get_scout_parameter_variants),
        )
        .route(
            "/internal/strategy/daily-scan-parameters",
            get(get_daily_strategy_parameters),
        )
        .route(
            "/internal/scout-execution-assignment",
            axum::routing::post(post_scout_execution_assignment),
        )
        .route(
            "/internal/strategy/daily-diagnostics",
            axum::routing::post(update_daily_strategy_diagnostics),
        )
        .route(
            "/positions/auto-trader/settings",
            axum::routing::put(update_settings),
        )
        .route(
            "/positions/auto-trader/portfolio",
            get(get_portfolio_runtime_state)
                .put(activate_portfolio_revision)
                .post(rollback_portfolio_revision),
        )
        .route("/positions/auto-trader/activity", get(get_activity))
        .route("/internal/monitoring-metrics", get(get_monitoring_metrics))
        .route(
            "/internal/strategy/open-position-counts",
            get(get_strategy_open_position_counts),
        )
        .route(
            "/internal/learning-feedback-queues",
            get(get_learning_feedback_queue_status),
        );
    let router = register_configured_candidate_routes(router).with_state(state);
    (router, socket_api)
}

async fn post_scout_execution_assignment(
    State(state): State<AutoTraderState>,
    Json(assignment): Json<ScoutExecutionAssignment>,
) -> Result<Json<ScoutExecutionAssignmentReceipt>, (StatusCode, String)> {
    submit_scout_execution_assignment(&state, assignment)
        .await
        .map(Json)
}

/// Bind the production assignment handler to an injected durable state for
/// composed offline integration tests. Production continues to register the
/// same handler on its full service router above.
#[cfg(test)]
pub(super) fn scout_assignment_router_for_test(state: AutoTraderState) -> Router {
    Router::new()
        .route(
            "/internal/scout-execution-assignment",
            axum::routing::post(post_scout_execution_assignment),
        )
        .with_state(state)
}

/// Bind candidate loading, gate admission, and observation reads to a caller-
/// supplied durable state for composed offline lifecycle tests. This helper
/// registers the production handlers without exposing the full service router.
#[cfg(test)]
pub(super) fn configured_candidate_router_for_test(state: AutoTraderState) -> Router {
    register_configured_candidate_routes(Router::new()).with_state(state)
}

fn register_configured_candidate_routes(
    router: Router<AutoTraderState>,
) -> Router<AutoTraderState> {
    router
        .route(
            "/internal/strategy/configured-candidates",
            get(get_configured_candidate_registrations)
                .post(publish_approved_candidate_configuration),
        )
        .route(
            "/internal/strategy/configured-candidates/state",
            get(get_configured_candidate_runtime_state),
        )
        .route(
            "/internal/strategy/configured-candidates/frozen",
            get(get_frozen_qepr_candidate_configurations),
        )
        .route(
            "/internal/strategy/configured-candidates/paper-approvals",
            get(get_configured_candidate_paper_approvals),
        )
        .route(
            "/internal/strategy/configured-candidates/rollback",
            axum::routing::post(rollback_approved_candidate_configuration),
        )
        .route(
            "/internal/strategy/configured-candidates/paper-parity-gate",
            axum::routing::post(enable_candidate_paper_parity_gate)
                .put(set_candidate_paper_parity_gate_state),
        )
        .route(
            "/internal/strategy/configured-candidates/observations",
            get(get_configured_candidate_observations),
        )
}

#[cfg(test)]
mod configured_candidate_route_registration_tests {
    use super::*;

    #[test]
    fn configured_candidate_route_set_is_unique_and_constructible() {
        let _router = register_configured_candidate_routes(Router::new());
    }
}

async fn get_learning_feedback_queue_status(
    State(state): State<AutoTraderState>,
) -> axum::Json<serde_json::Value> {
    let settings = state.settings.lock().await;
    let now_ms = current_time_ms();
    let ages = |class: &str| {
        settings
            .feedback_outbox
            .iter()
            .filter_map(|event| {
                let event_class = match event {
                    FeedbackEvent::ScoutOutcome { .. } => "scout_outcome",
                    FeedbackEvent::TradeOutcome { .. } => "trade_outcome",
                };
                if class != "trade_and_scout" && class != event_class {
                    return None;
                }
                let observed_at = match event {
                    FeedbackEvent::ScoutOutcome { observed_at_ms, .. }
                    | FeedbackEvent::TradeOutcome { observed_at_ms, .. } => *observed_at_ms,
                };
                Some(now_ms.saturating_sub(observed_at))
            })
            .max()
    };
    let execution_oldest_age_ms = settings
        .execution_feedback_outbox
        .iter()
        .map(|event| now_ms.saturating_sub(event.observed_at_ms))
        .max();
    axum::Json(serde_json::json!({
        "feedback_capacity": FEEDBACK_OUTBOX_CAPACITY,
        "feedback_depth": settings.feedback_outbox.len(),
        "trade_and_scout_depth": settings.feedback_outbox.len(),
        "trade_and_scout_oldest_age_ms": ages("trade_and_scout"),
        "trade_outcome_depth": settings.feedback_outbox.iter().filter(|event| matches!(event, FeedbackEvent::TradeOutcome { .. })).count(),
        "trade_outcome_oldest_age_ms": ages("trade_outcome"),
        "scout_outcome_depth": settings.feedback_outbox.iter().filter(|event| matches!(event, FeedbackEvent::ScoutOutcome { .. })).count(),
        "scout_outcome_oldest_age_ms": ages("scout_outcome"),
        "execution_depth": settings.execution_feedback_outbox.len(),
        "execution_oldest_age_ms": execution_oldest_age_ms,
        "profile_registration_depth": settings.profile_registration_outbox.len(),
        "profile_registration_oldest_age_ms": settings.profile_registration_outbox.iter().filter_map(|item| settings.profile_registration_enqueued_at_ms.get(&item.profile.profile_id)).map(|queued_at| now_ms.saturating_sub(*queued_at)).max(),
        "profile_registration_missing_enqueue_time_count": settings.profile_registration_outbox.iter().filter(|item| !settings.profile_registration_enqueued_at_ms.contains_key(&item.profile.profile_id)).count(),
        "lifecycle": settings.learning_feedback_stats.clone(),
    }))
}

enum FeedbackDeliveryResult {
    Acknowledged,
    Rejected { status: u16, reason: String },
    TransientError { reason: String },
}

#[derive(Debug, PartialEq, Eq)]
enum FeedbackDeliveryOutcome {
    Acknowledged,
    PermanentRejection { status: u16, reason: String },
    Retained,
}

fn is_permanent_learning_rejection(status: u16) -> bool {
    matches!(status, 400 | 413 | 422)
}

fn bounded_feedback_reason(reason: String) -> String {
    reason.chars().take(512).collect()
}

fn apply_feedback_delivery_stats(
    stats: &mut LearningFeedbackQueueStats,
    result: FeedbackDeliveryResult,
    now_ms: u64,
) {
    match result {
        FeedbackDeliveryResult::Acknowledged => {
            stats.acknowledged = stats.acknowledged.saturating_add(1);
        }
        FeedbackDeliveryResult::Rejected { status, reason } => {
            stats.rejected = stats.rejected.saturating_add(1);
            stats.latest_reason = Some(bounded_feedback_reason(format!("HTTP {status}: {reason}")));
            stats.latest_reason_at_ms = Some(now_ms);
        }
        FeedbackDeliveryResult::TransientError { reason } => {
            stats.transient_errors = stats.transient_errors.saturating_add(1);
            stats.latest_reason = Some(bounded_feedback_reason(reason));
            stats.latest_reason_at_ms = Some(now_ms);
        }
    }
}

async fn record_feedback_attempt(state: &AutoTraderState, class: &str) {
    let mut settings = state.settings.lock().await;
    let stats = settings
        .learning_feedback_stats
        .entry(class.to_owned())
        .or_default();
    stats.attempts = stats.attempts.saturating_add(1);
    stats.last_attempt_at_ms = Some(current_time_ms());
    drop(settings);
    request_feedback_stats_persist_if_due(state);
}

async fn record_feedback_delivery(
    state: &AutoTraderState,
    class: &str,
    result: FeedbackDeliveryResult,
) {
    let mut settings = state.settings.lock().await;
    let stats = settings
        .learning_feedback_stats
        .entry(class.to_owned())
        .or_default();
    apply_feedback_delivery_stats(stats, result, current_time_ms());
    drop(settings);
    request_feedback_stats_persist_if_due(state);
}

async fn record_feedback_terminal_drop(
    state: &AutoTraderState,
    class: &str,
    reason: &str,
    drop_kind: FeedbackTerminalDropKind,
) {
    let mut settings = state.settings.lock().await;
    let stats = settings
        .learning_feedback_stats
        .entry(class.to_owned())
        .or_default();
    apply_feedback_terminal_drop_stats(stats, reason, drop_kind, current_time_ms());
    drop(settings);
    request_feedback_stats_persist_if_due(state);
}

const LEARNING_FEEDBACK_STATS_PERSIST_INTERVAL: Duration = Duration::from_secs(60);

fn feedback_stats_checkpoint_is_due(
    last_requested: &mut Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    if last_requested
        .is_some_and(|last| now.duration_since(last) < LEARNING_FEEDBACK_STATS_PERSIST_INTERVAL)
    {
        return false;
    }
    *last_requested = Some(now);
    true
}

fn request_feedback_stats_persist_if_due(state: &AutoTraderState) {
    let now = std::time::Instant::now();
    let due = {
        let mut last_requested = state
            .learning_feedback_stats_last_checkpoint_requested_at
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        feedback_stats_checkpoint_is_due(&mut last_requested, now)
    };
    if due {
        let _ = request_settings_persist(state);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FeedbackTerminalDropKind {
    EvictedOldest,
    OutcomeCapacity,
    PermanentRejection,
}

fn apply_feedback_terminal_drop_stats(
    stats: &mut LearningFeedbackQueueStats,
    reason: &str,
    drop_kind: FeedbackTerminalDropKind,
    now_ms: u64,
) {
    stats.terminal_drops = stats.terminal_drops.saturating_add(1);
    match drop_kind {
        FeedbackTerminalDropKind::EvictedOldest => {
            stats.evicted_oldest = stats.evicted_oldest.saturating_add(1);
        }
        FeedbackTerminalDropKind::OutcomeCapacity => {
            stats.outcome_capacity_rejections = stats.outcome_capacity_rejections.saturating_add(1);
        }
        FeedbackTerminalDropKind::PermanentRejection => {
            stats.permanent_rejections = stats.permanent_rejections.saturating_add(1);
        }
    }
    stats.latest_reason = Some(bounded_feedback_reason(reason.to_owned()));
    stats.latest_reason_at_ms = Some(now_ms);
}

async fn deliver_learning_payload(
    state: &AutoTraderState,
    class: &str,
    path: &str,
    payload: serde_json::Value,
) -> FeedbackDeliveryOutcome {
    record_feedback_attempt(state, class).await;
    match crate::service_rpc::learning_request(
        strategy::ScoutWorkerHttpMethod::Post,
        path,
        Some(payload),
    )
    .await
    {
        Ok(response) if (200..300).contains(&response.status) => {
            record_feedback_delivery(state, class, FeedbackDeliveryResult::Acknowledged).await;
            FeedbackDeliveryOutcome::Acknowledged
        }
        Ok(response) => {
            let status = response.status;
            let reason = response.body.to_string();
            record_feedback_delivery(
                state,
                class,
                FeedbackDeliveryResult::Rejected {
                    status,
                    reason: reason.clone(),
                },
            )
            .await;
            crate::service_log!(
                "WARN",
                "Learning rejected {class} with status {status}: {reason}"
            );
            if is_permanent_learning_rejection(status) {
                FeedbackDeliveryOutcome::PermanentRejection { status, reason }
            } else {
                FeedbackDeliveryOutcome::Retained
            }
        }
        Err(error) => {
            let reason = error.to_string();
            record_feedback_delivery(
                state,
                class,
                FeedbackDeliveryResult::TransientError {
                    reason: reason.clone(),
                },
            )
            .await;
            crate::service_log!("WARN", "Learning delivery for {class} failed: {reason}");
            FeedbackDeliveryOutcome::Retained
        }
    }
}

fn feedback_event_id(event: &FeedbackEvent) -> &str {
    match event {
        FeedbackEvent::ScoutOutcome { event_id, .. }
        | FeedbackEvent::TradeOutcome { event_id, .. } => event_id,
    }
}

fn feedback_event_ids_after_committed_startup_snapshot(
    settings: &Settings,
    snapshot_committed: bool,
) -> BTreeSet<String> {
    if !snapshot_committed {
        return BTreeSet::new();
    }
    settings
        .feedback_outbox
        .iter()
        .map(feedback_event_id)
        .filter(|event_id| !event_id.is_empty())
        .map(str::to_owned)
        .collect()
}

async fn ensure_feedback_event_durable(
    state: &AutoTraderState,
    event_id: &str,
) -> Result<bool, (StatusCode, String)> {
    if state
        .durable_feedback_event_ids
        .lock()
        .await
        .contains(event_id)
    {
        return Ok(false);
    }
    request_settings_persist(state)?;
    persist_settings_snapshot_durable(state).await?;
    state
        .durable_feedback_event_ids
        .lock()
        .await
        .insert(event_id.to_owned());
    Ok(true)
}

#[cfg(test)]
mod durable_feedback_event_tests {
    use super::*;

    #[test]
    fn feedback_diagnostic_checkpoints_are_limited_to_one_per_minute() {
        let start = std::time::Instant::now();
        let mut last_requested = None;
        assert!(feedback_stats_checkpoint_is_due(&mut last_requested, start));
        assert!(!feedback_stats_checkpoint_is_due(
            &mut last_requested,
            start + Duration::from_secs(59)
        ));
        assert!(feedback_stats_checkpoint_is_due(
            &mut last_requested,
            start + Duration::from_secs(60)
        ));
    }

    #[tokio::test]
    async fn canonical_feedback_is_committed_once_before_first_delivery() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "auto-trader-durable-feedback-{}-{nonce}.sqlite",
            std::process::id(),
        ));
        let mut state = benchmark_snapshot_state(Settings::default());
        state.settings_path = path.clone();
        let event = FeedbackEvent::TradeOutcome {
            event_id: "trade:durable-before-send".into(),
            schema_version: Some(1),
            trade_id: Some("trade-v1".into()),
            opportunity_id: Some("opportunity-v1".into()),
            episode_id: Some("episode-v1".into()),
            profile_hash: None,
            profile_version: Some(4),
            execution_mode: Some("paper".into()),
            entry_policy: Some("strict".into()),
            source: Some("auto_trader_entry_reservation".into()),
            observed_at_ms: 2,
            learning_context: None,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "derived-profile".into(),
            entry_profile_id: Some("entry-profile".into()),
            parameters: BTreeMap::new(),
            specs: vec![],
            scout: false,
            realized_pnl_usd: 1.0,
            net_return_percent: 1.0,
            threshold_observations: vec![],
            replay_context: None,
        };
        state.settings.lock().await.feedback_outbox.push(event);

        assert!(
            ensure_feedback_event_durable(&state, "trade:durable-before-send")
                .await
                .unwrap()
        );
        assert!(
            !ensure_feedback_event_durable(&state, "trade:durable-before-send")
                .await
                .unwrap()
        );
        let restored = read_settings_database(&path).unwrap().unwrap();
        assert!(
            feedback_event_ids_after_committed_startup_snapshot(&restored, true)
                .contains("trade:durable-before-send")
        );
        assert!(feedback_event_ids_after_committed_startup_snapshot(&restored, false).is_empty());
        let Some(FeedbackEvent::TradeOutcome {
            trade_id,
            opportunity_id,
            episode_id,
            profile_version,
            entry_profile_id,
            ..
        }) = restored.feedback_outbox.first()
        else {
            panic!("canonical feedback was not committed before delivery")
        };
        assert_eq!(trade_id.as_deref(), Some("trade-v1"));
        assert_eq!(opportunity_id.as_deref(), Some("opportunity-v1"));
        assert_eq!(episode_id.as_deref(), Some("episode-v1"));
        assert_eq!(*profile_version, Some(4));
        assert_eq!(entry_profile_id.as_deref(), Some("entry-profile"));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
