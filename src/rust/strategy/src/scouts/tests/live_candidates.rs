#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic integration fixture only; its TEST_ONLY token is never a
    // Learning certificate or an empirical result.
    fn test_only_sfp_policy() -> strategies::LearnedStructurePolicy {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr".to_owned(), 0.2),
        ]);
        let parameters_sha256 =
            strategies::StructureAttribution::parameters_sha256_for(&parameters);
        let context = strategies::StructureAttributionContext {
            timeframe: Some("1m".into()),
            direction: Some("bullish".into()),
            market_regime: Some("range".into()),
            horizon_seconds: Some(300),
            level: Some(100.0),
            sweep_extreme: Some(99.0),
            target_level: Some(105.0),
            atr_at_sweep: Some(1.0),
            atr_at_structure: None,
            penetration_atr: Some(0.2),
            retest_tolerance_atr: None,
            occurred_at_ms: Some(900_000),
            detected_at_ms: Some(950_000),
            confirmed_at_ms: Some(1_000_000),
            expiry_at_ms: Some(1_060_000),
            confirmation_bars: Some(1),
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            scout_arm_evidence: None,
            structure_geometry: None,
            structure_pattern_geometry: None,
            cup_geometry: None,
        };
        let action = strategies::StructurePolicyAction {
            schema_version: 1,
            entry_timing: "confirmation_close".into(),
            entry_buffer_atr: None,
            stop_anchor: "sweep_extreme_plus_atr_buffer".into(),
            stop_buffer_atr: 0.1,
            target_anchor: "confirmed_opposing_swing".into(),
            pattern_boundary: None,
            trailing_activation_percent: None,
            trailing_distance_percent: None,
        };
        strategies::LearnedStructurePolicy {
            policy_id: "TEST_ONLY_sfp-policy".into(),
            policy_version: 1,
            policy_hash: format!("sha256:{}", "c".repeat(64)),
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "test-profile".into(),
            profile_version: 1,
            direction: Some("long".into()),
            market_regime: Some("range".into()),
            timeframe: Some("1m".into()),
            horizon_seconds: Some(300),
            identity: strategies::StructurePolicyIdentity {
                schema_version: strategies::StructurePolicyIdentity::SCHEMA_VERSION.into(),
                catalogue_id: "REV-SFP".into(),
                detector_id: "REV-SFP:v1".into(),
                detector_version: "REV-SFP:v1".into(),
                variant_id: "reclaim-close".into(),
                parameters_sha256,
                parameters: Some(parameters),
                context: Some(context.policy_scope()),
            },
            action_sha256: Some(action.sha256()),
            action: Some(action),
            source_evidence_run_id: Some("TEST_ONLY_mechanism-run".into()),
            source_certificate_id: "TEST_ONLY_mechanism-token".into(),
            source_certificate_hash: format!("sha256:{}", "d".repeat(64)),
            synthetic_evidence: true,
            test_only_token: Some("TEST_ONLY_mechanism-token".into()),
            source_event_ids: vec!["TEST_ONLY_source-event".into()],
            publication_eligible: true,
            blockers: Vec::new(),
            as_of_ms: 1_000_000,
        }
    }

    fn test_only_sfp_attribution() -> strategies::StructureAttribution {
        let parameters = BTreeMap::from([
            ("lookback_bars".to_owned(), 20.0),
            ("penetration_atr".to_owned(), 0.2),
        ]);
        strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "REV-SFP:v1".into(),
            detector_version: "REV-SFP:v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: strategies::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: "TEST_ONLY_sfp-cluster".into(),
            arm_role: "context".into(),
            context: Some(strategies::StructureAttributionContext {
                timeframe: Some("1m".into()),
                direction: Some("bullish".into()),
                market_regime: Some("range".into()),
                horizon_seconds: Some(300),
                level: Some(100.0),
                sweep_extreme: Some(99.0),
                target_level: Some(105.0),
                atr_at_sweep: Some(1.0),
                atr_at_structure: None,
                penetration_atr: Some(0.2),
                retest_tolerance_atr: None,
                occurred_at_ms: Some(900_000),
                detected_at_ms: Some(950_000),
                confirmed_at_ms: Some(1_000_000),
                expiry_at_ms: Some(1_060_000),
                confirmation_bars: Some(1),
                attempt_number: None,
                trend_swing_occurrence_at_ms: None,
                trend_swing_confirmation_at_ms: None,
                countertrend_close_at_ms: None,
                scout_arm_evidence: None,
                structure_geometry: None,
                structure_pattern_geometry: None,
                cup_geometry: None,
            }),
        }
    }

    #[test]
    fn auto_trader_profiles_fill_missing_live_learning_profiles() {
        let snapshot = serde_json::json!({
            "strategy_profiles": [
                {
                    "symbol": "BTC-USDT", "strategy": "live-momentum",
                    "parameters": [{"key": "minimum_momentum", "value": 0.01}]
                },
                {
                    "symbol": "BTC-USDT", "strategy": "live-order-book",
                    "parameters": [{"key": "minimum_book_imbalance", "value": 0.2}]
                },
                {
                    "symbol": "ETH-USDT", "strategy": "live-momentum",
                    "parameters": [{"key": "minimum_momentum", "value": 0.01}]
                },
                {
                    "symbol": "BTC-USDT", "strategy": "trend-50-200",
                    "parameters": [{"key": "minimum_momentum", "value": 0.01}]
                }
            ]
        });
        let profiles = auto_trader_live_profiles(
            &snapshot,
            &BTreeSet::from(["BTC-USDT"]),
            &["live-momentum".into()],
        );

        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].symbol, "BTC-USDT");
        assert_eq!(profiles[0].strategy, "live-momentum");
        assert_eq!(profiles[0].parameters["minimum_momentum"], 0.01);
    }

    #[test]
    fn live_candidate_entry_uses_shared_strategy_evaluator_and_requires_profile_parameters() {
        let candidate = serde_json::json!({
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "components": { "momentum_10s_percent": 0.75 }
        });
        assert!(live_strategy_enters(
            "live-momentum",
            candidate.clone(),
            "bullish",
            BTreeMap::from([
                ("minimum_momentum".into(), 0.5),
                ("minimum_signal_strength".into(), 0.0),
            ])
        ));
        assert!(!live_strategy_enters(
            "live-momentum",
            candidate.clone(),
            "bullish",
            BTreeMap::from([
                ("minimum_momentum".into(), 0.8),
                ("minimum_signal_strength".into(), 0.0),
            ])
        ));
        assert!(!live_strategy_enters(
            "live-momentum",
            candidate,
            "bullish",
            BTreeMap::new()
        ));
    }

    #[tokio::test]
    async fn generated_live_candidates_keep_the_strategy_for_plan_registration() {
        let strategy = strategies::Strategy::LiveMomentum;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let source = serde_json::json!({
            "symbol":"BTC-USDT", "direction":"neutral", "timestamp":1_000_000,
            "score":0.5, "strength":0.5,
            "structure_attribution":{
                "schema_version":"structure_attribution:v1",
                "catalogue_id":"REV-SFP",
                "detector_id":"sfp",
                "detector_version":"v1",
                "variant_id":"reclaim-close",
                "parameters_sha256":format!("sha256:{}", "a".repeat(64)),
                "opportunity_cluster_id":"cluster-1",
                "arm_role":"context"
            },
            "structure_observation":{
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
            },
            "structure_observation_disposition":"incomplete",
            "components":{
                "momentum_by_window":[{"window_seconds":10,"value":0.01}],
                "trend_volatility_units_by_window":[{"window_seconds":300,"value":0.5}]
            }
        });
        let Json(candidates) = generate_live_candidates(Json(LiveScoutCandidatesRequest {
            signals: vec![source.clone()],
            profiles: vec![LiveScoutProfile {
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters,
                profile_id: None,
                profile_version: None,
                market_regime: None,
            }],
            structure_policies: Vec::new(),
        }))
        .await
        .unwrap();

        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0]["strategy"], "live-momentum");
        assert_eq!(
            candidates[0]["structure_attribution"]["catalogue_id"],
            "REV-SFP"
        );
        assert_eq!(
            candidates[0]["structure_evidence_disposition"],
            "incomplete"
        );
        assert_eq!(
            candidates[0]["structure_observation"],
            source["structure_observation"]
        );
        assert_eq!(
            candidates[0]["structure_observation_disposition"],
            "incomplete"
        );
    }

    #[tokio::test]
    async fn live_strategy_candidate_rejects_test_only_structure_policy() {
        let strategy = strategies::Strategy::LiveMomentum;
        let parameters = strategy
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key.as_str().to_owned(), spec.default))
            .collect::<BTreeMap<_, _>>();
        let source = serde_json::json!({
            "symbol":"BTC-USDT", "direction":"neutral", "market_regime":"range",
            "timestamp":1_000_000, "score":0.5, "strength":0.5,
            "synthetic":true,"test_only_mechanism":true,
            "structure_attribution":test_only_sfp_attribution(),
            "components":{
                "momentum_by_window":[{"window_seconds":10,"value":0.01}],
                "trend_volatility_units_by_window":[{"window_seconds":300,"value":0.5}]
            }
        });
        let mut policy = test_only_sfp_policy();
        assert!(
            !policy.is_publishable(),
            "synthetic test policy is never operationally publishable"
        );
        let request = LiveScoutCandidatesRequest {
            signals: vec![source.clone()],
            profiles: vec![LiveScoutProfile {
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: parameters.clone(),
                profile_id: Some("test-profile".into()),
                profile_version: Some(1),
                market_regime: Some("range".into()),
            }],
            structure_policies: vec![policy.clone()],
        };
        let Json(candidates) = generate_live_candidates(Json(request)).await.unwrap();
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].get("structure_policy_reference").is_none());

        policy.identity.variant_id = "mismatched-variant".into();
        let Json(mismatched) = generate_live_candidates(Json(LiveScoutCandidatesRequest {
            signals: vec![source],
            profiles: vec![LiveScoutProfile {
                symbol: "BTC-USDT".into(),
                strategy: "live-momentum".into(),
                parameters,
                profile_id: Some("test-profile".into()),
                profile_version: Some(1),
                market_regime: Some("range".into()),
            }],
            structure_policies: vec![policy],
        }))
        .await
        .unwrap();
        assert_eq!(mismatched.len(), 1);
        assert!(mismatched[0].get("structure_policy_reference").is_none());
    }

    #[tokio::test]
    async fn direct_live_candidate_route_rejects_profiles_outside_allowlist() {
        let request = LiveScoutCandidatesRequest {
            signals: Vec::new(),
            profiles: vec![LiveScoutProfile {
                symbol: "MON-USDT".into(),
                strategy: "live-momentum".into(),
                parameters: BTreeMap::from([("minimum_momentum".into(), 0.1)]),
                profile_id: None,
                profile_version: None,
                market_regime: None,
            }],
            structure_policies: Vec::new(),
        };
        let result = generate_live_candidates(Json(request)).await;
        assert!(matches!(result, Err((StatusCode::BAD_REQUEST, _))));
    }

    fn specs() -> Vec<ParameterSpec> {
        vec![
            ParameterSpec {
                key: "minimum_momentum".into(),
                label: "Momentum".into(),
                default: 0.5,
                min: 0.0,
                max: 1.0,
                step: 0.1,
                unit: "ratio".into(),
                learning_direction: 1.0,
            },
            ParameterSpec {
                key: "lookback_days".into(),
                label: "Lookback".into(),
                default: 20.0,
                min: 10.0,
                max: 30.0,
                step: 1.0,
                unit: "days".into(),
                learning_direction: 1.0,
            },
            ParameterSpec {
                key: "learning_rate".into(),
                label: "Learning rate".into(),
                default: 0.05,
                min: 0.0,
                max: 0.25,
                step: 0.01,
                unit: "ratio".into(),
                learning_direction: 1.0,
            },
        ]
    }

    #[test]
    fn probe_generation_is_deterministic_bounded_and_excludes_meta_parameters() {
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 1.0),
            ("lookback_days".into(), 10.0),
        ]);
        let first =
            next_parameter_probe("BTC-USDT", "live-momentum", &parameters, &specs(), 2).unwrap();
        assert_eq!(
            first,
            next_parameter_probe("BTC-USDT", "live-momentum", &parameters, &specs(), 2).unwrap()
        );
        assert_ne!(first.0, "learning_rate");
        assert!(
            specs()
                .iter()
                .find(|spec| spec.key == first.0)
                .is_some_and(|spec| first.1 >= spec.min && first.1 <= spec.max)
        );
        assert_eq!(
            next_parameter_combination("BTC-USDT", "live-momentum", &parameters, &specs(), 2)
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn single_parameter_sweep_includes_both_bounded_directions() {
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 0.5),
            ("lookback_days".into(), 20.0),
            ("learning_rate".into(), 0.05),
        ]);
        let variants = single_parameter_variants(&parameters, &specs(), 2).unwrap();
        for key in ["minimum_momentum", "lookback_days"] {
            let values = variants
                .iter()
                .filter_map(|variant| variant.get(key).copied())
                .collect::<Vec<_>>();
            assert_eq!(values.len(), 2, "{key} should be tested up and down");
            assert!(values.iter().any(|value| value < &parameters[key]));
            assert!(values.iter().any(|value| value > &parameters[key]));
            let spec = specs().into_iter().find(|spec| spec.key == key).unwrap();
            assert!(
                values
                    .iter()
                    .all(|value| *value >= spec.min && *value <= spec.max)
            );
        }
        assert!(
            variants
                .iter()
                .all(|variant| !variant.contains_key("learning_rate"))
        );
    }

    #[test]
    fn live_momentum_entry_threshold_sweep_uses_strategy_bounds_and_steps() {
        let specs = strategies::scout_parameter_specs(strategies::Strategy::LiveMomentum);
        let threshold_keys = [
            "minimum_momentum_trend",
            "minimum_momentum_range",
            "minimum_momentum_volatile",
        ];
        let mut parameters = specs
            .iter()
            .map(|spec| (spec.key.clone(), spec.default))
            .collect::<BTreeMap<_, _>>();
        for key in threshold_keys {
            parameters.insert(key.to_owned(), 0.01);
        }

        let variants = single_parameter_variants(&parameters, &specs, 0).unwrap();
        for key in threshold_keys {
            let baseline = parameters[key];
            let spec = specs.iter().find(|spec| spec.key == key).unwrap();
            let values = variants
                .iter()
                .filter_map(|variant| variant.get(key).copied())
                .collect::<Vec<_>>();
            assert_eq!(
                values.len(),
                2,
                "{key} should emit both entry-threshold probes"
            );
            assert!(values.iter().any(|value| *value < baseline));
            assert!(values.iter().any(|value| *value > baseline));
            assert!(values.iter().all(|value| {
                *value >= spec.min
                    && *value <= spec.max
                    && (((*value - spec.min) / spec.step).round() - (*value - spec.min) / spec.step)
                        .abs()
                        <= 1e-6
            }));
        }
    }

    #[test]
    fn subset_sweep_includes_every_arity_without_waiting_for_later_days() {
        let mut parameter_specs = specs();
        parameter_specs.push(ParameterSpec {
            key: "take_profit_percent".into(),
            label: "Take profit".into(),
            default: 1.0,
            min: 0.1,
            max: 2.0,
            step: 0.1,
            unit: "%".into(),
            learning_direction: 1.0,
        });
        let parameters = BTreeMap::from([
            ("minimum_momentum".into(), 1.0),
            ("lookback_days".into(), 10.0),
            ("take_profit_percent".into(), 1.0),
        ]);
        let variants = all_parameter_variants(&parameters, &parameter_specs, 2).unwrap();
        assert_eq!(variants.len(), 7);
        let sizes = variants
            .iter()
            .map(BTreeMap::len)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sizes, std::collections::BTreeSet::from([1, 2, 3]));
        assert!(variants.iter().any(|variant| variant.len() == 3));
        for variant in variants {
            for (key, value) in variant {
                let spec = parameter_specs.iter().find(|spec| spec.key == key).unwrap();
                assert!((value - parameters[&key]).abs() <= spec.step + 1e-9);
                assert!(value >= spec.min && value <= spec.max);
            }
        }
    }

    #[test]
    fn ten_parameters_produce_the_entire_one_step_subset_sweep() {
        let specs = (0..10)
            .map(|index| ParameterSpec {
                key: format!("parameter_{index}"),
                label: format!("Parameter {index}"),
                default: 5.0,
                min: 0.0,
                max: 10.0,
                step: 1.0,
                unit: "units".into(),
                learning_direction: 1.0,
            })
            .collect::<Vec<_>>();
        let parameters = specs
            .iter()
            .map(|spec| (spec.key.clone(), spec.default))
            .collect::<BTreeMap<_, _>>();

        let variants = all_parameter_variants(&parameters, &specs, 0).unwrap();
        assert_eq!(variants.len(), 1_023);
        assert!(variants.iter().any(|variant| variant.len() == 1));
        assert!(variants.iter().any(|variant| variant.len() == 2));
        assert!(variants.iter().any(|variant| variant.len() == 10));
    }

    #[test]
    fn paired_probe_key_round_trips_with_variant_bounds() {
        let values = BTreeMap::from([
            ("minimum_momentum".into(), 0.6),
            ("lookback_days".into(), 21.0),
        ]);
        let profile = BTreeMap::from([
            ("minimum_momentum".into(), 0.5),
            ("lookback_days".into(), 20.0),
        ]);
        let key = combination_key(&values, &profile).unwrap();
        assert_eq!(parse_combination(&key, &specs()).unwrap(), values);
        assert!(combination_context(&key).is_some());
    }

    #[test]
    fn sample_preserves_profile_and_computes_net_return() {
        let sample = ScoutSample {
            event_id: "scout-1".into(),
            opened_at_ms: 10,
            symbol: "BTC-USDT".into(),
            strategy: "live-momentum".into(),
            profile_id: "profile-7".into(),
            profile_version: Some(7),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.4)]),
            specs: vec![],
            entry_price: 100.0,
            side: 1,
            market_regime: Some("trend".into()),
            structure_attribution: Some(strategies::StructureAttribution {
                schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
                catalogue_id: "REV-SFP".into(),
                detector_id: "sfp".into(),
                detector_version: "v1".into(),
                variant_id: "reclaim-close".into(),
                parameters_sha256: format!("sha256:{}", "a".repeat(64)),
                parameters: None,
                opportunity_cluster_id: "cluster-1".into(),
                arm_role: "context".into(),
                context: None,
            }),
            structure_policy_reference: None,
            structure_evidence_disposition: None,
            executable_arm_evidence: None,
        };
        let event = sample.finalize(20, 102.0, 0.5).unwrap();
        let FeedbackEvent::ScoutOutcome {
            event_id,
            profile_id,
            parameters,
            net_return_percent,
            market_regime,
            structure_attribution,
            structure_evidence_disposition,
            ..
        } = event
        else {
            panic!("wrong event")
        };
        assert_eq!(profile_id, "profile-7");
        assert_eq!(event_id, "scout-1");
        assert_eq!(parameters["minimum_momentum"], 0.4);
        assert_eq!(market_regime.as_deref(), Some("trend"));
        assert_eq!(
            structure_attribution.as_ref().unwrap().catalogue_id,
            "REV-SFP"
        );
        assert_eq!(
            structure_evidence_disposition.as_deref(),
            Some("incomplete")
        );
        assert!((net_return_percent - 1.5).abs() < 1e-12);
    }
}
