#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let signal_store = SignalStore::from_environment()?;
    tokio::spawn(poll_external_market_features(signal_store.clone()));
    let (research_record_sender, research_record_receiver) = tokio::sync::mpsc::channel(4_096);
    tokio::spawn(run_research_record_writer(
        signal_store.clone(),
        research_record_receiver,
    ));
    let market_cache = Arc::new(DashMap::new());
    let initial_news = Arc::new(NewsFeedSnapshot {
        source: "CoinDesk RSS".to_owned(),
        stale: true,
        ..NewsFeedSnapshot::default()
    });
    let (news_tx, news_rx) = watch::channel(initial_news);
    tokio::spawn(poll_news_feed(news_tx));
    let (browser_news_tx, browser_news_rx) =
        watch::channel(Arc::new(serde_json::to_value(news_rx.borrow().as_ref())?));
    let mut news_for_browser = news_rx.clone();
    tokio::spawn(async move {
        while news_for_browser.changed().await.is_ok() {
            let snapshot = news_for_browser.borrow_and_update().clone();
            if let Ok(value) = serde_json::to_value(snapshot.as_ref()) {
                browser_news_tx.send_replace(Arc::new(value));
            }
        }
    });
    let (enriched_market_events, _) =
        broadcast::channel(crate::ENRICHED_MARKET_EVENT_QUEUE_CAPACITY);
    let (strategy_signal_events, _) = broadcast::channel(crate::STRATEGY_SIGNAL_QUEUE_CAPACITY);
    let (compressed_strategy_signal_events, _) =
        broadcast::channel(crate::STRATEGY_SIGNAL_QUEUE_CAPACITY);
    let (strategy_maintenance_events, _) =
        broadcast::channel(crate::STRATEGY_MAINTENANCE_QUEUE_CAPACITY);
    let (legacy_strategy_signal_events, _) =
        broadcast::channel(crate::LEGACY_STRATEGY_SIGNAL_QUEUE_CAPACITY);
    let (signal_event_sender, signal_event_receiver) =
        tokio::sync::mpsc::channel(crate::SIGNAL_EVENT_INGRESS_QUEUE_CAPACITY);
    let signal_event_shards = Arc::new(std::sync::RwLock::new(Vec::new()));
    let latest_strategy_signal_updates = Arc::new(DashMap::new());
    let latest_compressed_strategy_signal_updates = Arc::new(DashMap::new());
    let latest_daily_strategy_update = Arc::new(std::sync::RwLock::new(None));
    let signal_runtime = Arc::new(SignalRuntime {
        signal_process_started_at_ms: crate::now_ms(),
        signal_store: Some(signal_store.clone()),
        structure_identity_checkpoint_loaded: DashMap::new(),
        structure_identity_checkpoint_acks: DashMap::new(),
        active_symbols: DashMap::new(),
        symbol_admission_gate: Mutex::new(()),
        max_active_symbols: configured_positive_usize(
            "INSIGHTS_MAX_ACTIVE_SYMBOLS",
            DEFAULT_MAX_ACTIVE_SYMBOLS,
        ),
        symbol_idle_ttl_ms: configured_positive_u64(
            "INSIGHTS_SYMBOL_IDLE_TTL_MS",
            DEFAULT_SYMBOL_IDLE_TTL_MS,
        ),
        engines: DashMap::new(),
        research_record_sender,
        signal_event_sender: signal_event_sender.clone(),
        signal_event_shards,
        market_cache,
        news: news_rx,
        news_learning: Mutex::new(NewsLearning {
            weight: 0.20,
            ..NewsLearning::default()
        }),
        snapshot_diagnostic_at: DashMap::new(),
        latest_prices: DashMap::new(),
        rolling_volatility: DashMap::new(),
        enriched_market_events,
        strategy_signal_events,
        compressed_strategy_signal_events,
        strategy_maintenance_events,
        legacy_strategy_signal_events,
        latest_strategy_signal_updates: Arc::clone(&latest_strategy_signal_updates),
        latest_compressed_strategy_signal_updates: Arc::clone(
            &latest_compressed_strategy_signal_updates,
        ),
    });
    tokio::spawn(publish_strategy_stream_heartbeats(
        signal_runtime.compressed_strategy_signal_events.clone(),
        true,
    ));
    tokio::spawn(publish_strategy_stream_heartbeats(
        signal_runtime.strategy_maintenance_events.clone(),
        false,
    ));
    tokio::spawn(poll_daily_strategy_signals(
        signal_runtime.strategy_maintenance_events.clone(),
        signal_runtime.legacy_strategy_signal_events.clone(),
        signal_runtime.strategy_signal_events.clone(),
        Arc::clone(&latest_daily_strategy_update),
    ));
    tokio::spawn(run_dated_carry_signal_worker(
        signal_runtime.strategy_maintenance_events.clone(),
        signal_runtime.legacy_strategy_signal_events.clone(),
        Arc::clone(&latest_strategy_signal_updates),
    ));
    tokio::spawn(run_insights_market_event_server(
        signal_runtime.enriched_market_events.clone(),
        signal_runtime.strategy_signal_events.clone(),
        signal_runtime.compressed_strategy_signal_events.clone(),
        signal_runtime.strategy_maintenance_events.clone(),
        signal_runtime.legacy_strategy_signal_events.clone(),
        Arc::clone(&latest_strategy_signal_updates),
        Arc::clone(&latest_compressed_strategy_signal_updates),
        Arc::clone(&latest_daily_strategy_update),
    ));
    tokio::spawn(insights::signals::serve_insights_browser_rsocket(
        signal_store.clone(),
        browser_news_rx,
    ));
    tokio::spawn(run_signal_event_workers(
        Arc::clone(&signal_runtime),
        signal_event_receiver,
    ));
    tokio::spawn(run_feed_ticker_consumer(signal_event_sender.clone()));
    tokio::spawn(run_feed_signal_consumer(signal_event_sender));
    let service_name = "Insights";
    let insights_process_epoch = crate::process_epoch_id(
        std::process::id(),
        signal_runtime.signal_process_started_at_ms,
    );
    let domain_router = Router::new()
        .route(
            "/internal/strategy/configured-candidate-candles",
            axum::routing::post(
                |axum::Json(request): axum::Json<serde_json::Value>| async move {
                    crate::feed_handlers_candles::configured_candidate_candles(request)
                        .await
                        .map(axum::Json)
                        .map_err(|error| {
                            (
                                StatusCode::BAD_GATEWAY,
                                format!("configured candidate market data unavailable: {error:#}"),
                            )
                        })
                },
            ),
        )
        .route(
            "/internal/process-epoch",
            get(move || {
                let process_epoch = insights_process_epoch.clone();
                async move {
                    axum::Json(serde_json::json!({
                        "process_epoch": process_epoch
                    }))
                }
            }),
        )
        .route(
            "/internal/live-news-context",
            get(live_news_context).with_state(Arc::clone(&signal_runtime)),
        )
        .route(
            "/internal/signals/event",
            axum::routing::post(ingest_signal_event).with_state(Arc::clone(&signal_runtime)),
        )
        .merge(signal_store.router());
    let scout_rpc_port =
        std::env::var("INSIGHTS_RPC_RSOCKET_PORT").unwrap_or_else(|_| "10007".to_owned());
    tokio::spawn(run_insights_scout_rpc_server(
        domain_router,
        format!("0.0.0.0:{scout_rpc_port}"),
    ));
    let app = Router::new()
        .merge(service_docs::routes(
            service_name,
            &[
                ("/health", &["get"]),
                ("/internal/latency", &["get"]),
                ("/internal/signal-feed-status", &["get"]),
                ("/internal/queue-metrics", &["get"]),
                ("/process-cpu-seconds", &["get"]),
                ("/process-memory-bytes", &["get"]),
            ],
        ))
        .route("/health", get(|| async { "ok" }))
        .route(
            "/internal/latency",
            get(|| async { axum::Json(crate::latency::snapshot()) }),
        )
        .route(
            "/internal/signal-feed-status",
            get(|| async { axum::Json(crate::latency::signal_feed_status()) }),
        )
        .route(
            "/internal/queue-metrics",
            get(crate::queue_metrics).with_state(Arc::clone(&signal_runtime)),
        )
        .route("/process-cpu-seconds", get(process_cpu_seconds))
        .route("/process-memory-bytes", get(process_memory_bytes));
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", 3004)).await?;
    crate::service_log!(
        "INFO",
        "{service_name} service listening on http://0.0.0.0:3004"
    );
    axum::serve(listener, app).await?;
    Ok(())
}

async fn live_news_context(
    axum::extract::State(runtime): axum::extract::State<Arc<SignalRuntime>>,
) -> Json<serde_json::Value> {
    let news = Arc::clone(&runtime.news.borrow());
    let news_weight = runtime
        .news_learning
        .try_lock()
        .map(|learning| learning.weight)
        .unwrap_or(0.0);
    Json(serde_json::json!({ "news": news.as_ref(), "weight": news_weight }))
}

async fn process_memory_bytes() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()
            })
        })
        .map(|kilobytes| (kilobytes * 1024).to_string())
        .unwrap_or_else(|| "0".to_owned())
}

async fn process_cpu_seconds() -> String {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    let result = unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) };
    if result != 0 {
        return "0".to_owned();
    }
    let usage = unsafe { usage.assume_init() };
    let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
    let system = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
    (user + system).to_string()
}
#[path = "../../../service_docs.rs"]
mod service_docs;
