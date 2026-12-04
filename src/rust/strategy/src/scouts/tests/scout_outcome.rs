#[cfg(test)]
mod scout_outcome_tests {
    use super::*;
    use std::collections::BTreeSet;

    fn spec() -> ParameterSpec {
        ParameterSpec {
            key: "minimum_momentum".into(),
            label: "Minimum momentum".into(),
            default: 0.5,
            min: 0.0,
            max: 1.0,
            step: 0.1,
            unit: "rate".into(),
            learning_direction: 1.0,
        }
    }

    fn outcome(id: &str, net: f64) -> ScoutOutcomeRequest {
        ScoutOutcomeRequest {
            decision_id: id.into(),
            source_insight_event_id: Some("insights-event:paired-source".into()),
            learning_context: "scout:BTC:trade:scenario:strategy".into(),
            simulated_net_pnl_usd: net,
            net_return_percent: net,
            signal_timestamp_ms: scout_now_ms().saturating_sub(100),
            evaluated_timestamp_ms: scout_now_ms(),
            market_regime: Some("trend".into()),
            taker_fee_rate: 0.001,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            source_profile_id: Some("active-profile-btc-v4".into()),
            source_profile_version: Some(4),
            horizon_seconds: None,
            structure_attribution: None,
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            structure_observation: None,
            structure_observation_disposition: None,
            executable_arm_evidence: None,
            strategy_parameters: BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            exit_scenario: "strategy".into(),
            sample_group_id: "batch".into(),
            scout_parameter_key: None,
            scout_parameter_value: None,
            scout_parameter_profile_symbol: None,
            scout_comparison_id: None,
            scout_comparison_ids: Vec::new(),
            scout_comparison_zero_sides: Vec::new(),
            scout_comparison_role: None,
            scout_comparison_zero_role: None,
            scout_comparison_parameter_key: None,
            scout_comparison_parameter_value: None,
            scout_comparison_parameter_profile_symbol: None,
            strategy_parameter_specs: vec![spec()],
        }
    }

    #[test]
    fn validates_probe_bounds_and_builds_profile_attribution() {
        let mut sample = outcome("probe", 1.25);
        sample.scout_parameter_key = Some("minimum_momentum".into());
        sample.scout_parameter_value = Some(0.7);
        let tested = validate_scout_outcome(&sample).unwrap();
        let FeedbackEvent::ScoutOutcome {
            source_insight_event_id,
            parameters,
            specs,
            learning_context,
            net_return_percent,
            market_regime,
            ..
        } = outcome_event(&sample, &tested)
        else {
            panic!()
        };
        assert_eq!(parameters["minimum_momentum"], 0.7);
        assert_eq!(
            source_insight_event_id.as_deref(),
            Some("insights-event:paired-source")
        );
        assert_eq!(specs.len(), 1);
        assert_eq!(learning_context.as_deref(), Some("scout:BTC:trade"));
        assert_eq!(market_regime.as_deref(), Some("trend"));
        assert_eq!(net_return_percent, 1.25);
        let FeedbackEvent::ScoutOutcome {
            source_profile_id,
            source_profile_version,
            horizon_seconds,
            ..
        } = outcome_event(&outcome("lineage", 0.2), &BTreeMap::new())
        else {
            panic!()
        };
        assert_eq!(source_profile_id.as_deref(), Some("active-profile-btc-v4"));
        assert_eq!(source_profile_version, Some(4));
        assert_eq!(horizon_seconds, None);
        sample.scout_parameter_value = Some(0.75);
        assert!(validate_scout_outcome(&sample).is_err());
        sample.scout_parameter_value = Some(0.7);
        sample.market_regime = Some("risk-on".into());
        assert!(validate_scout_outcome(&sample).is_err());
    }

    #[test]
    fn structure_attribution_and_policy_reference_survive_outcome_restart_serde() {
        let mut sample = outcome("structure-restart", 0.25);
        sample.structure_attribution = Some(strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "sfp".into(),
            detector_version: "v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: format!("sha256:{}", "a".repeat(64)),
            parameters: None,
            opportunity_cluster_id: "cluster-1".into(),
            arm_role: "context".into(),
            context: Some(strategies::StructureAttributionContext {
                timeframe: Some("1m".into()),
                direction: Some("bullish".into()),
                market_regime: Some("trend".into()),
                horizon_seconds: Some(60),
                ..Default::default()
            }),
        });
        sample.structure_policy_reference = Some(strategies::StructurePolicyReference {
            policy_id: "structure-policy-1".into(),
            policy_version: 3,
            policy_hash: format!("sha256:{}", "b".repeat(64)),
            profile_id: "active-profile-btc-v4".into(),
            profile_version: 4,
        });
        sample.structure_evidence_disposition = Some("incomplete".into());
        sample.structure_observation = Some(serde_json::json!({
            "schema_version":"structure_observation:v1",
            "catalogue_id":"REV-2BAR",
            "detector_id":"REV-2BAR:v1",
            "detector_version":"REV-2BAR:v1",
            "variant_id":"default",
            "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "opportunity_cluster_id":null,
            "observed_at_ms":100,
            "occurred_at_ms":80,
            "detected_at_ms":90,
            "confirmed_at_ms":95,
            "expiry_at_ms":200,
            "source_projection":{
                "catalogue_id":"REV-2BAR",
                "detector_id":"REV-2BAR:v1",
                "detector_version":"REV-2BAR:v1",
                "variant_id":"default",
                "parameters_sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "opportunity_cluster_id":null,
                "observed_at_ms":100,
                "occurred_at_ms":80,
                "detected_at_ms":90,
                "confirmed_at_ms":95,
                "expiry_at_ms":200,
                "opportunity_identity_version":0,
                "availability":"available",
                "market_stream_status":"continuous",
                "result":"match"
            }
        }));
        sample.structure_observation_disposition = Some("incomplete".into());
        let encoded = serde_json::to_vec(&sample).unwrap();
        let restored: ScoutOutcomeRequest = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(restored.structure_attribution, sample.structure_attribution);
        assert_eq!(
            restored.structure_policy_reference,
            sample.structure_policy_reference
        );
        assert_eq!(
            restored.structure_evidence_disposition.as_deref(),
            Some("incomplete")
        );
        assert_eq!(restored.structure_observation, sample.structure_observation);
        assert_eq!(
            restored.structure_observation_disposition.as_deref(),
            Some("incomplete")
        );

        let FeedbackEvent::ScoutOutcome {
            structure_attribution,
            structure_evidence_disposition,
            structure_observation,
            structure_observation_disposition,
            ..
        } = outcome_event(&restored, &BTreeMap::new())
        else {
            panic!()
        };
        assert_eq!(structure_attribution, sample.structure_attribution);
        assert_eq!(
            structure_evidence_disposition.as_deref(),
            Some("incomplete")
        );
        assert_eq!(structure_observation, sample.structure_observation);
        assert_eq!(
            structure_observation_disposition.as_deref(),
            Some("incomplete")
        );

        let event = outcome_event(&restored, &BTreeMap::new());
        let durable_receipt: FeedbackEvent =
            serde_json::from_value(serde_json::to_value(&event).unwrap()).unwrap();
        let FeedbackEvent::ScoutOutcome {
            structure_observation,
            structure_observation_disposition,
            ..
        } = durable_receipt
        else {
            panic!()
        };
        assert_eq!(structure_observation, sample.structure_observation);
        assert_eq!(
            structure_observation_disposition.as_deref(),
            Some("incomplete")
        );

        let mut legacy_wire: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        legacy_wire
            .as_object_mut()
            .unwrap()
            .remove("structure_observation");
        legacy_wire
            .as_object_mut()
            .unwrap()
            .remove("structure_observation_disposition");
        let legacy: ScoutOutcomeRequest = serde_json::from_value(legacy_wire).unwrap();
        assert!(legacy.structure_observation.is_none());
        assert!(legacy.structure_observation_disposition.is_none());
    }

    #[test]
    fn independent_horizon_event_retains_source_profile_and_exact_horizon() {
        let mut sample = outcome("horizon", 0.2);
        sample.exit_scenario = "horizon-300".into();
        sample.horizon_seconds = Some(300);
        sample.learning_context =
            "scout:live:live-momentum:BTC-USDT:bullish:legacy:trend:profile:active-profile-btc-v4:trade"
                .into();
        let tested = validate_scout_outcome(&sample).unwrap();
        let FeedbackEvent::ScoutOutcome {
            source_insight_event_id,
            source_profile_id,
            source_profile_version,
            horizon_seconds,
            learning_context,
            comparison,
            ..
        } = outcome_event(&sample, &tested)
        else {
            panic!()
        };
        assert_eq!(
            source_insight_event_id.as_deref(),
            Some("insights-event:paired-source")
        );
        assert_eq!(source_profile_id.as_deref(), Some("active-profile-btc-v4"));
        assert_eq!(source_profile_version, Some(4));
        assert_eq!(horizon_seconds, Some(300));
        assert_eq!(
            learning_context.as_deref(),
            Some("scout:v1:long:trend:BTC-USDT:live-momentum:trade")
        );
        assert_eq!(comparison, strategies::ScoutComparisonMetadata::Independent);

        sample.horizon_seconds = Some(900);
        assert!(validate_scout_outcome(&sample).is_err());
        sample.horizon_seconds = None;
        sample.source_profile_version = None;
        assert!(validate_scout_outcome(&sample).is_err());
    }

    #[test]
    fn scout_outcomes_reject_non_allowlisted_symbols_and_profiles() {
        let mut sample = outcome("off-list-symbol", 1.25);
        sample.symbol = "MON-USDT".into();
        assert!(validate_scout_outcome(&sample).is_err());

        let mut profile_mismatch = outcome("off-list-profile", 1.25);
        profile_mismatch.scout_parameter_profile_symbol = Some("MON-USDT".into());
        assert!(validate_scout_outcome(&profile_mismatch).is_err());

        let mut invalid_source_event = outcome("invalid-source-event", 1.25);
        invalid_source_event.source_insight_event_id = Some("insights:\ninvalid".into());
        assert!(validate_scout_outcome(&invalid_source_event).is_err());
    }

    #[test]
    fn paired_baseline_emits_its_exact_profile_return_for_live_evidence() {
        let mut baseline = outcome("baseline", 0.4);
        baseline.scout_comparison_id = Some("cmp".into());
        baseline.scout_comparison_role = Some("baseline".into());
        let event = learning_outcome_event(&baseline, &BTreeMap::new()).unwrap();
        let FeedbackEvent::ScoutOutcome {
            symbol,
            strategy,
            profile_id,
            parameters,
            comparison,
            learning_context,
            net_return_percent,
            market_regime,
            ..
        } = event
        else {
            panic!()
        };
        assert_eq!(symbol, "BTC-USDT");
        assert_eq!(strategy, "live-momentum");
        assert_eq!(
            profile_id,
            strategies::profile_id("BTC-USDT", "live-momentum", &baseline.strategy_parameters)
        );
        assert_eq!(parameters, baseline.strategy_parameters);
        assert_eq!(comparison, strategies::ScoutComparisonMetadata::Independent);
        assert_eq!(learning_context.as_deref(), Some("scout:BTC:trade"));
        assert_eq!(market_regime.as_deref(), Some("trend"));
        assert_eq!(net_return_percent, 0.4);

        baseline.exit_scenario = "tight".into();
        assert!(learning_outcome_event(&baseline, &BTreeMap::new()).is_none());

        baseline.exit_scenario = "strategy".into();
        baseline.scout_parameter_key = Some("minimum_momentum".into());
        baseline.scout_parameter_value = Some(0.7);
        assert!(
            learning_outcome_event(
                &baseline,
                &BTreeMap::from([("minimum_momentum".into(), 0.7)])
            )
            .is_none()
        );
    }

    #[test]
    fn paired_feedback_is_variant_minus_baseline_and_keeps_variant_profile() {
        let mut baseline = outcome("baseline", 0.4);
        baseline.scout_comparison_id = Some("cmp".into());
        baseline.scout_comparison_role = Some("baseline".into());
        baseline.strategy_parameter_specs.clear();
        let mut variant = outcome("variant", 1.1);
        variant.scout_comparison_id = Some("cmp".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        let event = paired_event("cmp", &baseline, &variant).unwrap();
        let FeedbackEvent::ScoutOutcome {
            event_id,
            source_insight_event_id,
            comparison,
            parameters,
            baseline_parameters,
            specs,
            learning_context,
            net_return_percent,
            market_regime,
            ..
        } = event
        else {
            panic!()
        };
        assert_eq!(event_id, "scout-comparison:cmp");
        assert_eq!(
            source_insight_event_id.as_deref(),
            Some("insights-event:paired-source")
        );
        assert_eq!(
            comparison,
            strategies::ScoutComparisonMetadata::Paired {
                group_id: "cmp".into(),
                horizon_seconds: None,
            }
        );
        assert_eq!(parameters["minimum_momentum"], 0.7);
        assert_eq!(baseline_parameters["minimum_momentum"], 0.5);
        assert_eq!(specs.len(), 1);
        assert!(learning_context.is_none());
        assert!((net_return_percent - 0.7).abs() < 1e-9);
        assert_eq!(market_regime.as_deref(), Some("trend"));
    }

    #[test]
    fn paired_entry_threshold_outcome_keeps_exact_profile_version_and_full_parameter_map() {
        let parameter_key = "minimum_momentum_trend";
        let parameter_spec = ParameterSpec {
            key: parameter_key.into(),
            label: "Momentum threshold in trending markets".into(),
            default: 0.005,
            min: 0.0,
            max: 0.02,
            step: 0.001,
            unit: "percent".into(),
            learning_direction: -1.0,
        };
        let baseline_parameters = BTreeMap::from([
            ("minimum_momentum_trend".into(), 0.005),
            ("minimum_momentum_range".into(), 0.004),
            ("minimum_momentum_volatile".into(), 0.006),
            ("minimum_signal_strength".into(), 0.3),
        ]);
        let mut baseline = outcome("entry-threshold-baseline", 0.4);
        baseline.strategy_parameters = baseline_parameters.clone();
        baseline.scout_comparison_id = Some("entry-threshold-cmp".into());
        baseline.scout_comparison_role = Some("baseline".into());

        let mut variant = outcome("entry-threshold-variant", 0.9);
        variant.strategy_parameters = baseline_parameters.clone();
        variant
            .strategy_parameters
            .insert(parameter_key.into(), 0.006);
        variant.strategy_parameter_specs = vec![parameter_spec.clone()];
        variant.scout_comparison_id = Some("entry-threshold-cmp".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some(parameter_key.into());
        variant.scout_parameter_value = Some(0.006);
        variant.scout_parameter_profile_symbol = Some("BTC-USDT".into());

        let event = paired_event("entry-threshold-cmp", &baseline, &variant).unwrap();
        let FeedbackEvent::ScoutOutcome {
            source_profile_id,
            source_profile_version,
            profile_id,
            parameters,
            baseline_parameters: tested_baseline,
            specs,
            comparison,
            ..
        } = event
        else {
            panic!()
        };
        assert_eq!(source_profile_id.as_deref(), Some("active-profile-btc-v4"));
        assert_eq!(source_profile_version, Some(4));
        assert_eq!(parameters[parameter_key], 0.006);
        assert_eq!(parameters["minimum_momentum_range"], 0.004);
        assert_eq!(parameters["minimum_momentum_volatile"], 0.006);
        assert_eq!(parameters["minimum_signal_strength"], 0.3);
        assert_eq!(tested_baseline[parameter_key], 0.005);
        assert_eq!(specs, vec![parameter_spec]);
        assert_eq!(
            profile_id,
            strategies::profile_id("BTC-USDT", "live-momentum", &parameters)
        );
        assert!(matches!(
            comparison,
            strategies::ScoutComparisonMetadata::Paired { .. }
        ));
    }

    #[test]
    fn paired_feedback_rejects_outcomes_from_different_regimes() {
        let mut baseline = outcome("baseline-regime", 0.4);
        baseline.scout_comparison_id = Some("cmp-regime".into());
        baseline.scout_comparison_role = Some("baseline".into());
        let mut variant = outcome("variant-regime", 1.1);
        variant.scout_comparison_id = Some("cmp-regime".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        variant.market_regime = Some("range".into());

        assert!(paired_event("cmp-regime", &baseline, &variant).is_none());
    }

    #[test]
    fn paired_horizon_feedback_uses_one_opportunity_group_and_unique_event_id() {
        let mut baseline = outcome("baseline", 0.4);
        baseline.scout_comparison_id = Some("cmp".into());
        baseline.scout_comparison_role = Some("baseline".into());
        let mut variant = outcome("variant", 1.1);
        variant.scout_comparison_id = Some("cmp".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        let raw_context =
            "scout:live:live-momentum:BTC-USDT:bearish:legacy:trend:profile:momentum-v1:scenario";
        baseline.learning_context = raw_context.into();
        variant.learning_context = raw_context.into();

        let tested = validate_scout_outcome(&variant).unwrap();
        assert!(tested.contains_key("minimum_momentum"));
        let mut wrong_version = variant.clone();
        wrong_version.source_profile_version = Some(5);
        assert!(paired_event("cmp", &baseline, &wrong_version).is_none());
        let mut event_ids = BTreeSet::new();
        for horizon_seconds in [60, 300] {
            let scenario = format!("horizon-{horizon_seconds}");
            baseline.exit_scenario = scenario.clone();
            variant.exit_scenario = scenario.clone();
            let comparison_id = format!("cmp|scenario:{scenario}");
            let FeedbackEvent::ScoutOutcome {
                event_id,
                comparison,
                learning_context,
                ..
            } = paired_event(&comparison_id, &baseline, &variant).unwrap()
            else {
                panic!()
            };
            assert_eq!(event_id, format!("scout-comparison:{comparison_id}"));
            assert!(event_ids.insert(event_id));
            assert_eq!(
                learning_context.as_deref(),
                Some("scout:v1:short:trend:BTC-USDT:live-momentum:trade")
            );
            assert_eq!(
                comparison,
                strategies::ScoutComparisonMetadata::Paired {
                    group_id: "cmp".into(),
                    horizon_seconds: Some(horizon_seconds),
                }
            );
        }
        assert_eq!(event_ids.len(), 2);
    }

    #[test]
    fn paired_feedback_normalizes_only_known_directions_and_explicit_regimes() {
        for (raw_direction, expected_direction) in [("bullish", "long"), ("bearish", "short")] {
            let raw_context = format!(
                "scout:live:live-momentum:BTC-USDT:{raw_direction}:legacy:trend:profile:momentum-v1:scenario"
            );
            let expected_context =
                format!("scout:v1:{expected_direction}:trend:BTC-USDT:live-momentum:trade");
            assert_eq!(
                canonical_paired_learning_context(
                    &raw_context,
                    Some("trend"),
                    "BTC-USDT",
                    "live-momentum",
                )
                .as_deref(),
                Some(expected_context.as_str())
            );
        }

        let valid_raw =
            "scout:live:live-momentum:BTC-USDT:bullish:legacy:trend:profile:momentum-v1:scenario";
        assert!(
            canonical_paired_learning_context(valid_raw, None, "BTC-USDT", "live-momentum",)
                .is_none()
        );
        assert!(
            canonical_paired_learning_context(
                valid_raw,
                Some("unknown"),
                "BTC-USDT",
                "live-momentum",
            )
            .is_none()
        );
        assert!(
            canonical_paired_learning_context(
                "scout:BTC:trade:scenario:strategy",
                Some("trend"),
                "BTC-USDT",
                "live-momentum",
            )
            .is_none()
        );
        assert!(canonical_paired_learning_context(
            "scout:live:live-momentum:BTC-USDT:neutral:legacy:trend:profile:momentum-v1:scenario",
            Some("trend"),
            "BTC-USDT",
            "live-momentum",
        )
        .is_none());
    }

    #[test]
    fn paired_feedback_rejects_different_opportunities() {
        let baseline = outcome("baseline", 0.4);
        let mut variant = outcome("variant", 1.1);
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        assert!(paired_event("cmp", &baseline, &variant).is_some());
        variant.learning_context = "scout:other:trade:scenario:strategy".into();
        assert!(paired_event("cmp", &baseline, &variant).is_none());
        variant.learning_context = baseline.learning_context.clone();
        variant.symbol = "ETH-USDT".into();
        assert!(paired_event("cmp", &baseline, &variant).is_none());
        variant.symbol = baseline.symbol.clone();
        variant.source_insight_event_id = Some("insights-event:other-source".into());
        assert!(paired_event("cmp", &baseline, &variant).is_none());
        variant.source_insight_event_id = None;
        assert!(paired_event("cmp", &baseline, &variant).is_none());
    }

    #[test]
    fn legacy_pair_without_both_source_events_fails_closed() {
        let mut pair = ScoutPair {
            legacy_baseline_return_percent: Some(0.4),
            legacy_learning_key: "paired_probe:BTC-USDT:live-momentum:minimum_momentum:0.70000000"
                .into(),
            ..ScoutPair::default()
        };
        let mut variant = outcome("new-variant", 1.1);
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        variant.scout_parameter_profile_symbol = Some("BTC-USDT".into());
        variant.scout_comparison_id = Some("legacy-cmp".into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_comparison_parameter_key = Some("minimum_momentum".into());
        variant.scout_comparison_parameter_value = Some(0.7);
        pair.variant = Some(variant.clone());
        assert!(paired_event_with_legacy_side("legacy-cmp", &pair, &variant).is_none());
    }

    #[test]
    fn startup_reconciles_legacy_pair_keys_only_with_exact_provenance() {
        let comparison_id = "legacy-split";
        let mut baseline = outcome("baseline", 0.4);
        baseline.scout_comparison_id = Some(comparison_id.into());
        baseline.scout_comparison_role = Some("baseline".into());
        let mut variant = outcome("variant", 1.1);
        variant.scout_comparison_id = Some(comparison_id.into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);

        let mut state = PersistedState::default();
        state.pairs.insert(
            comparison_id.into(),
            ScoutPair {
                baseline: Some(baseline.clone()),
                updated_at_ms: scout_now_ms(),
                ..ScoutPair::default()
            },
        );
        state.pairs.insert(
            format!("{comparison_id}|scenario:strategy"),
            ScoutPair {
                variant: Some(variant.clone()),
                updated_at_ms: scout_now_ms(),
                ..ScoutPair::default()
            },
        );
        let changes = reconcile_and_expire_scout_pairs(&mut state, scout_now_ms());
        assert!(changes.contains(&comparison_id.to_owned()));
        assert!(state.pairs.is_empty());
        let ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome {
            comparison: strategies::ScoutComparisonMetadata::Paired { .. },
            ..
        }) = &state.outbox[0]
        else {
            panic!("the provenance-complete legacy pair should become paired feedback");
        };

        let mut mismatched = PersistedState::default();
        let mut wrong_variant = variant;
        wrong_variant.scout_comparison_id = Some("different-id".into());
        mismatched.pairs.insert(
            comparison_id.into(),
            ScoutPair {
                baseline: Some(baseline),
                updated_at_ms: scout_now_ms(),
                ..ScoutPair::default()
            },
        );
        mismatched.pairs.insert(
            format!("{comparison_id}|scenario:strategy"),
            ScoutPair {
                variant: Some(wrong_variant),
                updated_at_ms: scout_now_ms(),
                ..ScoutPair::default()
            },
        );
        reconcile_and_expire_scout_pairs(&mut mismatched, scout_now_ms());
        assert_eq!(mismatched.pairs.len(), 2);
        assert!(mismatched.outbox.is_empty());
    }

    #[test]
    fn expired_baseline_cannot_pair_with_a_new_variant() {
        let now = scout_now_ms();
        let comparison_id = "aged-comparison";
        let mut baseline = outcome("old-baseline", 0.4);
        baseline.scout_comparison_id = Some(comparison_id.into());
        baseline.scout_comparison_role = Some("baseline".into());
        let mut state = PersistedState::default();
        state.pairs.insert(
            format!("{comparison_id}|scenario:strategy"),
            ScoutPair {
                baseline: Some(baseline),
                updated_at_ms: now.saturating_sub(SCOUT_COMPARISON_TTL_MS + 1),
                ..ScoutPair::default()
            },
        );

        let mut variant = outcome("new-variant", 1.1);
        variant.evaluated_timestamp_ms = now;
        variant.scout_comparison_id = Some(comparison_id.into());
        variant.scout_comparison_role = Some("variant".into());
        variant.scout_parameter_key = Some("minimum_momentum".into());
        variant.scout_parameter_value = Some(0.7);
        record_paired_scout_outcome(&mut state, &variant);

        assert_eq!(state.expired_scout_comparison_pairs, 1);
        assert_eq!(state.pairs.len(), 1);
        let pair = state.pairs.values().next().unwrap();
        assert!(pair.baseline.is_none());
        assert!(pair.variant.is_some());
        assert!(
            state.outbox.is_empty(),
            "an expired baseline must never produce Learning feedback"
        );
    }

    #[test]
    fn scout_status_reports_unmatched_and_expired_comparison_counts() {
        let mut state = PersistedState::default();
        let mut baseline = outcome("orphan", 0.4);
        baseline.scout_comparison_role = Some("baseline".into());
        state.pairs.insert(
            "orphan|scenario:strategy".into(),
            ScoutPair {
                baseline: Some(baseline),
                updated_at_ms: scout_now_ms(),
                ..ScoutPair::default()
            },
        );
        state.expired_scout_comparison_pairs = 3;
        let (unmatched_pairs, unmatched_outcomes) = scout_comparison_unmatched_counts(&state);
        assert_eq!(unmatched_pairs, 1);
        assert_eq!(unmatched_outcomes, 1);
        assert_eq!(state.expired_scout_comparison_pairs, 3);
    }

    #[tokio::test]
    async fn service_startup_persists_expiry_of_idle_comparison_pairs() {
        let path = std::env::temp_dir().join(format!(
            "scout-pair-expiry-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let mut state = PersistedState::default();
        state.pairs.insert(
            "idle|scenario:strategy".into(),
            ScoutPair {
                baseline: Some(outcome("old-baseline", 0.2)),
                updated_at_ms: scout_now_ms().saturating_sub(SCOUT_COMPARISON_TTL_MS + 1),
                ..ScoutPair::default()
            },
        );
        persist_scout_state(&path, &state, &["pairs"]).unwrap();

        let router = router_with_state(path.clone(), strategies::Strategy::LiveMomentum);
        drop(router);
        let loaded = load_scout_state(&path).unwrap();
        assert!(loaded.pairs.is_empty());

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn ineligible_variant_can_pair_as_zero_with_variant_metadata_from_baseline() {
        let mut baseline = outcome("baseline", 0.8);
        baseline.scout_comparison_id = Some("cmp-zero".into());
        baseline.scout_comparison_role = Some("baseline".into());
        baseline.scout_comparison_zero_role = Some("variant".into());
        baseline.scout_comparison_parameter_key = Some("minimum_momentum".into());
        baseline.scout_comparison_parameter_value = Some(0.7);
        baseline.scout_comparison_parameter_profile_symbol = Some("BTC-USDT".into());
        let mut variant_zero = baseline.clone();
        variant_zero.decision_id = "synthetic-zero".into();
        variant_zero.scout_comparison_role = Some("variant".into());
        variant_zero.scout_comparison_zero_role = None;
        variant_zero.scout_parameter_key = variant_zero.scout_comparison_parameter_key.clone();
        variant_zero.scout_parameter_value = variant_zero.scout_comparison_parameter_value;
        variant_zero.scout_parameter_profile_symbol = variant_zero
            .scout_comparison_parameter_profile_symbol
            .clone();
        variant_zero.net_return_percent = 0.0;
        let event = paired_event("cmp-zero", &baseline, &variant_zero).unwrap();
        let FeedbackEvent::ScoutOutcome {
            parameters,
            net_return_percent,
            ..
        } = event
        else {
            panic!()
        };
        assert_eq!(parameters["minimum_momentum"], 0.7);
        assert!((net_return_percent + 0.8).abs() < 1e-9);
    }

    #[test]
    fn one_baseline_outcome_emits_zero_side_feedback_for_a_rejected_variant() {
        let mut baseline = outcome("baseline", 0.8);
        baseline.scout_comparison_role = Some("baseline".into());
        baseline.scout_comparison_ids = vec!["cmp-zero-side".into()];
        baseline.scout_comparison_zero_sides = vec![ScoutComparisonZeroSide {
            comparison_id: "cmp-zero-side".into(),
            parameter_key: "minimum_momentum".into(),
            parameter_value: 0.7,
            profile_symbol: "BTC-USDT".into(),
        }];
        let tested = validate_scout_outcome(&baseline).unwrap();
        assert!(tested.is_empty());
        let mut state = PersistedState::default();
        let (_, pairs) = record_paired_scout_outcome(&mut state, &baseline);
        assert_eq!(
            pairs,
            vec!["cmp-zero-side", "cmp-zero-side|scenario:strategy"]
        );
        let ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome {
            net_return_percent,
            parameters,
            ..
        }) = &state.outbox[0]
        else {
            panic!()
        };
        assert!((net_return_percent + 0.8).abs() < 1e-9);
        assert_eq!(parameters["minimum_momentum"], 0.7);
    }

    #[test]
    fn outcome_dedupe_keeps_each_exit_scenario_and_suppresses_per_scenario_retries() {
        let mut seen = BTreeSet::new();
        for scenario in ["strategy", "tight", "wide"] {
            let mut sample = outcome("shared-decision", 0.1);
            sample.exit_scenario = scenario.into();
            let key = scout_outcome_idempotency_key(&sample);
            assert!(
                seen.insert(key.clone()),
                "first delivery for {scenario} must be accepted"
            );
            assert!(
                !seen.insert(key),
                "retry for {scenario} must be deduplicated"
            );
        }
        assert_eq!(seen.len(), 3);
    }
}
