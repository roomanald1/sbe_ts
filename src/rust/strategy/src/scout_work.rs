//! Typed assignment and result messages for Learning-coordinated Scout workers.
//!
//! Learning owns candidate selection and scheduling. A worker receives one
//! bounded assignment for exactly one strategy and returns the evaluation
//! result; it does not select follow-up work.

use anyhow::{Context, bail};
use rsocket_rust::{Client, prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

use crate::{Strategy, StrategyMarketSignal};

pub const MAX_REPLAY_SIGNALS: usize = 512;
pub const MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS: usize = 4_096;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyReplayPoint {
    pub timestamp_ms: u64,
    pub signal: StrategyMarketSignal,
    #[serde(default)]
    pub top_bid: Option<f64>,
    #[serde(default)]
    pub top_ask: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyReplayRequest {
    pub job_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub profile_symbol: String,
    pub profile_id: String,
    pub parameters: BTreeMap<String, f64>,
    pub entry_timestamp_ms: u64,
    pub actual_exit_timestamp_ms: u64,
    pub observation_through_timestamp_ms: u64,
    pub position_side: String,
    #[serde(default)]
    pub counterfactual_position_open: bool,
    #[serde(default)]
    pub counterfactual_entry_found: bool,
    pub points: Vec<StrategyReplayPoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyReplayDecisionPoint {
    pub timestamp_ms: u64,
    pub entry_decision: ScoutWorkDecision,
    pub position_decision: Option<ScoutWorkDecision>,
    pub mark_price: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct StrategyReplayResponse {
    pub job_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub profile_id: String,
    pub input_count: usize,
    pub evaluated_count: usize,
    pub counterfactual_exit_timestamp_ms: Option<u64>,
    pub counterfactual_exit_mark_price: Option<f64>,
    pub counterfactual_position_open: bool,
    pub counterfactual_entry_found: bool,
    pub decisions: Vec<StrategyReplayDecisionPoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutWorkAssignment {
    pub assignment_id: String,
    pub strategy: Strategy,
    pub mode: ScoutWorkMode,
    pub symbol: String,
    pub parameters: BTreeMap<String, f64>,
    /// The serialized Insights signal used for this one strategy evaluation.
    pub candidate: Value,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoutWorkMode {
    #[default]
    Evaluate,
    EvidenceOnly,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoutWorkDecision {
    NotEvaluated,
    Enter,
    Scout,
    Hold,
    Exit,
    Rebalance,
    Reject,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutWorkResult {
    pub assignment_id: String,
    pub strategy: Strategy,
    pub symbol: String,
    pub decision: ScoutWorkDecision,
    pub candidate: Value,
    #[serde(default)]
    pub walk_forward_evidence: Option<crate::StrategyWalkForwardEvidence>,
}

/// Candidate data supplied to Learning. It deliberately omits strategy and
/// parameters; Learning selects the active strategy profiles and dispatches
/// one assignment to the corresponding isolated workers.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutCandidateBatch {
    pub request_id: String,
    #[serde(default)]
    pub mode: ScoutWorkMode,
    pub signals: Vec<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutCandidateBatchResult {
    pub request_id: String,
    pub assignments: Vec<ScoutWorkResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutCandidateBatchDurableResult {
    pub result: ScoutCandidateBatchResult,
    /// SHA-256 of the exact durable CandidateBatch request representation
    /// accepted by Learning. The sender must acknowledge this receipt hash.
    pub payload_hash: String,
}

pub fn serialize_scout_candidate_batch_durable(
    request: &ScoutCandidateBatch,
) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(
        &ScoutCoordinatorRequest::CandidateBatchDurable(request.clone()),
    )?)
}

pub fn canonical_scout_candidate_batch_payload_hash(
    request: &ScoutCandidateBatch,
) -> anyhow::Result<Vec<u8>> {
    let typed = serde_json::to_value(ScoutCoordinatorRequest::CandidateBatchDurable(
        request.clone(),
    ))?;
    let canonical = canonicalize_scout_json(&typed);
    Ok(Sha256::digest(serde_json::to_vec(&canonical)?).to_vec())
}

pub fn canonical_scout_candidate_batch_payload_hash_from_serialized(
    payload: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let request: ScoutCoordinatorRequest = serde_json::from_slice(payload)?;
    let batch = match request {
        ScoutCoordinatorRequest::CandidateBatchDurable(batch)
        | ScoutCoordinatorRequest::CandidateBatch(batch) => batch,
        _ => bail!("serialized request is not a Scout CandidateBatch"),
    };
    canonical_scout_candidate_batch_payload_hash(&batch)
}

pub fn canonical_scout_candidate_batch_payload_hash_hex(
    request: &ScoutCandidateBatch,
) -> anyhow::Result<String> {
    Ok(canonical_scout_candidate_batch_payload_hash(request)?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn canonicalize_scout_json(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut entries = object.iter().collect::<Vec<_>>();
            entries.sort_by(|(left, _), (right, _)| left.cmp(right));
            let mut canonical = serde_json::Map::new();
            for (key, value) in entries {
                canonical.insert(key.clone(), canonicalize_scout_json(value));
            }
            Value::Object(canonical)
        }
        Value::Array(values) => Value::Array(values.iter().map(canonicalize_scout_json).collect()),
        _ => value.clone(),
    }
}

pub fn hex_scout_candidate_batch_payload_hash(payload_hash: &[u8]) -> String {
    payload_hash
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Learning's durable scout update stream. State updates are retained by
/// workers as their latest cache entry; assignments are delivered once and
/// acknowledged separately with `AssignmentResult`.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ScoutDataUpdate {
    Profiles(Value),
    Assignment(ScoutWorkAssignment),
    Feedback(crate::FeedbackEvent),
    Configuration(Value),
    HistoricalReplay(StrategyReplayRequest),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutStreamSubscription {
    pub strategy: Strategy,
    #[serde(default)]
    pub after_sequence: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutStreamEnvelope {
    pub strategy: Strategy,
    pub sequence: u64,
    #[serde(default)]
    pub replayed_from_cache: bool,
    pub update: ScoutDataUpdate,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoutWorkerHttpMethod {
    Get,
    Post,
    Put,
    Delete,
}

/// Learning-to-worker request for one existing Scout lifecycle operation.
/// `path` is validated by the worker against its route allowlist before it
/// invokes the existing handler locally.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutWorkerRouteCommand {
    pub request_id: String,
    pub strategy: Strategy,
    pub method: ScoutWorkerHttpMethod,
    pub path: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutWorkerRouteResult {
    pub request_id: String,
    pub strategy: Strategy,
    pub status: u16,
    pub body: Value,
    /// Coordinator-measured time for one worker request/response attempt.
    /// Local worker routes leave this absent; the Learning coordinator fills
    /// it after the configured endpoint call completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

/// Application-level Scout request received by Learning. When `strategy` is
/// absent, Learning chooses the relevant strategy partitions from the route
/// and payload and aggregates their responses.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutCoordinatorRouteCommand {
    pub request_id: String,
    #[serde(default)]
    pub strategy: Option<Strategy>,
    pub method: ScoutWorkerHttpMethod,
    pub path: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutCoordinatorRouteResult {
    pub request_id: String,
    pub status: u16,
    pub body: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ScoutFeedbackAcknowledgement {
    pub event_id: String,
    pub accepted: bool,
    pub duplicate: bool,
    pub status: u16,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "operation", content = "request", rename_all = "snake_case")]
pub enum ScoutCoordinatorRequest {
    CandidateBatch(ScoutCandidateBatch),
    CandidateBatchDurable(ScoutCandidateBatch),
    CandidateBatchReceiptsReconcile {
        pending_request_ids: Vec<String>,
    },
    CandidateBatchAcknowledged {
        request_id: String,
        payload_hash: String,
    },
    StrategyReplay(StrategyReplayRequest),
    WorkerRoute(ScoutCoordinatorRouteCommand),
    LearningRoute(ScoutCoordinatorRouteCommand),
    Feedback(crate::FeedbackEvent),
    ProfileSnapshot,
    ProfileSnapshotFor {
        symbols: Vec<String>,
        strategies: Vec<String>,
    },
    AssignmentResult(ScoutWorkResult),
    AssignmentFailed {
        assignment_id: String,
        strategy: Strategy,
        detail: String,
    },
    ReplayResult(StrategyReplayResponse),
    ReplayFailed {
        job_id: String,
        strategy: Strategy,
        detail: String,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "operation", content = "response", rename_all = "snake_case")]
pub enum ScoutCoordinatorResponse {
    CandidateBatch(ScoutCandidateBatchResult),
    CandidateBatchDurable(ScoutCandidateBatchDurableResult),
    CandidateBatchReceiptsReconciled { acknowledged_receipts: usize },
    CandidateBatchAcknowledged { request_id: String },
    StrategyReplay(StrategyReplayResponse),
    WorkerRoute(ScoutCoordinatorRouteResult),
    LearningRoute(ScoutCoordinatorRouteResult),
    Feedback(ScoutFeedbackAcknowledgement),
    ProfileSnapshot(Value),
    AssignmentAcknowledged { assignment_id: String },
    ReplayAcknowledged { job_id: String },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "operation", content = "request", rename_all = "snake_case")]
pub enum ScoutWorkerRequest {
    Route(ScoutWorkerRouteCommand),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(tag = "operation", content = "response", rename_all = "snake_case")]
pub enum ScoutWorkerResponse {
    Route(ScoutWorkerRouteResult),
}

/// Sends a Learning coordination request over RSocket request-response.
/// Non-WebSocket URLs are rejected so callers cannot silently fall back to
/// HTTP during a worker outage.
pub async fn request_scout_candidate_batch(
    learning_rsocket_url: &str,
    request: &ScoutCandidateBatch,
) -> anyhow::Result<ScoutCandidateBatchDurableResult> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serialize_scout_candidate_batch_durable(request)?)
            .build(),
    )
    .await
    .context("Learning Scout candidate batch request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid result")?
    {
        ScoutCoordinatorResponse::CandidateBatchDurable(response) => {
            anyhow::ensure!(
                response.payload_hash.len() == 64
                    && response
                        .payload_hash
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit()),
                "Learning returned an invalid durable CandidateBatch receipt hash"
            );
            Ok(response)
        }
        ScoutCoordinatorResponse::CandidateBatch(_) => {
            bail!("Learning returned the legacy response to a durable CandidateBatch")
        }
        ScoutCoordinatorResponse::StrategyReplay(_) => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::WorkerRoute(_) => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::Feedback(_) => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::ProfileSnapshot(_) => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::LearningRoute(_) => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::AssignmentAcknowledged { .. } => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::CandidateBatchAcknowledged { .. } => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::CandidateBatchReceiptsReconciled { .. } => {
            bail!("Learning returned the wrong Scout operation response")
        }
        ScoutCoordinatorResponse::ReplayAcknowledged { .. } => {
            bail!("Learning returned the wrong Scout operation response")
        }
    }
}

pub async fn acknowledge_scout_candidate_batch(
    learning_rsocket_url: &str,
    request_id: &str,
    payload_hash: &str,
) -> anyhow::Result<()> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(
                &ScoutCoordinatorRequest::CandidateBatchAcknowledged {
                    request_id: request_id.to_owned(),
                    payload_hash: payload_hash.to_owned(),
                },
            )?)
            .build(),
    )
    .await
    .context("Learning Scout candidate batch acknowledgement failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid acknowledgement")?
    {
        ScoutCoordinatorResponse::CandidateBatchAcknowledged {
            request_id: acknowledged,
        } if acknowledged == request_id => Ok(()),
        ScoutCoordinatorResponse::CandidateBatchAcknowledged { .. } => {
            bail!("Learning acknowledged a different Scout candidate batch")
        }
        _ => bail!("Learning returned the wrong Scout acknowledgement response"),
    }
}

pub async fn reconcile_scout_candidate_batch_receipts(
    learning_rsocket_url: &str,
    pending_request_ids: &[String],
) -> anyhow::Result<usize> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    anyhow::ensure!(
        pending_request_ids.len() <= MAX_SCOUT_CANDIDATE_BATCH_RECONCILIATION_IDS,
        "too many pending Scout candidate batch IDs to reconcile"
    );
    let mut unique = std::collections::HashSet::with_capacity(pending_request_ids.len());
    for request_id in pending_request_ids {
        anyhow::ensure!(
            !request_id.trim().is_empty() && request_id.len() <= 256,
            "invalid pending Scout candidate batch ID"
        );
        anyhow::ensure!(
            unique.insert(request_id),
            "duplicate pending Scout candidate batch ID"
        );
    }
    let request = ScoutCoordinatorRequest::CandidateBatchReceiptsReconcile {
        pending_request_ids: pending_request_ids.to_vec(),
    };
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(&request)?)
            .build(),
    )
    .await
    .context("Learning Scout candidate receipt reconciliation failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid reconciliation result")?
    {
        ScoutCoordinatorResponse::CandidateBatchReceiptsReconciled {
            acknowledged_receipts,
        } => Ok(acknowledged_receipts),
        _ => bail!("Learning returned the wrong Scout receipt reconciliation response"),
    }
}

pub async fn request_scout_strategy_replay(
    learning_rsocket_url: &str,
    request: &StrategyReplayRequest,
) -> anyhow::Result<StrategyReplayResponse> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    if request.points.len() > MAX_REPLAY_SIGNALS {
        bail!("strategy replay exceeds the configured signal limit");
    }
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(
                &ScoutCoordinatorRequest::StrategyReplay(request.clone()),
            )?)
            .build(),
    )
    .await
    .context("Learning strategy replay request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid result")?
    {
        ScoutCoordinatorResponse::StrategyReplay(result) => Ok(result),
        _ => bail!("Learning returned the wrong replay operation response"),
    }
}

pub async fn request_scout_worker_route(
    learning_rsocket_url: &str,
    request: &ScoutCoordinatorRouteCommand,
) -> anyhow::Result<ScoutCoordinatorRouteResult> {
    request_scout_worker_route_with_timeouts(
        learning_rsocket_url,
        request,
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(2),
    )
    .await
}

pub async fn request_scout_worker_route_with_timeouts(
    learning_rsocket_url: &str,
    request: &ScoutCoordinatorRouteCommand,
    connection_timeout: std::time::Duration,
    request_timeout: std::time::Duration,
) -> anyhow::Result<ScoutCoordinatorRouteResult> {
    request_scout_service_route_with_timeouts(
        learning_rsocket_url,
        request,
        connection_timeout,
        request_timeout,
    )
    .await
    .context("Learning Scout worker route request failed")
}

/// Calls Learning-owned application APIs through its RSocket listener. The
/// route is executed by Learning's local Axum router; no HTTP fallback exists.
pub async fn request_learning_route(
    learning_rsocket_url: &str,
    request: &ScoutCoordinatorRouteCommand,
) -> anyhow::Result<ScoutCoordinatorRouteResult> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(
                &ScoutCoordinatorRequest::LearningRoute(request.clone()),
            )?)
            .build(),
    )
    .await
    .context("Learning RSocket route request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning RSocket response had no data")?,
    )
    .context("Learning RSocket response was invalid")?
    {
        ScoutCoordinatorResponse::LearningRoute(response) => Ok(response),
        _ => bail!("Learning returned the wrong RSocket operation response"),
    }
}

/// Calls a service-owned Scout route responder directly, without routing
/// through Learning. Used for durable registration callbacks into Insights.
pub async fn request_scout_service_route(
    service_rsocket_url: &str,
    request: &ScoutCoordinatorRouteCommand,
) -> anyhow::Result<ScoutCoordinatorRouteResult> {
    request_scout_service_route_with_timeouts(
        service_rsocket_url,
        request,
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(2),
    )
    .await
}

/// Sends a typed service route request with caller-selected connection and
/// response deadlines. Durable history scans need a longer response deadline
/// than the small live coordination routes.
pub async fn request_scout_service_route_with_timeouts(
    service_rsocket_url: &str,
    request: &ScoutCoordinatorRouteCommand,
    connection_timeout: std::time::Duration,
    request_timeout: std::time::Duration,
) -> anyhow::Result<ScoutCoordinatorRouteResult> {
    validate_learning_rsocket_url(service_rsocket_url)?;
    let payload = Payload::builder()
        .set_data(serde_json::to_vec(&ScoutCoordinatorRequest::WorkerRoute(
            request.clone(),
        ))?)
        .build();
    #[cfg(feature = "live_socket_client")]
    let response = pooled_request_with_timeouts(
        service_rsocket_url,
        payload,
        connection_timeout,
        request_timeout,
    )
    .await
    .with_context(|| format!("Scout service route request to {} failed", request.path))?;
    #[cfg(not(feature = "live_socket_client"))]
    let response = {
        let client = tokio::time::timeout(
            connection_timeout,
            pooled_rsocket_client(service_rsocket_url),
        )
        .await
        .context("Scout service route connection timed out")??;
        tokio::time::timeout(request_timeout, client.request_response(payload))
            .await
            .context("Scout service route request timed out")??
            .context("Scout service route returned an empty response")?
    };
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Scout service route response had no data")?,
    )
    .context("Scout service route response was not valid")?
    {
        ScoutCoordinatorResponse::WorkerRoute(response) => Ok(response),
        _ => bail!("Scout service returned the wrong operation response"),
    }
}

/// Sends a typed live profile update or decision report over RSocket. This is
/// the bidirectional live Strategy/AutoTrader contract; it does not tunnel
/// through an HTTP route.
#[cfg(feature = "live_socket_client")]
pub async fn request_live_strategy_socket(
    service_rsocket_url: &str,
    request: &crate::LiveStrategySocketRequest,
) -> anyhow::Result<crate::LiveStrategySocketResponse> {
    validate_learning_rsocket_url(service_rsocket_url)?;
    let client = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        pooled_rsocket_client(service_rsocket_url),
    )
    .await
    {
        Ok(client) => client?,
        Err(_) => bail!("live Strategy RSocket connection timed out"),
    };
    let payload = Payload::builder()
        .set_data(serde_json::to_vec(request)?)
        .build();
    let result = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        client.request_response(payload),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            bail!("live Strategy RSocket request timed out");
        }
    };
    let response = match result {
        Ok(Some(response)) => response,
        Ok(None) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            bail!("live Strategy RSocket response was empty");
        }
        Err(error) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            return Err(error).context("live Strategy RSocket request failed");
        }
    };
    serde_json::from_slice(
        response
            .data()
            .context("live Strategy RSocket response had no data")?,
    )
    .context("live Strategy RSocket response was invalid")
}

#[cfg(feature = "live_socket_client")]
pub async fn request_learning_snapshot_push(
    auto_trader_rsocket_url: &str,
    snapshot: &crate::LearnedProfileSnapshot,
) -> anyhow::Result<()> {
    validate_learning_rsocket_url(auto_trader_rsocket_url)?;
    let client = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        pooled_rsocket_client(auto_trader_rsocket_url),
    )
    .await
    .context("AutoTrader RSocket connection timed out")??;
    let payload_data = crate::encode_learning_snapshot_payload(snapshot)?;
    eprintln!(
        "Compressed Learning snapshot RSocket payload to {} bytes",
        payload_data.len()
    );
    let payload = Payload::builder().set_data(payload_data).build();
    let response = match tokio::time::timeout(
        std::time::Duration::from_secs(30),
        client.request_response(payload),
    )
    .await
    {
        Ok(Ok(Some(response))) => response,
        Ok(Ok(None)) => {
            invalidate_pooled_rsocket_client(auto_trader_rsocket_url, &client);
            bail!("AutoTrader returned an empty Learning snapshot acknowledgement");
        }
        Ok(Err(error)) => {
            invalidate_pooled_rsocket_client(auto_trader_rsocket_url, &client);
            return Err(error).context("AutoTrader Learning snapshot push failed");
        }
        Err(_) => {
            invalidate_pooled_rsocket_client(auto_trader_rsocket_url, &client);
            bail!("AutoTrader Learning snapshot push timed out");
        }
    };
    match serde_json::from_slice::<crate::LiveStrategySocketResponse>(
        response
            .data()
            .context("AutoTrader Learning snapshot acknowledgement had no data")?,
    )
    .context("AutoTrader Learning snapshot acknowledgement was invalid")?
    {
        crate::LiveStrategySocketResponse::LearningSnapshotApplied => Ok(()),
        crate::LiveStrategySocketResponse::Rejected { status, detail } => {
            anyhow::bail!("AutoTrader rejected Learning snapshot with status {status}: {detail}")
        }
        _ => anyhow::bail!("AutoTrader returned the wrong Learning snapshot acknowledgement"),
    }
}

type RSocketClientPool = HashMap<String, Arc<Client>>;

fn rsocket_client_pool() -> &'static Mutex<RSocketClientPool> {
    static POOL: OnceLock<Mutex<RSocketClientPool>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

async fn pooled_rsocket_client(service_rsocket_url: &str) -> anyhow::Result<Arc<Client>> {
    if let Some(client) = rsocket_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(service_rsocket_url)
        .cloned()
    {
        return Ok(client);
    }

    let connected = Arc::new(
        RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(service_rsocket_url))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
            .context("could not connect to the RSocket endpoint")?,
    );
    let mut pool = rsocket_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Ok(pool
        .entry(service_rsocket_url.to_owned())
        .or_insert(connected)
        .clone())
}

fn invalidate_pooled_rsocket_client(service_rsocket_url: &str, failed_client: &Arc<Client>) {
    let mut pool = rsocket_client_pool()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if pool
        .get(service_rsocket_url)
        .is_some_and(|current| Arc::ptr_eq(current, failed_client))
    {
        pool.remove(service_rsocket_url);
    }
}

async fn pooled_request(service_rsocket_url: &str, request: Payload) -> anyhow::Result<Payload> {
    let client = pooled_rsocket_client(service_rsocket_url).await?;
    match client.request_response(request).await {
        Ok(Some(response)) => Ok(response),
        Ok(None) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            bail!("RSocket endpoint returned an empty response");
        }
        Err(error) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            Err(error).context("RSocket endpoint request failed")
        }
    }
}

#[cfg(feature = "live_socket_client")]
async fn pooled_request_with_timeouts(
    service_rsocket_url: &str,
    request: Payload,
    connection_timeout: std::time::Duration,
    request_timeout: std::time::Duration,
) -> anyhow::Result<Payload> {
    let client = match tokio::time::timeout(
        connection_timeout,
        pooled_rsocket_client(service_rsocket_url),
    )
    .await
    {
        Ok(Ok(client)) => client,
        Ok(Err(error)) => return Err(error),
        Err(_) => bail!("RSocket endpoint connection timed out"),
    };
    match tokio::time::timeout(request_timeout, client.request_response(request)).await {
        Ok(Ok(Some(response))) => Ok(response),
        Ok(Ok(None)) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            bail!("RSocket endpoint returned an empty response");
        }
        Ok(Err(error)) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            Err(error).context("RSocket endpoint request failed")
        }
        Err(_) => {
            invalidate_pooled_rsocket_client(service_rsocket_url, &client);
            bail!("RSocket endpoint request timed out");
        }
    }
}

pub async fn request_scout_feedback(
    learning_rsocket_url: &str,
    event: &crate::FeedbackEvent,
) -> anyhow::Result<ScoutFeedbackAcknowledgement> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let payload = Payload::builder()
        .set_data(serde_json::to_vec(&ScoutCoordinatorRequest::Feedback(
            event.clone(),
        ))?)
        .build();
    #[cfg(feature = "live_socket_client")]
    let response = pooled_request_with_timeouts(
        learning_rsocket_url,
        payload,
        std::time::Duration::from_secs(2),
        std::time::Duration::from_secs(60),
    )
    .await
    .context("Learning Scout feedback request failed")?;
    #[cfg(not(feature = "live_socket_client"))]
    let response = pooled_request(learning_rsocket_url, payload)
        .await
        .context("Learning Scout feedback request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid result")?
    {
        ScoutCoordinatorResponse::Feedback(acknowledgement) => Ok(acknowledgement),
        _ => bail!("Learning returned the wrong Scout operation response"),
    }
}

pub async fn request_scout_profile_snapshot(learning_rsocket_url: &str) -> anyhow::Result<Value> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(
                &ScoutCoordinatorRequest::ProfileSnapshot,
            )?)
            .build(),
    )
    .await
    .context("Learning Scout profile snapshot request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid result")?
    {
        ScoutCoordinatorResponse::ProfileSnapshot(snapshot) => Ok(snapshot),
        _ => bail!("Learning returned the wrong Scout operation response"),
    }
}

pub async fn request_scout_profile_snapshot_for(
    learning_rsocket_url: &str,
    symbols: Vec<String>,
    strategies: Vec<String>,
) -> anyhow::Result<Value> {
    validate_learning_rsocket_url(learning_rsocket_url)?;
    let response = pooled_request(
        learning_rsocket_url,
        Payload::builder()
            .set_data(serde_json::to_vec(
                &ScoutCoordinatorRequest::ProfileSnapshotFor {
                    symbols,
                    strategies,
                },
            )?)
            .build(),
    )
    .await
    .context("Learning Scout profile snapshot request failed")?;
    match serde_json::from_slice::<ScoutCoordinatorResponse>(
        response
            .data()
            .context("Learning coordinator response had no data")?,
    )
    .context("Learning coordinator response was not a valid result")?
    {
        ScoutCoordinatorResponse::ProfileSnapshot(snapshot) => Ok(snapshot),
        _ => bail!("Learning returned the wrong Scout operation response"),
    }
}

fn validate_learning_rsocket_url(url: &str) -> anyhow::Result<()> {
    if !(url.starts_with("ws://") || url.starts_with("wss://")) {
        bail!("Learning Scout coordination requires an RSocket WebSocket URL");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignment_and_result_round_trip_as_typed_messages() {
        let assignment = ScoutWorkAssignment {
            assignment_id: "assignment-1".into(),
            strategy: Strategy::LiveMomentum,
            mode: ScoutWorkMode::Evaluate,
            symbol: "BTC-USDT".into(),
            parameters: BTreeMap::from([("minimum_momentum".into(), 0.25)]),
            candidate: serde_json::json!({"symbol":"BTC-USDT"}),
        };
        let bytes = serde_json::to_vec(&assignment).unwrap();
        let decoded: ScoutWorkAssignment = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, assignment);

        let result = ScoutWorkResult {
            assignment_id: decoded.assignment_id,
            strategy: decoded.strategy,
            symbol: decoded.symbol,
            decision: ScoutWorkDecision::Enter,
            candidate: serde_json::json!({"symbol":"BTC-USDT"}),
            walk_forward_evidence: None,
        };
        let decoded: ScoutWorkResult =
            serde_json::from_slice(&serde_json::to_vec(&result).unwrap()).unwrap();
        assert_eq!(decoded, result);
    }

    #[test]
    fn worker_route_elapsed_time_is_optional_for_legacy_and_local_results() {
        let legacy = serde_json::json!({
            "request_id": "outcomes:live-momentum",
            "strategy": "live-momentum",
            "status": 200,
            "body": {"rows": []}
        });
        let decoded: ScoutWorkerRouteResult = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.elapsed_ms, None);
        assert!(
            serde_json::to_value(&decoded)
                .unwrap()
                .get("elapsed_ms")
                .is_none()
        );
    }

    #[test]
    fn candidate_batch_and_durable_ack_keep_source_identity_in_protocol_codec() {
        let request = ScoutCandidateBatch {
            request_id: "insights-scout-evaluate-v1:abcd".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![serde_json::json!({"symbol":"BTC-USDT","direction":"bullish"})],
        };
        let request = ScoutCoordinatorRequest::CandidateBatch(request);
        let decoded: ScoutCoordinatorRequest =
            serde_json::from_slice(&serde_json::to_vec(&request).unwrap()).unwrap();
        assert_eq!(decoded, request);

        let durable_request = ScoutCoordinatorRequest::CandidateBatchDurable(ScoutCandidateBatch {
            request_id: "insights-scout-evaluate-v1:durable".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![serde_json::json!({"symbol":"BTC-USDT","direction":"bearish"})],
        });
        let decoded: ScoutCoordinatorRequest =
            serde_json::from_slice(&serde_json::to_vec(&durable_request).unwrap()).unwrap();
        assert_eq!(decoded, durable_request);
        let durable_response =
            ScoutCoordinatorResponse::CandidateBatchDurable(ScoutCandidateBatchDurableResult {
                result: ScoutCandidateBatchResult {
                    request_id: "insights-scout-evaluate-v1:durable".into(),
                    assignments: Vec::new(),
                },
                payload_hash: "a".repeat(64),
            });
        let decoded: ScoutCoordinatorResponse =
            serde_json::from_slice(&serde_json::to_vec(&durable_response).unwrap()).unwrap();
        assert_eq!(decoded, durable_response);

        let ack = ScoutCoordinatorRequest::CandidateBatchAcknowledged {
            request_id: "insights-scout-evaluate-v1:abcd".into(),
            payload_hash: "a".repeat(64),
        };
        let decoded: ScoutCoordinatorRequest =
            serde_json::from_slice(&serde_json::to_vec(&ack).unwrap()).unwrap();
        assert_eq!(decoded, ack);
        let response = ScoutCoordinatorResponse::CandidateBatchAcknowledged {
            request_id: "insights-scout-evaluate-v1:abcd".into(),
        };
        let decoded: ScoutCoordinatorResponse =
            serde_json::from_slice(&serde_json::to_vec(&response).unwrap()).unwrap();
        assert_eq!(decoded, response);

        let reconciliation = ScoutCoordinatorRequest::CandidateBatchReceiptsReconcile {
            pending_request_ids: vec![
                "insights-scout-evaluate-v1:pending-1".into(),
                "insights-scout-evaluate-v1:pending-2".into(),
            ],
        };
        let decoded: ScoutCoordinatorRequest =
            serde_json::from_slice(&serde_json::to_vec(&reconciliation).unwrap()).unwrap();
        assert_eq!(decoded, reconciliation);
        let reconciled = ScoutCoordinatorResponse::CandidateBatchReceiptsReconciled {
            acknowledged_receipts: 12,
        };
        let decoded: ScoutCoordinatorResponse =
            serde_json::from_slice(&serde_json::to_vec(&reconciled).unwrap()).unwrap();
        assert_eq!(decoded, reconciled);
    }

    #[test]
    fn durable_candidate_hash_is_independent_of_nested_json_key_order() {
        let make_batch = |signal: &str| ScoutCandidateBatch {
            request_id: "same-source-id".into(),
            mode: ScoutWorkMode::Evaluate,
            signals: vec![serde_json::from_str(signal).unwrap()],
        };
        let unsorted = make_batch(
            r#"{"symbol":"BTC-USDT","components":{"z_metric":1.0,"a_metric":{"y":2,"b":3}},"direction":"bullish"}"#,
        );
        let sorted = make_batch(
            r#"{"components":{"a_metric":{"b":3,"y":2},"z_metric":1.0},"direction":"bullish","symbol":"BTC-USDT"}"#,
        );
        assert_eq!(
            canonical_scout_candidate_batch_payload_hash(&unsorted).unwrap(),
            canonical_scout_candidate_batch_payload_hash(&sorted).unwrap()
        );
        let changed = make_batch(
            r#"{"components":{"a_metric":{"b":4,"y":2},"z_metric":1.0},"direction":"bullish","symbol":"BTC-USDT"}"#,
        );
        assert_ne!(
            canonical_scout_candidate_batch_payload_hash(&sorted).unwrap(),
            canonical_scout_candidate_batch_payload_hash(&changed).unwrap()
        );
    }

    #[test]
    fn coordinator_url_validation_refuses_http_fallback() {
        assert!(validate_learning_rsocket_url("http://learning:3010").is_err());
        assert!(validate_learning_rsocket_url("ws://learning:10010").is_ok());
    }

    #[tokio::test]
    async fn service_route_requests_reuse_a_pooled_rsocket_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ServiceResponder;

        #[rsocket_rust::async_trait]
        impl RSocket for ServiceResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(
                &self,
                request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: ScoutCoordinatorRequest =
                    serde_json::from_slice(request.data().expect("request payload"))
                        .expect("valid request");
                let ScoutCoordinatorRequest::WorkerRoute(request) = request else {
                    bail!("expected worker route")
                };
                let response = ScoutCoordinatorResponse::WorkerRoute(ScoutCoordinatorRouteResult {
                    request_id: request.request_id,
                    status: 204,
                    body: Value::Null,
                });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).expect("serialize response"))
                        .build(),
                ))
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let accept_counter = Arc::clone(&accepted_connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                accept_counter.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(ServiceResponder))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        for request_id in ["insights-1", "insights-2"] {
            let response = request_scout_service_route_with_timeouts(
                &endpoint,
                &ScoutCoordinatorRouteCommand {
                    request_id: request_id.into(),
                    strategy: None,
                    method: ScoutWorkerHttpMethod::Post,
                    path: "/internal/auto-trader/signal".into(),
                    payload: serde_json::json!({"symbol":request_id}),
                },
                std::time::Duration::from_secs(2),
                std::time::Duration::from_secs(120),
            )
            .await
            .unwrap();
            assert_eq!(response.status, 204);
            assert_eq!(response.request_id, request_id);
        }

        assert_eq!(accepted_connections.load(Ordering::Relaxed), 1);
        rsocket_client_pool().lock().unwrap().remove(&endpoint);
        server_task.abort();
    }

    #[cfg(feature = "service")]
    #[tokio::test]
    async fn timed_out_learning_requests_invalidate_the_pooled_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;

        struct SlowResponder;

        #[rsocket_rust::async_trait]
        impl RSocket for SlowResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }

            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }

            async fn request_response(
                &self,
                _request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                Ok(None)
            }

            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }

            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(|_setup, _socket| Ok(Box::new(SlowResponder))))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        rsocket_client_pool().lock().unwrap().remove(&endpoint);
        let request = Payload::builder().set_data(b"test".to_vec()).build();
        assert!(
            pooled_request_with_timeouts(
                &endpoint,
                request,
                std::time::Duration::from_secs(2),
                std::time::Duration::from_millis(10),
            )
            .await
            .is_err()
        );
        assert!(
            !rsocket_client_pool()
                .lock()
                .unwrap()
                .contains_key(&endpoint)
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn learning_route_requests_reuse_a_pooled_rsocket_connection() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct LearningResponder;

        #[rsocket_rust::async_trait]
        impl RSocket for LearningResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }
            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }
            async fn request_response(
                &self,
                request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: ScoutCoordinatorRequest =
                    serde_json::from_slice(request.data().expect("request payload"))
                        .expect("valid request");
                let ScoutCoordinatorRequest::LearningRoute(request) = request else {
                    bail!("expected Learning route")
                };
                let response =
                    ScoutCoordinatorResponse::LearningRoute(ScoutCoordinatorRouteResult {
                        request_id: request.request_id,
                        status: 200,
                        body: serde_json::json!({"ok":true}),
                    });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).expect("serialize response"))
                        .build(),
                ))
            }
            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let accept_counter = Arc::clone(&accepted_connections);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                accept_counter.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(LearningResponder))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        for request_id in ["learning-1", "learning-2"] {
            let response = request_learning_route(
                &endpoint,
                &ScoutCoordinatorRouteCommand {
                    request_id: request_id.into(),
                    strategy: None,
                    method: ScoutWorkerHttpMethod::Get,
                    path: "/summary".into(),
                    payload: Value::Null,
                },
            )
            .await
            .unwrap();
            assert_eq!(response.status, 200);
            assert_eq!(response.request_id, request_id);
        }

        assert_eq!(accepted_connections.load(Ordering::Relaxed), 1);
        rsocket_client_pool().lock().unwrap().remove(&endpoint);
        server_task.abort();
    }

    #[tokio::test]
    async fn transport_error_evicts_pooled_client_for_the_next_request() {
        use rsocket_rust_transport_websocket::WebsocketServerTransport;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct FlakyLearningResponder(Arc<AtomicUsize>);

        #[rsocket_rust::async_trait]
        impl RSocket for FlakyLearningResponder {
            async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }
            async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
                bail!("unsupported")
            }
            async fn request_response(
                &self,
                request: Payload,
            ) -> rsocket_rust::Result<Option<Payload>> {
                let request: ScoutCoordinatorRequest =
                    serde_json::from_slice(request.data().expect("request payload"))
                        .expect("valid request");
                let ScoutCoordinatorRequest::LearningRoute(request) = request else {
                    bail!("expected Learning route")
                };
                if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                    bail!("simulated stale transport");
                }
                let response =
                    ScoutCoordinatorResponse::LearningRoute(ScoutCoordinatorRouteResult {
                        request_id: request.request_id,
                        status: 200,
                        body: Value::Null,
                    });
                Ok(Some(
                    Payload::builder()
                        .set_data(serde_json::to_vec(&response).expect("serialize response"))
                        .build(),
                ))
            }
            fn request_stream(&self, _request: Payload) -> Flux<rsocket_rust::Result<Payload>> {
                Box::pin(futures_util::stream::empty())
            }
            fn request_channel(
                &self,
                requests: Flux<rsocket_rust::Result<Payload>>,
            ) -> Flux<rsocket_rust::Result<Payload>> {
                requests
            }
        }

        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let accept_counter = Arc::clone(&accepted_connections);
        let requests = Arc::new(AtomicUsize::new(0));
        let request_counter = Arc::clone(&requests);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                accept_counter.fetch_add(1, Ordering::Relaxed);
                Ok(Box::new(FlakyLearningResponder(Arc::clone(
                    &request_counter,
                ))))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let request = |request_id: &str| ScoutCoordinatorRouteCommand {
            request_id: request_id.into(),
            strategy: None,
            method: ScoutWorkerHttpMethod::Get,
            path: "/summary".into(),
            payload: Value::Null,
        };
        assert!(
            request_learning_route(&endpoint, &request("failed"))
                .await
                .is_err()
        );
        let response = request_learning_route(&endpoint, &request("reconnected"))
            .await
            .unwrap();
        assert_eq!(response.request_id, "reconnected");
        assert_eq!(accepted_connections.load(Ordering::Relaxed), 2);
        assert_eq!(requests.load(Ordering::Relaxed), 2);

        rsocket_client_pool().lock().unwrap().remove(&endpoint);
        server_task.abort();
    }
}
