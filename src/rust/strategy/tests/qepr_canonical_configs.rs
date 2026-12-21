use std::collections::BTreeSet;

use strategy::{
    CandidateSource, ConfigurationHardLimits, ConfigurationValidationContext,
    ConfigurationValidationMode, ConfigurationValidationState, ConfiguredCandidate, PromotionState,
    STRATEGY_CONFIGURATION_SCHEMA_VERSION, StrategyConfiguration, validate_candidate,
};

const CONFIGS: &[(&str, &str)] = &[
    (
        "DAY001",
        include_str!("fixtures/qepr_v1/configurations/day001.json"),
    ),
    (
        "DAY004",
        include_str!("fixtures/qepr_v1/configurations/day004.json"),
    ),
    (
        "DAY005",
        include_str!("fixtures/qepr_v1/configurations/day005.json"),
    ),
    (
        "DAY009",
        include_str!("fixtures/qepr_v1/configurations/day009.json"),
    ),
    (
        "DAY010",
        include_str!("fixtures/qepr_v1/configurations/day010.json"),
    ),
    (
        "DE005",
        include_str!("fixtures/qepr_v1/configurations/de005.json"),
    ),
    (
        "DE008",
        include_str!("fixtures/qepr_v1/configurations/de008.json"),
    ),
    (
        "DE001",
        include_str!("fixtures/qepr_v1/configurations/de001.json"),
    ),
    (
        "DE010",
        include_str!("fixtures/qepr_v1/configurations/de010.json"),
    ),
    (
        "DE011",
        include_str!("fixtures/qepr_v1/configurations/de011.json"),
    ),
    (
        "DE017",
        include_str!("fixtures/qepr_v1/configurations/de017.json"),
    ),
    (
        "MR001",
        include_str!("fixtures/qepr_v1/configurations/mr001.json"),
    ),
    (
        "MR003",
        include_str!("fixtures/qepr_v1/configurations/mr003.json"),
    ),
    (
        "MR004",
        include_str!("fixtures/qepr_v1/configurations/mr004.json"),
    ),
    (
        "MR011",
        include_str!("fixtures/qepr_v1/configurations/mr011.json"),
    ),
    (
        "MR010",
        include_str!("fixtures/qepr_v1/configurations/mr010.json"),
    ),
    (
        "MR012",
        include_str!("fixtures/qepr_v1/configurations/mr012.json"),
    ),
    (
        "MR021",
        include_str!("fixtures/qepr_v1/configurations/mr021.json"),
    ),
    (
        "MR026",
        include_str!("fixtures/qepr_v1/configurations/mr026.json"),
    ),
    (
        "MT007",
        include_str!("fixtures/qepr_v1/configurations/mt007.json"),
    ),
    (
        "MT001",
        include_str!("fixtures/qepr_v1/configurations/mt001.json"),
    ),
    (
        "MT002",
        include_str!("fixtures/qepr_v1/configurations/mt002.json"),
    ),
    (
        "MT006",
        include_str!("fixtures/qepr_v1/configurations/mt006.json"),
    ),
];

fn schema_context() -> ConfigurationValidationContext {
    ConfigurationValidationContext::for_schema_proposals(
        [
            "BTCUSDT", "ETHUSDT", "BNBUSDT", "XRPUSDT", "ADAUSDT", "SOLUSDT", "DOGEUSDT",
            "LTCUSDT", "TRXUSDT", "LINKUSDT", "BCHUSDT", "XLMUSDT", "ETCUSDT", "FILUSDT",
            "AVAXUSDT", "DOTUSDT",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>(),
        ["15m", "1h", "2h", "4h", "12h", "1d"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        BTreeSet::new(),
        ConfigurationHardLimits {
            supports_short_execution: false,
            maximum_allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
    )
}

fn strategy_execution_context() -> ConfigurationValidationContext {
    // This is an evaluator/catalogue contract fixture, not live or exchange
    // account evidence. PM still supplies trusted instrument/account context.
    ConfigurationValidationContext::for_execution(
        [
            "BTCUSDT", "ETHUSDT", "BNBUSDT", "XRPUSDT", "ADAUSDT", "SOLUSDT", "DOGEUSDT",
            "LTCUSDT", "TRXUSDT", "LINKUSDT", "BCHUSDT", "XLMUSDT", "ETCUSDT", "FILUSDT",
            "AVAXUSDT", "DOTUSDT",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>(),
        ["1h", "2h", "4h", "12h", "1d"]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        BTreeSet::new(),
        ConfigurationHardLimits {
            supports_short_execution: true,
            maximum_allocation_fraction: 0.25,
            maximum_position_notional_usd: 2_500.0,
            maximum_stop_risk_usd: 250.0,
        },
    )
}

#[test]
fn canonical_qepr_configs_validate_roundtrip_and_remain_non_executable() {
    assert_eq!(
        CONFIGS.len(),
        23,
        "catalog registers twenty-three source-defined candidates"
    );
    let context = schema_context();
    let execution_context = strategy_execution_context();
    assert_eq!(
        context.validation_mode,
        ConfigurationValidationMode::SchemaOnly
    );

    for (expected_candidate_id, json) in CONFIGS {
        let configuration: StrategyConfiguration =
            serde_json::from_str(json).expect("canonical configuration JSON parses");
        assert_eq!(configuration.candidate_id, *expected_candidate_id);
        assert_eq!(configuration.configuration_version, 1);
        assert_eq!(
            configuration.schema_version,
            STRATEGY_CONFIGURATION_SCHEMA_VERSION
        );
        assert_eq!(configuration.source, CandidateSource::QeprFrozen);

        let serialized =
            serde_json::to_string(&configuration).expect("canonical configuration serializes");
        let roundtrip: StrategyConfiguration =
            serde_json::from_str(&serialized).expect("serialized configuration reparses");
        assert_eq!(roundtrip.candidate_id, *expected_candidate_id);
        assert_eq!(
            configuration.content_hash().expect("configuration hashes"),
            roundtrip
                .content_hash()
                .expect("roundtrip configuration hashes")
        );

        let candidate = ConfiguredCandidate::new(configuration)
            .expect("default configured-candidate identity hashes");
        assert_eq!(candidate.identity().candidate_id, *expected_candidate_id);
        assert!(!candidate.enabled);
        assert!(!candidate.automatic_promotion);
        let issues = validate_candidate(&candidate, &context);
        assert!(issues.is_empty(), "{expected_candidate_id}: {issues:?}");

        // A schema-valid research configuration is not an execution-ready
        // contract: these fixtures intentionally do not define allocation,
        // account mode, or exchange instrument constraints.
        assert_ne!(
            candidate.validation_state,
            strategy::ConfigurationValidationState::ExecutionReady
        );

        // Under an explicit Strategy evaluator/catalogue context, every
        // source-defined config is executable by the configured evaluator.
        // This must not activate it or enable automatic Learning promotion.
        let mut executable =
            ConfiguredCandidate::new(roundtrip).expect("canonical configuration identity hashes");
        executable
            .submit_for_approval(&execution_context)
            .unwrap_or_else(|issues| panic!("{expected_candidate_id}: {issues:?}"));
        assert_eq!(
            executable.validation_state,
            ConfigurationValidationState::ExecutionReady,
            "{expected_candidate_id} evaluator contract"
        );
        assert_eq!(executable.promotion_state, PromotionState::PendingApproval);
        assert!(
            !executable.enabled,
            "{expected_candidate_id} stays disabled"
        );
        assert!(!executable.automatic_promotion);
    }
}
