impl SignalStore {
    pub fn router(self) -> Router {
        let book_snapshot_store = self.clone();
        let research_feature_store = self.clone();
        let bounded_research_history_store = self.clone();
        let bounded_strategy_snapshot_history_store = self.clone();
        let external_market_store = self.clone();
        let auto_trader_store = self.clone();
        let auto_trader_funnel_snapshot_store = self.clone();
        let auto_trader_funnel_detail_store = self.clone();
        let audit_store = self.clone();
        let execution_audit_store = self.clone();
        let historical_audit_metrics_store = self.clone();
        Router::new()
            .route(
                "/internal/diagnostics/historical-audit-reads",
                get(move || {
                    let store = historical_audit_metrics_store.clone();
                    async move { Json(store.historical_audit_reads.snapshot()) }
                }),
            )
            .route(
                "/internal/strategy-snapshot-history",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<
                        StrategySnapshotHistoryQuery,
                    >| {
                        let store = bounded_strategy_snapshot_history_store.clone();
                        async move {
                            match store.strategy_snapshot_history(query).await {
                                Ok(page) => Ok(Json(page)),
                                Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
                            }
                        }
                    },
                ),
            )
            .route(
                "/internal/research-features/history",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<
                        ResearchFeatureHistoryQuery,
                    >| {
                        let store = bounded_research_history_store.clone();
                        async move {
                            match store.research_feature_history(query).await {
                                Ok(page) => Ok(Json(page)),
                                Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
                            }
                        }
                    },
                ),
            )
            .route(
                "/signals/auto-trader-dashboard",
                get(move || {
                    let store = auto_trader_store.clone();
                    async move {
                        match store.auto_trader_dashboard().await {
                            Ok(items) => Ok(Json(items)),
                            Err(error) => {
                                Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-decision-quality",
                get({
                    let store = audit_store.clone();
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = store.clone();
                        async move {
                            match store.auto_trader_decision_quality(query.since).await {
                                Ok(summary) => Ok(Json(summary)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-funnel",
                get(move || {
                    let store = auto_trader_funnel_snapshot_store.clone();
                    async move {
                        match store.load_auto_trader_funnel_snapshot().await {
                            Ok(snapshot) => Ok(Json(snapshot)),
                            Err(error) => {
                                Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-funnel-details",
                get({
                    let store = auto_trader_funnel_detail_store.clone();
                    move |axum::extract::Query(query): axum::extract::Query<
                        AutoTraderFunnelDetailQuery,
                    >| {
                        let store = store.clone();
                        async move {
                            match store.load_auto_trader_funnel_details(query).await {
                                Ok(page) => Ok(Json(page)),
                                Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-execution-quality",
                get({
                    let store = audit_store.clone();
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = store.clone();
                        async move {
                            match store.auto_trader_execution_quality(query.since).await {
                                Ok(summary) => Ok(Json(summary)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-execution-audit",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = execution_audit_store.clone();
                        async move {
                            if let Some(decision_ids) = query.decision_ids {
                                let decision_ids =
                                    match parse_entry_audit_decision_ids(&decision_ids) {
                                        Ok(decision_ids) => decision_ids,
                                        Err(error) => {
                                            return Err((
                                                StatusCode::BAD_REQUEST,
                                                error.to_string(),
                                            ));
                                        }
                                    };
                                match store.load_auto_trader_entry_audits(decision_ids).await {
                                    Ok(items) => Ok(Json(serde_json::json!({ "items": items }))),
                                    Err(error) => {
                                        Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                    }
                                }
                            } else {
                                match store
                                    .load_auto_trader_execution_audit_page(
                                        query.cursor,
                                        query.since,
                                        query.limit.unwrap_or(500),
                                    )
                                    .await
                                {
                                    Ok(items) => Ok(Json(serde_json::json!(items))),
                                    Err(error) => {
                                        Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                    }
                                }
                            }
                        }
                    },
                ),
            )
            .route(
                "/signals/auto-trader-audit",
                get({
                    let store = audit_store.clone();
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = store.clone();
                        async move {
                            match store
                                .load_auto_trader_audit_page(
                                    query.since,
                                    query.cursor,
                                    query.limit.unwrap_or(10_000),
                                    query.stage,
                                )
                                .await
                            {
                                Ok(items) => Ok(Json(items)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    }
                })
                .post({
                    let store = audit_store.clone();
                    move |Json(payload): Json<serde_json::Value>| {
                        let store = store.clone();
                        async move {
                            match store.save_auto_trader_audit(payload).await {
                                Ok(()) => Ok(StatusCode::NO_CONTENT),
                                Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/auto-trader-audit/batch",
                post({
                    let store = audit_store.clone();
                    move |Json(events): Json<Vec<serde_json::Value>>| {
                        let store = store.clone();
                        async move {
                            match store.save_auto_trader_audit_batch(events).await {
                                Ok(()) => Ok(StatusCode::NO_CONTENT),
                                Err(error) => Err((StatusCode::BAD_REQUEST, error.to_string())),
                            }
                        }
                    }
                }),
            )
            .route(
                "/signals/book-snapshots",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = book_snapshot_store.clone();
                        async move {
                            match store
                                .book_snapshots(
                                    query.since,
                                    query.limit.unwrap_or(10_000).clamp(1, 50_000),
                                )
                                .await
                            {
                                Ok(items) => Ok(Json(items)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    },
                ),
            )
            .route(
                "/signals/research-features",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = research_feature_store.clone();
                        async move {
                            match store
                                .research_features(
                                    query.since,
                                    query.limit.unwrap_or(10_000).clamp(1, 50_000),
                                )
                                .await
                            {
                                Ok(items) => Ok(Json(items)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    },
                ),
            )
            .route(
                "/signals/external-market",
                get(
                    move |axum::extract::Query(query): axum::extract::Query<EvaluationQuery>| {
                        let store = external_market_store.clone();
                        async move {
                            match store
                                .external_market_features(
                                    query.since,
                                    query.limit.unwrap_or(10_000).clamp(1, 50_000),
                                )
                                .await
                            {
                                Ok(items) => Ok(Json(items)),
                                Err(error) => {
                                    Err((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
                                }
                            }
                        }
                    },
                ),
            )
    }
}

async fn signal_ui_snapshot(store: &SignalStore) -> serde_json::Value {
    let mut cached = store.ui_snapshot_cache.lock().await;
    if let Some((created_at, value)) = cached.as_ref() {
        if created_at.elapsed() < std::time::Duration::from_secs(15) {
            store.historical_audit_reads.snapshot_cache_hit();
            return value.clone();
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let since = Some(now / 86_400_000 * 86_400_000);
    let auto_trader_dashboard = store.auto_trader_dashboard().await.ok();
    let execution_audit = store
        .load_auto_trader_execution_audit_page(None, None, 500)
        .await
        .ok();
    let decision_audit = match store
        .load_auto_trader_audit_page(None, None, 100, Some("decision".to_owned()))
        .await
    {
        Ok(page) => Some(page),
        Err(error) => {
            eprintln!("Recent decision audit read failed: {error:#}");
            None
        }
    };
    let execution_quality = store.auto_trader_execution_quality(since).await.ok();
    let decision_quality = store.auto_trader_decision_quality(since).await.ok();
    let value = serde_json::json!({
        "auto_trader_dashboard": auto_trader_dashboard,
        "execution_audit": execution_audit,
        "decision_audit": decision_audit,
        "execution_quality": execution_quality,
        "decision_quality": decision_quality,
        "historical_audit_reads": store.historical_audit_reads.snapshot(),
    });
    *cached = Some((std::time::Instant::now(), value.clone()));
    value
}

#[cfg(test)]
mod auto_trader_funnel_route_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn test_store() -> (SignalStore, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "insights-funnel-route-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let connection = SignalStore::open_audit_database_at(&path).unwrap();
        drop(connection);
        let (writer, _writer_rx) = mpsc::channel(1);
        let (audit_writer, _audit_writer_rx) = mpsc::channel(1);
        (
            SignalStore {
                path: path.clone(),
                audit_path: path.clone(),
                writer,
                audit_writer: audit_writer.into(),
                best_cache: Arc::new(Mutex::new(None)),
                execution_quality_cache: Arc::new(Mutex::new(None)),
                decision_quality_cache: Arc::new(Mutex::new(None)),
                calibration_records_cache: Arc::new(Mutex::new(None)),
                historical_audit_reads: Arc::new(HistoricalAuditReadControl::default()),
                ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
            },
            path,
        )
    }

    #[tokio::test]
    async fn funnel_routes_are_allowlisted_read_only_and_validate_snake_case_queries() {
        let (store, path) = test_store();
        let router = store.router();

        let snapshot = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/signals/auto-trader-funnel")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(snapshot.status(), StatusCode::OK);
        let snapshot_body = snapshot.into_body().collect().await.unwrap().to_bytes();
        let snapshot_json: serde_json::Value = serde_json::from_slice(&snapshot_body).unwrap();
        assert_eq!(snapshot_json["windows"].as_array().unwrap().len(), 3);
        assert_eq!(snapshot_json["upstreamCompleteness"], "unknown");

        let details = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/signals/auto-trader-funnel-details?window=24h&stage_family=strategy_rejection&symbol_unavailable=true&limit=100")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(details.status(), StatusCode::OK);
        let details_body = details.into_body().collect().await.unwrap().to_bytes();
        let details_json: serde_json::Value = serde_json::from_slice(&details_body).unwrap();
        assert_eq!(details_json["window"], "24h");
        assert_eq!(details_json["returnedCount"], 0);
        assert_eq!(details_json["truncated"], false);

        let invalid = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/signals/auto-trader-funnel-details?window=24h&stage_family=unknown")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);

        let wrong_method = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/signals/auto-trader-funnel")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }

    #[tokio::test]
    async fn ui_snapshot_reuses_the_shared_fifteen_second_snapshot() {
        let (store, path) = test_store();
        let first = signal_ui_snapshot(&store).await;
        let hits_before = store.historical_audit_reads.snapshot()["snapshot_cache_hits"]
            .as_u64()
            .unwrap_or_default();
        let second = signal_ui_snapshot(&store).await;
        let metrics = store.historical_audit_reads.snapshot();

        assert_eq!(first, second);
        assert_eq!(
            metrics["snapshot_cache_hits"].as_u64(),
            Some(hits_before + 1)
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
