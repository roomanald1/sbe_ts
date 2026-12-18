use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ContextLearningStat {
    pub samples: usize,
    pub positive: usize,
    pub realized_pnl: f64,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextThresholdInput {
    pub context: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextThresholdRequest {
    pub learning: BTreeMap<String, ContextLearningStat>,
    pub contexts: Vec<ContextThresholdInput>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ContextThresholds {
    pub strength_floor: f64,
    pub exploration_score_floor: f64,
    pub learning_samples: usize,
    pub positive_rate: Option<f64>,
    pub scout_outcome_samples: usize,
    pub scout_outcome_positive_rate: Option<f64>,
    pub scout_outcome_realized_pnl: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextThresholdResponse {
    pub thresholds: BTreeMap<String, ContextThresholds>,
}
