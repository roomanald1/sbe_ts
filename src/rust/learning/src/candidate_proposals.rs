//! Durable, manual-review-only lifecycle for canonical strategy candidates.
//!
//! This is deliberately separate from `StrategyProfile`: proposals are not
//! executable settings. An explicit manual publication request may send an
//! approved proposal to AutoTrader for isolated, disabled loading.

use axum::{
    Json,
    extract::{Path as AxumPath, State},
    http::StatusCode,
};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::path::Path;
use strategy::{
    CandidateConfigurationIdentity, ConfigurationApproval, ConfigurationHardLimits,
    ConfigurationRollback, ConfigurationValidationContext, ConfiguredCandidate, PromotionState,
    StrategyConfiguration,
};

use crate::ServiceState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProposalRequest {
    pub configuration: StrategyConfiguration,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ApprovalRequest {
    pub approver_id: String,
    pub content_hash: String,
    pub approved_at_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PublicationRequest {
    pub content_hash: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RollbackRequest {
    pub candidate_configuration_identity: CandidateConfigurationIdentity,
    pub reason: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProposalResponse {
    pub candidate: ConfiguredCandidate,
    pub review_policy: &'static str,
    /// Historical load receipt; it is not evidence the candidate is order-enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publication_receipt: Option<PublicationReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_receipt: Option<RollbackReceipt>,
    pub last_known_remote_state: &'static str,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PublicationReceipt {
    pub candidate_configuration_identity: CandidateConfigurationIdentity,
    pub loaded: CandidateConfigurationLoadReceipt,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CandidateConfigurationLoadReceipt {
    pub content_hash: String,
    pub loaded_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RollbackReceipt {
    pub candidate_configuration_identity: CandidateConfigurationIdentity,
    pub rollback: ConfigurationRollback,
}

fn ensure_table(path: &Path) -> Result<rusqlite::Connection, String> {
    let connection = crate::open_state_db(path)?;
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS learning_configuration_proposals (
             candidate_id TEXT NOT NULL,
             configuration_version INTEGER NOT NULL,
             content_hash TEXT NOT NULL,
             payload TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL,
             PRIMARY KEY(candidate_id, configuration_version)
         );
         CREATE TABLE IF NOT EXISTS learning_configuration_publications (
             candidate_id TEXT NOT NULL,
             configuration_version INTEGER NOT NULL,
             content_hash TEXT NOT NULL,
             receipt TEXT NOT NULL,
             published_at_ms INTEGER NOT NULL,
             PRIMARY KEY(candidate_id, configuration_version)
         );
         CREATE TABLE IF NOT EXISTS learning_configuration_rollbacks (
             candidate_id TEXT NOT NULL,
             configuration_version INTEGER NOT NULL,
             content_hash TEXT NOT NULL,
             receipt TEXT NOT NULL,
             rolled_back_at_ms INTEGER NOT NULL,
             PRIMARY KEY(candidate_id, configuration_version)
         );",
        )
        .map_err(|e| format!("could not initialize Learning configuration proposals: {e}"))?;
    Ok(connection)
}

fn load(
    path: &Path,
    candidate_id: &str,
    version: u64,
) -> Result<Option<ConfiguredCandidate>, String> {
    let connection = ensure_table(path)?;
    let version =
        i64::try_from(version).map_err(|_| "configuration version is out of range".to_string())?;
    let payload = connection.query_row(
        "SELECT payload FROM learning_configuration_proposals WHERE candidate_id = ?1 AND configuration_version = ?2",
        rusqlite::params![candidate_id, version], |row| row.get::<_, String>(0),
    ).optional().map_err(|e| format!("could not read Learning configuration proposal: {e}"))?;
    payload
        .map(|payload| {
            serde_json::from_str(&payload)
                .map_err(|e| format!("stored Learning proposal is invalid: {e}"))
        })
        .transpose()
}

fn store(path: &Path, candidate: &ConfiguredCandidate, now_ms: u64) -> Result<(), String> {
    let version = i64::try_from(candidate.configuration.configuration_version)
        .map_err(|_| "configuration version is out of range".to_string())?;
    let created_at =
        i64::try_from(now_ms).map_err(|_| "proposal timestamp is out of range".to_string())?;
    let payload = serde_json::to_string(candidate)
        .map_err(|e| format!("could not serialize Learning proposal: {e}"))?;
    let mut connection = ensure_table(path)?;
    let tx = connection
        .transaction()
        .map_err(|e| format!("could not begin Learning proposal transaction: {e}"))?;
    let existing: Option<(String, String)> = tx.query_row(
        "SELECT content_hash, payload FROM learning_configuration_proposals WHERE candidate_id = ?1 AND configuration_version = ?2",
        rusqlite::params![candidate.configuration.candidate_id, version],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional().map_err(|e| format!("could not inspect existing Learning proposal: {e}"))?;
    if let Some((existing_hash, existing_payload)) = existing {
        if existing_hash != candidate.content_hash {
            return Err("candidate/version already exists with different immutable content".into());
        }
        let old: ConfiguredCandidate = serde_json::from_str(&existing_payload)
            .map_err(|e| format!("stored Learning proposal is invalid: {e}"))?;
        if old.promotion_state == PromotionState::Approved
            && candidate.promotion_state != PromotionState::Approved
        {
            return Err("proposal update cannot replace an existing approval".into());
        }
    }
    tx.execute(
        "INSERT INTO learning_configuration_proposals(candidate_id, configuration_version, content_hash, payload, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(candidate_id, configuration_version) DO UPDATE SET
           content_hash = excluded.content_hash, payload = excluded.payload
         WHERE learning_configuration_proposals.content_hash = excluded.content_hash",
        rusqlite::params![candidate.configuration.candidate_id, version, candidate.content_hash, payload, created_at],
    ).map_err(|e| format!("could not persist Learning proposal: {e}"))?;
    let stored_hash: String = tx.query_row(
        "SELECT content_hash FROM learning_configuration_proposals WHERE candidate_id = ?1 AND configuration_version = ?2",
        rusqlite::params![candidate.configuration.candidate_id, version], |row| row.get(0),
    ).map_err(|e| format!("could not verify Learning proposal identity: {e}"))?;
    if stored_hash != candidate.content_hash {
        return Err("candidate/version already exists with different immutable content".into());
    }
    tx.commit()
        .map_err(|e| format!("could not commit Learning proposal: {e}"))
}

fn load_receipt(
    path: &Path,
    candidate_id: &str,
    version: u64,
    expected_hash: &str,
) -> Result<Option<PublicationReceipt>, String> {
    let connection = ensure_table(path)?;
    let version =
        i64::try_from(version).map_err(|_| "configuration version is out of range".to_string())?;
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT content_hash, receipt FROM learning_configuration_publications
             WHERE candidate_id = ?1 AND configuration_version = ?2",
            rusqlite::params![candidate_id, version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| format!("could not read Learning publication receipt: {error}"))?;
    let Some((stored_hash, payload)) = row else {
        return Ok(None);
    };
    if stored_hash != expected_hash {
        return Err("stored publication receipt is bound to a different candidate hash".into());
    }
    let receipt: PublicationReceipt = serde_json::from_str(&payload)
        .map_err(|error| format!("stored Learning publication receipt is invalid: {error}"))?;
    if receipt.candidate_configuration_identity.candidate_id != candidate_id
        || receipt
            .candidate_configuration_identity
            .configuration_version
            != version as u64
        || receipt.candidate_configuration_identity.content_hash != expected_hash
        || receipt.loaded.content_hash != expected_hash
        || receipt.loaded.loaded_at_ms == 0
    {
        return Err(
            "stored Learning load receipt has a mismatched identity or content hash".into(),
        );
    }
    Ok(Some(receipt))
}

fn store_receipt(
    path: &Path,
    candidate: &ConfiguredCandidate,
    receipt: &PublicationReceipt,
    now_ms: u64,
) -> Result<(), String> {
    if candidate.promotion_state != PromotionState::Approved
        || candidate.validation_state != strategy::ConfigurationValidationState::SchemaValid
        || candidate.enabled
        || candidate.automatic_promotion
        || candidate.activation.is_some()
        || receipt.candidate_configuration_identity != candidate.identity()
        || receipt.loaded.content_hash != candidate.content_hash
        || receipt.loaded.loaded_at_ms == 0
    {
        return Err(
            "AutoTrader load receipt does not match the disabled approved candidate".into(),
        );
    }
    let version = i64::try_from(candidate.configuration.configuration_version)
        .map_err(|_| "configuration version is out of range".to_string())?;
    let published_at =
        i64::try_from(now_ms).map_err(|_| "publication timestamp is out of range".to_string())?;
    let payload = serde_json::to_string(receipt)
        .map_err(|error| format!("could not serialize Learning publication receipt: {error}"))?;
    let connection = ensure_table(path)?;
    connection
        .execute(
            "INSERT INTO learning_configuration_publications
             (candidate_id, configuration_version, content_hash, receipt, published_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(candidate_id, configuration_version) DO NOTHING",
            rusqlite::params![
                candidate.configuration.candidate_id,
                version,
                candidate.content_hash,
                payload,
                published_at
            ],
        )
        .map_err(|error| format!("could not persist Learning publication receipt: {error}"))?;
    if load_receipt(
        path,
        &candidate.configuration.candidate_id,
        candidate.configuration.configuration_version,
        &candidate.content_hash,
    )?
    .as_ref()
        != Some(receipt)
    {
        return Err(
            "a different publication receipt is already recorded for this candidate".into(),
        );
    }
    Ok(())
}

fn load_rollback_receipt(
    path: &Path,
    candidate_id: &str,
    version: u64,
    expected_hash: &str,
) -> Result<Option<RollbackReceipt>, String> {
    let connection = ensure_table(path)?;
    let version =
        i64::try_from(version).map_err(|_| "configuration version is out of range".to_string())?;
    let row: Option<(String, String)> = connection
        .query_row(
            "SELECT content_hash, receipt FROM learning_configuration_rollbacks
             WHERE candidate_id = ?1 AND configuration_version = ?2",
            rusqlite::params![candidate_id, version],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| format!("could not read Learning rollback receipt: {error}"))?;
    let Some((stored_hash, payload)) = row else {
        return Ok(None);
    };
    if stored_hash != expected_hash {
        return Err("stored rollback receipt is bound to a different candidate hash".into());
    }
    let receipt: RollbackReceipt = serde_json::from_str(&payload)
        .map_err(|error| format!("stored Learning rollback receipt is invalid: {error}"))?;
    if receipt.candidate_configuration_identity.candidate_id != candidate_id
        || receipt
            .candidate_configuration_identity
            .configuration_version
            != version as u64
        || receipt.candidate_configuration_identity.content_hash != expected_hash
        || receipt.rollback.rolled_back_at_ms == 0
        || receipt.rollback.reason.trim().is_empty()
    {
        return Err(
            "stored Learning rollback receipt has a mismatched identity or content hash".into(),
        );
    }
    Ok(Some(receipt))
}

fn store_rollback_receipt(
    path: &Path,
    candidate: &ConfiguredCandidate,
    receipt: &RollbackReceipt,
) -> Result<(), String> {
    if receipt.candidate_configuration_identity != candidate.identity()
        || receipt.rollback.rolled_back_at_ms == 0
        || receipt.rollback.reason.trim().is_empty()
    {
        return Err("AutoTrader rollback receipt does not match the candidate identity".into());
    }
    let version = i64::try_from(candidate.configuration.configuration_version)
        .map_err(|_| "configuration version is out of range".to_string())?;
    let rolled_back_at = i64::try_from(receipt.rollback.rolled_back_at_ms)
        .map_err(|_| "rollback timestamp is out of range".to_string())?;
    let payload = serde_json::to_string(receipt)
        .map_err(|error| format!("could not serialize Learning rollback receipt: {error}"))?;
    let connection = ensure_table(path)?;
    connection
        .execute(
            "INSERT INTO learning_configuration_rollbacks
             (candidate_id, configuration_version, content_hash, receipt, rolled_back_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(candidate_id, configuration_version) DO NOTHING",
            rusqlite::params![
                candidate.configuration.candidate_id,
                version,
                candidate.content_hash,
                payload,
                rolled_back_at
            ],
        )
        .map_err(|error| format!("could not persist Learning rollback receipt: {error}"))?;
    if load_rollback_receipt(
        path,
        &candidate.configuration.candidate_id,
        candidate.configuration.configuration_version,
        &candidate.content_hash,
    )?
    .as_ref()
        != Some(receipt)
    {
        return Err("a different rollback receipt is already recorded for this candidate".into());
    }
    Ok(())
}

fn last_known_remote_state(
    publication: Option<&PublicationReceipt>,
    rollback: Option<&RollbackReceipt>,
) -> &'static str {
    if rollback.is_some() {
        "rolled_back"
    } else if publication.is_some() {
        "loaded"
    } else {
        "not_published"
    }
}

pub(super) async fn propose(
    State(service): State<ServiceState>,
    Json(request): Json<ProposalRequest>,
) -> Result<(StatusCode, Json<ProposalResponse>), (StatusCode, String)> {
    // Learning owns the canonical symbol allowlist. SchemaOnly validation
    // checks shape and known component schemas, not execution readiness;
    // AutoTrader later validates with its trusted runtime catalog.
    let context = ConfigurationValidationContext::for_schema_proposals(
        strategy::autotrader_allowed_symbols()
            .iter()
            .map(|symbol| (*symbol).to_owned())
            .collect(),
        // These are intentionally not treated as executable runtime limits.
        Default::default(),
        Default::default(),
        ConfigurationHardLimits {
            supports_short_execution: false,
            maximum_allocation_fraction: 0.0,
            maximum_position_notional_usd: 0.0,
            maximum_stop_risk_usd: 0.0,
        },
    );
    let candidate = create_proposal(
        &service.path,
        request.configuration,
        &context,
        crate::now_ms(),
    )
    .map_err(|(status, message)| (status, message))?;
    Ok((
        StatusCode::CREATED,
        Json(ProposalResponse {
            candidate,
            review_policy: "manual_review_observation_only",
            publication_receipt: None,
            rollback_receipt: None,
            last_known_remote_state: "not_published",
        }),
    ))
}

fn create_proposal(
    path: &Path,
    configuration: StrategyConfiguration,
    context: &ConfigurationValidationContext,
    now_ms: u64,
) -> Result<ConfiguredCandidate, (StatusCode, String)> {
    let mut candidate = ConfiguredCandidate::new(configuration)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    candidate
        .submit_for_approval(context)
        .map_err(|issues| (StatusCode::UNPROCESSABLE_ENTITY, format_issues(&issues)))?;
    store(path, &candidate, now_ms).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(candidate)
}

pub(super) async fn approve(
    State(service): State<ServiceState>,
    AxumPath((candidate_id, version)): AxumPath<(String, u64)>,
    Json(request): Json<ApprovalRequest>,
) -> Result<Json<ProposalResponse>, (StatusCode, String)> {
    let mut candidate = load(&service.path, &candidate_id, version)
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "candidate proposal not found".into()))?;
    if request.content_hash != candidate.content_hash {
        return Err((
            StatusCode::CONFLICT,
            "approval content hash is stale".into(),
        ));
    }
    candidate
        .approve(ConfigurationApproval {
            approver_id: request.approver_id,
            approved_content_hash: request.content_hash,
            approved_at_ms: request.approved_at_ms,
        })
        .map_err(|issue| {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("{}: {}", issue.path, issue.message),
            )
        })?;
    store(&service.path, &candidate, crate::now_ms()).map_err(internal)?;
    Ok(Json(ProposalResponse {
        candidate,
        review_policy: "manual_review_observation_only",
        publication_receipt: None,
        rollback_receipt: None,
        last_known_remote_state: "not_published",
    }))
}

pub(super) async fn get(
    State(service): State<ServiceState>,
    AxumPath((candidate_id, version)): AxumPath<(String, u64)>,
) -> Result<Json<ProposalResponse>, (StatusCode, String)> {
    let candidate = load(&service.path, &candidate_id, version)
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "candidate proposal not found".into()))?;
    let publication_receipt = load_receipt(
        &service.path,
        &candidate_id,
        version,
        &candidate.content_hash,
    )
    .map_err(internal)?;
    let rollback_receipt = load_rollback_receipt(
        &service.path,
        &candidate_id,
        version,
        &candidate.content_hash,
    )
    .map_err(internal)?;
    Ok(Json(ProposalResponse {
        candidate,
        review_policy: "manual_review_observation_only",
        last_known_remote_state: last_known_remote_state(
            publication_receipt.as_ref(),
            rollback_receipt.as_ref(),
        ),
        publication_receipt,
        rollback_receipt,
    }))
}

pub(super) async fn publish(
    State(service): State<ServiceState>,
    AxumPath((candidate_id, version)): AxumPath<(String, u64)>,
    Json(request): Json<PublicationRequest>,
) -> Result<Json<ProposalResponse>, (StatusCode, String)> {
    let candidate = load(&service.path, &candidate_id, version)
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "candidate proposal not found".into()))?;
    if candidate.promotion_state != PromotionState::Approved
        || candidate.validation_state != strategy::ConfigurationValidationState::SchemaValid
        || candidate.enabled
        || candidate.automatic_promotion
        || candidate.activation.is_some()
        || request.content_hash != candidate.content_hash
        || candidate
            .approval
            .as_ref()
            .is_none_or(|approval| approval.approved_content_hash != candidate.content_hash)
    {
        return Err((
            StatusCode::CONFLICT,
            "load requires the exact disabled, manually approved candidate hash".into(),
        ));
    }
    if let Some(receipt) = load_receipt(
        &service.path,
        &candidate_id,
        version,
        &candidate.content_hash,
    )
    .map_err(internal)?
    {
        let rollback_receipt = load_rollback_receipt(
            &service.path,
            &candidate_id,
            version,
            &candidate.content_hash,
        )
        .map_err(internal)?;
        return Ok(Json(ProposalResponse {
            candidate,
            review_policy: "manual_review_observation_only",
            last_known_remote_state: last_known_remote_state(
                Some(&receipt),
                rollback_receipt.as_ref(),
            ),
            publication_receipt: Some(receipt),
            rollback_receipt,
        }));
    }

    let base = std::env::var("AUTO_TRADER_HTTP_URL")
        .unwrap_or_else(|_| "http://auto-trader:3005".to_owned());
    let response = reqwest::Client::new()
        .post(format!(
            "{}/internal/strategy/configured-candidates",
            base.trim_end_matches('/')
        ))
        .json(&candidate)
        .send()
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("AutoTrader candidate publication failed: {error}"),
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        let message = response.text().await.unwrap_or_default();
        let learning_status = if status == reqwest::StatusCode::CONFLICT {
            StatusCode::CONFLICT
        } else if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            StatusCode::PAYLOAD_TOO_LARGE
        } else if status.is_client_error() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::BAD_GATEWAY
        };
        return Err((
            learning_status,
            format!("AutoTrader rejected candidate publication ({status}): {message}"),
        ));
    }
    let receipt: PublicationReceipt = response.json().await.map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("AutoTrader returned an invalid load receipt: {error}"),
        )
    })?;
    store_receipt(&service.path, &candidate, &receipt, crate::now_ms()).map_err(internal)?;
    Ok(Json(ProposalResponse {
        candidate,
        review_policy: "manual_review_observation_only",
        last_known_remote_state: "loaded",
        publication_receipt: Some(receipt),
        rollback_receipt: None,
    }))
}

pub(super) async fn rollback(
    State(service): State<ServiceState>,
    AxumPath((candidate_id, version)): AxumPath<(String, u64)>,
    Json(request): Json<RollbackRequest>,
) -> Result<Json<ProposalResponse>, (StatusCode, String)> {
    let candidate = load(&service.path, &candidate_id, version)
        .map_err(internal)?
        .ok_or((StatusCode::NOT_FOUND, "candidate proposal not found".into()))?;
    let recomputed_hash = candidate
        .configuration
        .content_hash()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if request.candidate_configuration_identity != candidate.identity()
        || candidate.content_hash != recomputed_hash
    {
        return Err((
            StatusCode::CONFLICT,
            "rollback identity does not match the exact stored candidate hash/version".into(),
        ));
    }
    if request.reason.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "rollback reason is required".into(),
        ));
    }
    if let Some(rollback_receipt) = load_rollback_receipt(
        &service.path,
        &candidate_id,
        version,
        &candidate.content_hash,
    )
    .map_err(internal)?
    {
        let publication_receipt = load_receipt(
            &service.path,
            &candidate_id,
            version,
            &candidate.content_hash,
        )
        .map_err(internal)?;
        return Ok(Json(ProposalResponse {
            candidate,
            review_policy: "manual_review_observation_only",
            last_known_remote_state: "rolled_back",
            publication_receipt,
            rollback_receipt: Some(rollback_receipt),
        }));
    }

    let base = std::env::var("AUTO_TRADER_HTTP_URL")
        .unwrap_or_else(|_| "http://auto-trader:3005".to_owned());
    let response = reqwest::Client::new()
        .post(format!(
            "{}/internal/strategy/configured-candidates/rollback",
            base.trim_end_matches('/')
        ))
        .json(&request)
        .send()
        .await
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("AutoTrader candidate rollback failed: {error}"),
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        let message = response.text().await.unwrap_or_default();
        let learning_status = if status == reqwest::StatusCode::CONFLICT {
            StatusCode::CONFLICT
        } else if status == reqwest::StatusCode::NOT_FOUND {
            StatusCode::NOT_FOUND
        } else if status == reqwest::StatusCode::BAD_REQUEST {
            StatusCode::BAD_REQUEST
        } else if status == reqwest::StatusCode::PAYLOAD_TOO_LARGE {
            StatusCode::PAYLOAD_TOO_LARGE
        } else if status.is_client_error() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::BAD_GATEWAY
        };
        return Err((
            learning_status,
            format!("AutoTrader rejected candidate rollback ({status}): {message}"),
        ));
    }
    let rollback_receipt: RollbackReceipt = response.json().await.map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("AutoTrader returned an invalid rollback receipt: {error}"),
        )
    })?;
    store_rollback_receipt(&service.path, &candidate, &rollback_receipt).map_err(internal)?;
    let publication_receipt = load_receipt(
        &service.path,
        &candidate_id,
        version,
        &candidate.content_hash,
    )
    .map_err(internal)?;
    Ok(Json(ProposalResponse {
        candidate,
        review_policy: "manual_review_observation_only",
        last_known_remote_state: "rolled_back",
        publication_receipt,
        rollback_receipt: Some(rollback_receipt),
    }))
}

fn internal(error: String) -> (StatusCode, String) {
    (StatusCode::INTERNAL_SERVER_ERROR, error)
}
fn format_issues(issues: &[strategy::ConfigurationValidationIssue]) -> String {
    issues
        .iter()
        .map(|issue| format!("{}: {}", issue.path, issue.message))
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU64, Ordering};
    use strategy::{
        CandidateRiskSettings, CandidateSource, ComponentConfiguration, ComponentPredicate,
        ConditionExpression, ExitComponent, ExitPolicy, ExitRule, MarketDefinition,
        STRATEGY_CONFIGURATION_SCHEMA_VERSION, SignalTiming, SimultaneousExitResolution,
        StrategyComponent, TradeDirection,
    };

    fn context() -> ConfigurationValidationContext {
        ConfigurationValidationContext::for_schema_proposals(
            ["BTC-USDT".to_string()].into_iter().collect(),
            ["1m".to_string()].into_iter().collect(),
            BTreeSet::new(),
            ConfigurationHardLimits {
                supports_short_execution: false,
                maximum_allocation_fraction: 0.1,
                maximum_position_notional_usd: 1000.0,
                maximum_stop_risk_usd: 10.0,
            },
        )
    }

    fn candidate() -> ConfiguredCandidate {
        ConfiguredCandidate::new(StrategyConfiguration {
            schema_version: STRATEGY_CONFIGURATION_SCHEMA_VERSION,
            candidate_id: "learning-test".into(),
            configuration_version: 1,
            parent: None,
            source: CandidateSource::Manual,
            signal_timing: SignalTiming::CompletedCandle,
            market: MarketDefinition {
                symbols: vec!["BTC-USDT".into()],
                universe: None,
                signal_timeframe: "1m".into(),
                direction: TradeDirection::Long,
                reference_markets: vec![],
                minimum_warmup_bars: 1,
            },
            entry: ConditionExpression::Component(ComponentConfiguration {
                component: StrategyComponent::Sma,
                version: 1,
                predicate: ComponentPredicate::PriceAbove,
                parameters: [
                    (
                        "lookback".to_owned(),
                        strategy::ComponentParameter::Integer(5),
                    ),
                    (
                        "price_field".to_owned(),
                        strategy::ComponentParameter::Text("close".into()),
                    ),
                ]
                .into_iter()
                .collect(),
                direction: None,
            }),
            regime: None,
            exits: ExitPolicy {
                ordered_rules: vec![ExitRule {
                    component: ExitComponent::FixedHoldingPeriod,
                    parameters: [("bars".to_owned(), strategy::ComponentParameter::Integer(5))]
                        .into_iter()
                        .collect(),
                }],
                simultaneous_resolution: SimultaneousExitResolution::FirstInOrder,
                signal_invalidation_condition: None,
            },
            risk: CandidateRiskSettings {
                allocation_fraction: 0.01,
                maximum_position_notional_usd: 100.0,
                maximum_stop_risk_usd: 1.0,
            },
            provenance: None,
        })
        .unwrap()
    }

    static NEXT_DATABASE_ID: AtomicU64 = AtomicU64::new(0);

    fn path() -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "learning-candidate-proposal-{}-{}-{}.sqlite",
            std::process::id(),
            crate::now_ms(),
            NEXT_DATABASE_ID.fetch_add(1, Ordering::Relaxed),
        ))
    }

    #[test]
    fn validated_proposal_manual_approval_survives_restart_and_profiles_are_separate() {
        let path = path();
        let candidate = create_proposal(&path, candidate().configuration, &context(), 10).unwrap();
        assert_eq!(
            candidate.validation_state,
            strategy::ConfigurationValidationState::SchemaValid
        );
        assert!(!candidate.enabled);
        let candidate_id = candidate.configuration.candidate_id.as_str();
        let mut loaded = load(
            &path,
            candidate_id,
            candidate.configuration.configuration_version,
        )
        .unwrap()
        .unwrap();
        loaded
            .approve(ConfigurationApproval {
                approver_id: "reviewer".into(),
                approved_content_hash: loaded.content_hash.clone(),
                approved_at_ms: 11,
            })
            .unwrap();
        store(&path, &loaded, 12).unwrap();
        let restarted = load(
            &path,
            candidate_id,
            candidate.configuration.configuration_version,
        )
        .unwrap()
        .unwrap();
        assert_eq!(restarted.promotion_state, PromotionState::Approved);
        assert_eq!(
            restarted.approval.as_ref().unwrap().approved_content_hash,
            restarted.content_hash
        );
        let receipt = PublicationReceipt {
            candidate_configuration_identity: restarted.identity(),
            loaded: CandidateConfigurationLoadReceipt {
                content_hash: restarted.content_hash.clone(),
                loaded_at_ms: 13,
            },
        };
        store_receipt(&path, &restarted, &receipt, 14).unwrap();
        let receipt_json = serde_json::to_value(&receipt).unwrap();
        assert!(receipt_json.get("loaded").is_some());
        assert!(receipt_json.get("activation").is_none());
        assert_eq!(
            load_receipt(
                &path,
                candidate_id,
                candidate.configuration.configuration_version,
                &restarted.content_hash,
            )
            .unwrap(),
            Some(receipt.clone())
        );
        let rollback_receipt = RollbackReceipt {
            candidate_configuration_identity: restarted.identity(),
            rollback: ConfigurationRollback {
                rolled_back_at_ms: 15,
                reason: "reviewer withdrew loaded configuration".into(),
            },
        };
        store_rollback_receipt(&path, &restarted, &rollback_receipt).unwrap();
        assert_eq!(
            load_rollback_receipt(
                &path,
                candidate_id,
                candidate.configuration.configuration_version,
                &restarted.content_hash,
            )
            .unwrap(),
            Some(rollback_receipt.clone())
        );
        assert_eq!(
            last_known_remote_state(Some(&receipt), Some(&rollback_receipt)),
            "rolled_back"
        );
        assert_eq!(restarted.promotion_state, PromotionState::Approved);
        assert_eq!(
            restarted.validation_state,
            strategy::ConfigurationValidationState::SchemaValid
        );
        assert!(restarted.activation.is_none());
        assert!(!restarted.enabled);
        let connection = ensure_table(&path).unwrap();
        let profile_count: i64 = connection
            .query_row("SELECT COUNT(*) FROM learning_active_profiles", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(profile_count, 0);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn no_risk_caps_remain_manually_approved_hash_bound_and_loaded_disabled() {
        let path = path();
        let mut configuration = candidate().configuration;
        configuration.candidate_id = "learning-no-risk-caps".into();
        configuration.risk = CandidateRiskSettings::default();
        let proposed = create_proposal(&path, configuration, &context(), 20).unwrap();

        assert!(proposed.configuration.risk.is_unset());
        assert_eq!(
            proposed.validation_state,
            strategy::ConfigurationValidationState::SchemaValid
        );
        assert_eq!(proposed.promotion_state, PromotionState::PendingApproval);
        assert!(!proposed.enabled);
        assert!(!proposed.automatic_promotion);
        assert!(proposed.activation.is_none());
        assert!(
            serde_json::to_value(&proposed.configuration)
                .unwrap()
                .get("risk")
                .is_none()
        );

        let mut approved = load(
            &path,
            &proposed.configuration.candidate_id,
            proposed.configuration.configuration_version,
        )
        .unwrap()
        .unwrap();
        let expected_hash = approved.content_hash.clone();
        approved
            .approve(ConfigurationApproval {
                approver_id: "manual-reviewer".into(),
                approved_content_hash: expected_hash.clone(),
                approved_at_ms: 21,
            })
            .unwrap();
        store(&path, &approved, 22).unwrap();

        let loaded_candidate = load(
            &path,
            &proposed.configuration.candidate_id,
            proposed.configuration.configuration_version,
        )
        .unwrap()
        .unwrap();
        assert_eq!(loaded_candidate.content_hash, expected_hash);
        assert_eq!(loaded_candidate.promotion_state, PromotionState::Approved);
        assert_eq!(
            loaded_candidate
                .approval
                .as_ref()
                .unwrap()
                .approved_content_hash,
            expected_hash
        );
        assert!(!loaded_candidate.enabled);
        assert!(!loaded_candidate.automatic_promotion);
        assert!(loaded_candidate.activation.is_none());

        let receipt = PublicationReceipt {
            candidate_configuration_identity: loaded_candidate.identity(),
            loaded: CandidateConfigurationLoadReceipt {
                content_hash: expected_hash.clone(),
                loaded_at_ms: 23,
            },
        };
        store_receipt(&path, &loaded_candidate, &receipt, 24).unwrap();
        assert_eq!(
            load_receipt(
                &path,
                &proposed.configuration.candidate_id,
                proposed.configuration.configuration_version,
                &expected_hash,
            )
            .unwrap(),
            Some(receipt)
        );
        let persisted_receipt = load_receipt(
            &path,
            &proposed.configuration.candidate_id,
            proposed.configuration.configuration_version,
            &expected_hash,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            last_known_remote_state(Some(&persisted_receipt), None),
            "loaded"
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn stale_hash_cannot_approve_and_unapproved_proposal_is_not_active() {
        let path = path();
        let candidate = create_proposal(&path, candidate().configuration, &context(), 10).unwrap();
        assert!(!candidate.enabled);
        let candidate_id = candidate.configuration.candidate_id.as_str();
        let version = candidate.configuration.configuration_version;
        let mut loaded = load(&path, candidate_id, version).unwrap().unwrap();
        let stale = loaded.content_hash.clone() + "stale";
        assert!(
            loaded
                .approve(ConfigurationApproval {
                    approver_id: "reviewer".into(),
                    approved_content_hash: stale,
                    approved_at_ms: 11
                })
                .is_err()
        );
        assert_eq!(loaded.promotion_state, PromotionState::PendingApproval);
        assert!(!loaded.enabled);
        assert_eq!(
            load(&path, candidate_id, version)
                .unwrap()
                .unwrap()
                .promotion_state,
            PromotionState::PendingApproval
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[test]
    fn publication_and_rollback_receipts_are_hash_bound_and_load_only() {
        let path = path();
        let mut approved =
            create_proposal(&path, candidate().configuration, &context(), 20).unwrap();
        approved
            .approve(ConfigurationApproval {
                approver_id: "manual-reviewer".into(),
                approved_content_hash: approved.content_hash.clone(),
                approved_at_ms: 21,
            })
            .unwrap();
        store(&path, &approved, 22).unwrap();

        let receipt = PublicationReceipt {
            candidate_configuration_identity: approved.identity(),
            loaded: CandidateConfigurationLoadReceipt {
                content_hash: approved.content_hash.clone(),
                loaded_at_ms: 23,
            },
        };

        let mut enabled = approved.clone();
        enabled.enabled = true;
        assert!(store_receipt(&path, &enabled, &receipt, 24).is_err());

        let mut auto_promoted = approved.clone();
        auto_promoted.automatic_promotion = true;
        assert!(store_receipt(&path, &auto_promoted, &receipt, 24).is_err());

        let mut mismatched_receipt = receipt.clone();
        mismatched_receipt.loaded.content_hash.push_str("stale");
        assert!(store_receipt(&path, &approved, &mismatched_receipt, 24).is_err());

        store_receipt(&path, &approved, &receipt, 24).unwrap();
        assert_eq!(
            load_receipt(
                &path,
                &approved.configuration.candidate_id,
                approved.configuration.configuration_version,
                &approved.content_hash,
            )
            .unwrap(),
            Some(receipt.clone())
        );
        assert!(
            load_receipt(
                &path,
                &approved.configuration.candidate_id,
                approved.configuration.configuration_version,
                &format!("{}stale", approved.content_hash),
            )
            .is_err()
        );

        let rollback = RollbackReceipt {
            candidate_configuration_identity: approved.identity(),
            rollback: ConfigurationRollback {
                rolled_back_at_ms: 25,
                reason: "manual reviewer revoked the loaded candidate".into(),
            },
        };
        store_rollback_receipt(&path, &approved, &rollback).unwrap();
        assert_eq!(
            load_rollback_receipt(
                &path,
                &approved.configuration.candidate_id,
                approved.configuration.configuration_version,
                &approved.content_hash,
            )
            .unwrap(),
            Some(rollback)
        );
        assert!(
            load_rollback_receipt(
                &path,
                &approved.configuration.candidate_id,
                approved.configuration.configuration_version,
                &format!("{}stale", approved.content_hash),
            )
            .is_err()
        );

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
