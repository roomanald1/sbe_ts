impl SignalStore {
    pub fn router(self) -> Router {
        let book_snapshot_store = self.clone();
        let research_feature_store = self.clone();
        let bounded_research_history_store = self.clone();
        let bounded_strategy_snapshot_history_store = self.clone();
        let external_market_store = self.clone();
        let auto_trader_store = self.clone();
        Router::new()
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
            store
                .writer_memory
                .ui_snapshot_cache_hits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return value.clone();
        }
    }
    let auto_trader_dashboard = store.auto_trader_dashboard().await.ok();
    let value = serde_json::json!({
        "auto_trader_dashboard": auto_trader_dashboard,
    });
    store.writer_memory.record_ui_snapshot(&value);
    *cached = Some((std::time::Instant::now(), value.clone()));
    value
}

#[cfg(test)]
mod legacy_autotrader_cutover_tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use std::path::PathBuf;
    use tower::ServiceExt;

    fn test_store() -> (SignalStore, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "insights-no-autotrader-audit-{}-{}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let connection = SignalStore::open_database_at(&path).unwrap();
        drop(connection);
        let (writer, _receiver) = mpsc::channel(1);
        (
            SignalStore {
                path: path.clone(),
                writer,
                writer_memory: Arc::new(SignalWriterMemoryStats::default()),
                best_cache: Arc::new(Mutex::new(None)),
                calibration_records_cache: Arc::new(Mutex::new(None)),
                ui_snapshot_cache: Arc::new(tokio::sync::Mutex::new(None)),
            },
            path,
        )
    }

    #[tokio::test]
    async fn legacy_autotrader_cutover_removes_audit_schema_and_routes_but_keeps_live_snapshot() {
        let (store, path) = test_store();
        let connection = Connection::open(&path).unwrap();
        let signal_records_exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='signal_records')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let audit_tables: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name LIKE 'auto_trader_%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(signal_records_exists);
        assert_eq!(audit_tables, 0);
        drop(connection);

        let router = store.clone().router();
        for (method, path) in [
            ("GET", "/signals/auto-trader-audit"),
            ("POST", "/signals/auto-trader-audit"),
            ("POST", "/signals/auto-trader-audit/batch"),
            ("GET", "/signals/auto-trader-execution-audit"),
            ("GET", "/signals/auto-trader-funnel"),
            ("GET", "/signals/auto-trader-funnel-details"),
            ("GET", "/signals/auto-trader-decision-quality"),
            ("GET", "/signals/auto-trader-execution-quality"),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
        }
        for path in ["/signals/auto-trader-dashboard", "/signals/book-snapshots"] {
            let response = router
                .clone()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
        }

        let snapshot = signal_ui_snapshot(&store).await;
        let cached_snapshot = signal_ui_snapshot(&store).await;
        assert_eq!(snapshot, cached_snapshot);
        assert!(snapshot.get("auto_trader_dashboard").is_some());
        for removed_field in [
            "decision_audit",
            "execution_audit",
            "decision_quality",
            "execution_quality",
            "historical_audit_reads",
        ] {
            assert!(snapshot.get(removed_field).is_none(), "{removed_field}");
        }
        assert_eq!(
            store.memory_diagnostics()["uiSnapshotCache"]["hits"],
            1,
            "15-second Strategy snapshot cache remains active",
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(path.with_extension("sqlite-shm"));
    }
}
