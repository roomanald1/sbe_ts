use futures_util::StreamExt;
use rsocket_rust::{prelude::*, utils::EchoRSocket};
use rsocket_rust_transport_websocket::WebsocketClientTransport;
use sha2::Digest;
use std::sync::OnceLock;

#[derive(Clone)]
struct ServiceState {
    learning_rsocket_url: String,
    strategy_outcomes_by_profile:
        Arc<std::sync::RwLock<BTreeMap<String, Vec<StrategyOutcomeProfileIndexEntry>>>>,
    portfolio_instances_by_group:
        Arc<std::sync::RwLock<BTreeMap<String, Vec<PortfolioInstanceEvidence>>>>,
    strategy_outcome_profile_index_ready: Arc<std::sync::atomic::AtomicBool>,
    live_scout_maximum_duration_ms: Arc<std::sync::RwLock<BTreeMap<String, u64>>>,
    live_profile_snapshot_cache: Arc<Mutex<BTreeMap<String, serde_json::Value>>>,
    scout_outcomes_cache: Arc<Mutex<BTreeMap<String, (std::time::Instant, axum::body::Bytes)>>>,
    scout: ScoutState,
}

const LIVE_SCOUT_HOLD_PRIOR_SAMPLES: usize = 10;
const LIVE_SCOUT_DEFAULT_HOLD_MS: u64 = 30 * 60 * 1_000;
const LIVE_SCOUT_MIN_DURATION_MS: u64 = 15 * 60 * 1_000;
const LIVE_SCOUT_MAX_DURATION_MS: u64 = 6 * 60 * 60 * 1_000;

fn active_scout_market_streams() -> &'static std::sync::Mutex<BTreeSet<String>> {
    static ACTIVE: OnceLock<std::sync::Mutex<BTreeSet<String>>> = OnceLock::new();
    ACTIVE.get_or_init(|| std::sync::Mutex::new(BTreeSet::new()))
}

fn ensure_scout_market_stream(service: ServiceState, symbol: String) {
    let endpoint = std::env::var("PAPER_EXCHANGE_RSOCKET_URL")
        .ok()
        .filter(|url| url.starts_with("ws://") || url.starts_with("wss://"));
    let Some(endpoint) = endpoint else { return };
    let stream_key = format!("{}|{}", service.scout.path.display(), symbol);
    let inserted = active_scout_market_streams()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(stream_key.clone());
    if inserted {
        tokio::spawn(run_scout_market_stream(service, symbol, endpoint, stream_key));
    }
}

async fn run_scout_market_stream(
    service: ServiceState,
    symbol: String,
    endpoint: String,
    stream_key: String,
) {
    loop {
        if !learning_control_enabled(&service).await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        let client = match RSocketFactory::connect()
            .transport(WebsocketClientTransport::from(endpoint.as_str()))
            .acceptor(Box::new(|| Box::new(EchoRSocket)))
            .start()
            .await
        {
            Ok(client) => client,
            Err(error) => {
                eprintln!("WARN Scout executable-mark connection deferred: symbol={symbol} error={error}");
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                continue;
            }
        };
        let mut source = client.request_stream(
            Payload::builder()
                .set_data(serde_json::to_vec(&serde_json::json!({"symbol":symbol})).unwrap_or_default())
                .build(),
        );
        let mut control_poll = tokio::time::interval(std::time::Duration::from_millis(500));
        let mut enabled = true;
        while enabled {
            tokio::select! {
                _ = control_poll.tick() => {
                    // Runtime-control reads use the existing Learning RSocket
                    // route. Any propagation/read failure stops evidence
                    // acquisition until the authoritative control is healthy.
                    enabled = learning_control_enabled(&service).await;
                }
                item = source.next() => {
                    let Some(item) = item else { break; };
            let payload = match item {
                Ok(payload) => payload,
                Err(error) => {
                    eprintln!("WARN Scout executable-mark stream interrupted: symbol={symbol} error={error}");
                    break;
                }
            };
            let Some(bytes) = payload.data() else { continue };
            let Ok(mark) = serde_json::from_slice::<ExecutableScoutMark>(bytes.as_ref()) else {
                continue;
            };
            if let Err(error) = process_scout_executable_mark(&service, &mark).await {
                eprintln!("WARN Scout executable-mark processing deferred: symbol={symbol} error={error}");
            }
                }
            }
        }
        drop(client);
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // Keep the key registered across reconnects; remove only if the worker
        // has no observer left for this symbol.
        let active = service.scout.data.lock().await.scout_market_observations.values().any(|observer|
            !observer.observation_complete && observer.registration["symbol"].as_str() == Some(symbol.as_str())
        );
        if !active {
            active_scout_market_streams().lock().unwrap_or_else(|p| p.into_inner()).remove(&stream_key);
            return;
        }
    }
}

async fn learning_control_enabled(service: &ServiceState) -> bool {
    let response = strategies::request_learning_route(
        &service.learning_rsocket_url,
        &strategies::ScoutCoordinatorRouteCommand {
            request_id: format!("scout-runtime-control:{}", service.scout.path.display()),
            strategy: None,
            method: strategies::ScoutWorkerHttpMethod::Get,
            path: "/runtime-control".into(),
            payload: serde_json::Value::Null,
        },
    )
    .await;
    response.is_ok_and(|response| {
        (200..300).contains(&response.status) && response.body["learning_enabled"] == true
    })
}

async fn process_scout_executable_mark(
    service: &ServiceState,
    mark: &ExecutableScoutMark,
) -> anyhow::Result<()> {
    let decision_ids = {
        let mut state = service.scout.data.lock().await;
        let ids = state.scout_market_observations.iter()
            .filter(|(_, observer)| observer.registration["symbol"].as_str() == Some(mark.symbol.as_str()))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let mut checkpoint_ids = Vec::new();
        for id in &ids {
            if let Some(observer) = state.scout_market_observations.get_mut(id) {
                let markouts = observer.observe(mark);
                let should_checkpoint = !markouts.is_empty()
                    || mark.updated_at_ms.saturating_sub(observer.checkpoint_at_ms) >= 60_000;
                observer.pending_markouts.extend(markouts);
                if should_checkpoint {
                    observer.checkpoint_at_ms = mark.updated_at_ms;
                    checkpoint_ids.push(id.clone());
                }
            }
        }
        let changed = checkpoint_ids.iter().map(|id| format!("scout_market_observations@{id}")).collect::<Vec<_>>();
        let changed = changed.iter().map(String::as_str).collect::<Vec<_>>();
        if !changed.is_empty() {
            persist_scout_state(&service.scout.path, &state, &changed)
                .map_err(|(_, error)| anyhow::anyhow!(error))?;
        }
        ids
    };
    for id in decision_ids {
        loop {
            let pending = service.scout.data.lock().await
                .scout_market_observations.get(&id)
                .and_then(|observer| observer.pending_markouts.first().cloned());
            let Some(markout) = pending else { break };
            receive_scout_markout(State(service.clone()), Json(markout.clone()))
                .await
                .map_err(|(_, error)| anyhow::anyhow!(error))?;
            let mut state = service.scout.data.lock().await;
            let mut completed = false;
            let mut changed = false;
            if let Some(observer) = state.scout_market_observations.get_mut(&id) {
                if observer.pending_markouts.first().is_some_and(|first|
                    first.decision_id == markout.decision_id
                        && first.evaluated_timestamp_ms == markout.evaluated_timestamp_ms
                        && first.horizon_seconds == markout.horizon_seconds
                        && first.observation_only == markout.observation_only
                ) {
                    observer.pending_markouts.remove(0);
                    changed = true;
                }
                completed = observer.observation_complete && observer.pending_markouts.is_empty();
            }
            if completed {
                state.scout_market_observations.remove(&id);
                changed = true;
            }
            if changed {
                let section = format!("scout_market_observations@{id}");
                persist_scout_state(&service.scout.path, &state, &[&section])
                    .map_err(|(_, error)| anyhow::anyhow!(error))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn is_liquid_scout_symbol(symbol: &str) -> bool {
    crate::is_autotrader_symbol_allowed(symbol)
}

fn dated_carry_profile_symbol(spot_symbol: &str) -> Option<String> {
    let profile_symbol = spot_symbol
        .strip_suffix("USDT")
        .map(|base| format!("{base}-USDT"))?;
    is_liquid_scout_symbol(&profile_symbol).then_some(profile_symbol)
}

#[cfg(test)]
mod liquid_scout_symbol_tests {
    use super::{dated_carry_profile_symbol, is_liquid_scout_symbol};

    #[test]
    fn permits_major_pairs_and_rejects_illiquid_symbols() {
        assert!(is_liquid_scout_symbol("BTC-USDT"));
        assert!(is_liquid_scout_symbol("ETH-USDT"));
        assert!(!is_liquid_scout_symbol("USDC-PLN"));
        assert!(!is_liquid_scout_symbol("XMSTR-USDT"));
        assert!(!is_liquid_scout_symbol("BTC-USDC"));
    }

    #[test]
    fn dated_carry_uses_only_allowlisted_spot_profile_symbols() {
        assert_eq!(
            dated_carry_profile_symbol("BTCUSDT").as_deref(),
            Some("BTC-USDT")
        );
        assert_eq!(
            dated_carry_profile_symbol("ETHUSDT").as_deref(),
            Some("ETH-USDT")
        );
        assert_eq!(dated_carry_profile_symbol("XMSTRUSDT"), None);
        assert_eq!(dated_carry_profile_symbol("BTCUSDC"), None);
    }
}

fn estimate_live_scout_maximum_durations(activity: &serde_json::Value) -> BTreeMap<String, u64> {
    let mut by_strategy = BTreeMap::<String, Vec<u64>>::new();
    for row in activity["closed_ledger_rows"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let strategy = row["strategy"].as_str().unwrap_or_default();
        if !strategy.starts_with("live-")
            || row["scout"].as_bool().unwrap_or(false)
            || !row["rowId"]
                .as_str()
                .unwrap_or_default()
                .starts_with("ledger-summary:")
        {
            continue;
        }
        let (Some(opened), Some(closed)) = (row["openedAt"].as_u64(), row["closedAt"].as_u64())
        else {
            continue;
        };
        let duration = closed.saturating_sub(opened);
        if duration > 0 && duration <= 7 * 86_400_000 {
            by_strategy
                .entry(strategy.to_owned())
                .or_default()
                .push(duration);
        }
    }
    let mut all_durations = by_strategy
        .values()
        .flat_map(|durations| durations.iter().copied())
        .collect::<Vec<_>>();
    all_durations.sort_unstable();
    let pooled_median = all_durations
        .get(all_durations.len().saturating_sub(1) / 2)
        .copied()
        .unwrap_or(LIVE_SCOUT_DEFAULT_HOLD_MS);
    let winsor_limit = pooled_median
        .saturating_mul(3)
        .clamp(LIVE_SCOUT_MIN_DURATION_MS, LIVE_SCOUT_MAX_DURATION_MS);
    let pooled_mean = if all_durations.is_empty() {
        LIVE_SCOUT_DEFAULT_HOLD_MS
    } else {
        all_durations
            .iter()
            .map(|duration| (*duration).min(winsor_limit))
            .sum::<u64>()
            / all_durations.len() as u64
    };
    by_strategy
        .into_iter()
        .map(|(strategy, durations)| {
            let sample_count = durations.len();
            let observed_total = durations
                .iter()
                .map(|duration| (*duration).min(winsor_limit))
                .sum::<u64>();
            let shrinkage_weight = LIVE_SCOUT_HOLD_PRIOR_SAMPLES as u64;
            let shrunk_mean = observed_total
                .saturating_add(pooled_mean.saturating_mul(shrinkage_weight))
                / (sample_count as u64 + shrinkage_weight);
            let maximum_duration = shrunk_mean
                .saturating_mul(2)
                .clamp(LIVE_SCOUT_MIN_DURATION_MS, LIVE_SCOUT_MAX_DURATION_MS);
            (strategy, maximum_duration)
        })
        .collect()
}

fn schedule_scout_outbox_flush(service: &ServiceState) {
    schedule_scout_outbox_flush_with(service.scout.clone(), service.learning_rsocket_url.clone());
}

fn schedule_scout_outbox_flush_with(scout: ScoutState, learning_rsocket_url: String) {
    if scout
        .flush_scheduled
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    tokio::spawn(async move {
        let result = flush_scout_outbox(&scout, &learning_rsocket_url).await;
        scout
            .flush_scheduled
            .store(false, std::sync::atomic::Ordering::Release);
        if let Err((_, error)) = result {
            let state = scout.data.lock().await;
            let pending_learning = state
                .outbox
                .iter()
                .filter(|item| matches!(item, ScoutOutboxItem::Learning(_)))
                .count();
            let pending_registration = state
                .outbox
                .iter()
                .filter(|item| matches!(item, ScoutOutboxItem::Registration(_)))
                .count();
            let now_ms = scout_now_ms();
            let oldest_learning_age_ms = state
                .outbox
                .iter()
                .filter_map(|item| match item {
                    ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome {
                        observed_at_ms,
                        ..
                    }) => Some(now_ms.saturating_sub(*observed_at_ms)),
                    _ => None,
                })
                .max()
                .unwrap_or(0);
            eprintln!(
                "WARN Scout outbox delivery deferred: {error}; pending_total={} pending_learning={} pending_registration={} oldest_learning_age_ms={oldest_learning_age_ms}",
                state.outbox.len(),
                pending_learning,
                pending_registration,
            );
            return;
        }
        let pending = !scout.data.lock().await.outbox.is_empty();
        if pending {
            schedule_scout_outbox_flush_with(scout, learning_rsocket_url);
        }
    });
}

pub fn router() -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/process-cpu-seconds", get(process_cpu_seconds))
        .route("/process-memory-bytes", get(process_memory_bytes))
}

pub fn strategy_worker_router(strategy: strategies::Strategy, state_path: PathBuf) -> Router {
    router_with_state(state_path, strategy)
}

pub(crate) fn strategy_worker_router_with_endpoints(
    strategy: strategies::Strategy,
    state_path: PathBuf,
    learning_rsocket_url: String,
) -> Router {
    let auto_trader_rsocket_url = std::env::var("AUTO_TRADER_RSOCKET_URL")
        .unwrap_or_else(|_| "ws://auto-trader:10006".into());
    router_with_state_and_endpoints(
        state_path,
        strategy,
        learning_rsocket_url,
        auto_trader_rsocket_url,
    )
}

/// Start the real Scout service route router behind the same RSocket worker
/// request contract used by the Learning coordinator. Test-only so offline
/// lifecycle tests can exercise durable outcome and replay-instance handlers
/// without starting the external stream subscriptions.
#[cfg(feature = "test-support")]
pub async fn serve_scout_service_routes_for_test(
    config: crate::ScoutWorkerConfig,
) -> anyhow::Result<()> {
    struct Responder {
        router: Router,
        strategy: strategies::Strategy,
        max_payload_bytes: usize,
    }

    #[rsocket_rust::async_trait]
    impl rsocket_rust::prelude::RSocket for Responder {
        async fn metadata_push(
            &self,
            _request: rsocket_rust::prelude::Payload,
        ) -> anyhow::Result<()> {
            anyhow::bail!("Scout service routes require request-response")
        }

        async fn fire_and_forget(
            &self,
            _request: rsocket_rust::prelude::Payload,
        ) -> anyhow::Result<()> {
            anyhow::bail!("Scout service routes require request-response")
        }

        async fn request_response(
            &self,
            request: rsocket_rust::prelude::Payload,
        ) -> anyhow::Result<Option<rsocket_rust::prelude::Payload>> {
            use axum::body::Body;
            use http_body_util::BodyExt;
            use tower::ServiceExt;

            let bytes = request
                .data()
                .ok_or_else(|| anyhow::anyhow!("Scout route request payload is empty"))?;
            anyhow::ensure!(
                bytes.len() <= self.max_payload_bytes,
                "Scout service route request exceeds the configured payload limit"
            );
            let request: strategies::ScoutWorkerRequest = serde_json::from_slice(bytes)?;
            let response = match request {
                strategies::ScoutWorkerRequest::Route(command) => {
                    let started = std::time::Instant::now();
                    anyhow::ensure!(
                        command.strategy == self.strategy,
                        "Scout service route was routed to the wrong strategy partition"
                    );
                    anyhow::ensure!(
                        matches!(
                            command.path.split('?').next(),
                            Some(
                                "/scout-outcome"
                                    | "/scout-plan"
                                    | "/live-candidates"
                                    | "/live-inputs"
                                    | "/internal/learning-snapshot"
                            )
                        ),
                        "Scout service test responder does not expose this route"
                    );
                    let method = match command.method {
                        strategies::ScoutWorkerHttpMethod::Get => http::Method::GET,
                        strategies::ScoutWorkerHttpMethod::Post => http::Method::POST,
                        strategies::ScoutWorkerHttpMethod::Put => http::Method::PUT,
                        strategies::ScoutWorkerHttpMethod::Delete => http::Method::DELETE,
                    };
                    let body = if matches!(method, http::Method::GET | http::Method::DELETE) {
                        Vec::new()
                    } else {
                        serde_json::to_vec(&command.payload)?
                    };
                    anyhow::ensure!(
                        body.len() <= self.max_payload_bytes,
                        "Scout service route body exceeds the configured payload limit"
                    );
                    let request = http::Request::builder()
                        .method(method)
                        .uri(&command.path)
                        .header(http::header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body))?;
                    let response = self.router.clone().oneshot(request).await?;
                    let status = response.status().as_u16();
                    let body = response.into_body().collect().await?.to_bytes();
                    strategies::ScoutWorkerResponse::Route(strategies::ScoutWorkerRouteResult {
                        request_id: command.request_id,
                        strategy: command.strategy,
                        status,
                        elapsed_ms: Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64),
                        body: serde_json::from_slice(&body).unwrap_or_else(|_| {
                            serde_json::Value::String(String::from_utf8_lossy(&body).into_owned())
                        }),
                    })
                }
            };
            Ok(Some(
                rsocket_rust::prelude::Payload::builder()
                    .set_data(serde_json::to_vec(&response)?)
                    .build(),
            ))
        }

        fn request_stream(
            &self,
            _request: rsocket_rust::prelude::Payload,
        ) -> std::pin::Pin<
            Box<
                dyn futures_util::Stream<Item = anyhow::Result<rsocket_rust::prelude::Payload>>
                    + Send
                    + 'static,
            >,
        > {
            Box::pin(futures_util::stream::once(async {
                Err(anyhow::anyhow!(
                    "Scout service routes do not stream responses"
                ))
            }))
        }

        fn request_channel(
            &self,
            _requests: rsocket_rust::prelude::Flux<anyhow::Result<rsocket_rust::prelude::Payload>>,
        ) -> rsocket_rust::prelude::Flux<anyhow::Result<rsocket_rust::prelude::Payload>> {
            Box::pin(futures_util::stream::once(async {
                Err(anyhow::anyhow!(
                    "Scout service routes do not accept channels"
                ))
            }))
        }
    }

    let strategy = config.strategy;
    let responder = std::sync::Arc::new(Responder {
        router: router_with_state_and_endpoints(
            config.state_path,
            strategy,
            config.learning_stream_url,
            "ws://127.0.0.1:1".into(),
        ),
        strategy,
        max_payload_bytes: config.max_payload_bytes,
    });
    rsocket_rust::prelude::RSocketFactory::receive()
        .transport(
            rsocket_rust_transport_websocket::WebsocketServerTransport::from(config.listen_addr),
        )
        .acceptor(Box::new(move |_setup, _socket| {
            Ok(Box::new(Responder {
                router: responder.router.clone(),
                strategy: responder.strategy,
                max_payload_bytes: responder.max_payload_bytes,
            }))
        }))
        .serve()
        .await?;
    Ok(())
}

/// Explicit offline migration for the former shared JSON/SQLite state file.
/// Existing worker databases are never overwritten.
pub fn import_strategy_partition(
    source_path: &std::path::Path,
    destination_path: &std::path::Path,
    strategy: strategies::Strategy,
) -> anyhow::Result<usize> {
    if destination_path.exists() {
        anyhow::bail!(
            "refusing to overwrite existing strategy state {}",
            destination_path.display()
        );
    }
    let state = load_state_for_import(source_path)?;
    import_partition_state(state, destination_path, strategy)
}

/// One-pass partition import for large SQLite state files. Source state is
/// read once, then cloned and filtered into each configured strategy database.
pub fn import_strategy_partitions(
    source_path: &std::path::Path,
    destination_directory: &std::path::Path,
) -> anyhow::Result<Vec<(String, usize)>> {
    let source_state = load_state_for_import(source_path)?;
    let strategies = source_state
        .scout_configuration
        .strategies
        .iter()
        .map(|name| {
            strategies::Strategy::from_name(name)
                .ok_or_else(|| anyhow::anyhow!("unknown strategy in source config: {name}"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    if strategies.is_empty() {
        anyhow::bail!("source Scout state has no configured strategies");
    }
    std::fs::create_dir_all(destination_directory)?;
    for strategy in &strategies {
        let destination = destination_directory.join(format!("{}.sqlite", strategy.as_str()));
        if destination.exists() {
            anyhow::bail!(
                "refusing to overwrite existing strategy state {}",
                destination.display()
            );
        }
    }
    strategies
        .into_iter()
        .map(|strategy| {
            let destination = destination_directory.join(format!("{}.sqlite", strategy.as_str()));
            let count = import_partition_state(source_state.clone(), &destination, strategy)?;
            Ok((strategy.as_str().to_owned(), count))
        })
        .collect()
}

fn load_state_for_import(source_path: &std::path::Path) -> anyhow::Result<PersistedState> {
    let mut source = std::fs::File::open(source_path)?;
    let mut prefix = [0u8; 32];
    let bytes_read = std::io::Read::read(&mut source, &mut prefix)?;
    let is_json = prefix[..bytes_read]
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{');
    if is_json {
        Ok(serde_json::from_slice(&std::fs::read(source_path)?)?)
    } else {
        let mut value = load_scout_state_value(source_path)?;
        normalize_import_outbox(&mut value);
        Ok(serde_json::from_value(value)?)
    }
}

fn import_partition_state(
    mut state: PersistedState,
    destination_path: &std::path::Path,
    strategy: strategies::Strategy,
) -> anyhow::Result<usize> {
    if destination_path.exists() {
        anyhow::bail!(
            "refusing to overwrite existing strategy state {}",
            destination_path.display()
        );
    }
    let strategy_name = strategy.as_str();
    let includes_strategy = |value: &serde_json::Value| json_has_strategy(value, strategy_name);
    state.scout_configuration.strategies = vec![strategy_name.to_owned()];
    state
        .outcomes
        .retain(|_, outcome| outcome.strategy == strategy_name);
    state
        .scout_instances
        .retain(|_, row| includes_strategy(row));
    state
        .pairs
        .retain(|_, pair| serde_json::to_value(pair).is_ok_and(|value| includes_strategy(&value)));
    state
        .outbox
        .retain(|item| serde_json::to_value(item).is_ok_and(|value| includes_strategy(&value)));
    state.seen.retain(|key| {
        key.contains(strategy_name)
            || (strategy == strategies::Strategy::DatedCarry && key.contains("dated-carry"))
    });
    state.scout_sample_at_ms.retain(|key, _| {
        key.contains(strategy_name)
            || (strategy == strategies::Strategy::DatedCarry && key.contains("dated-carry"))
    });
    state.scout_sample_active_scenarios.retain(|key, _| {
        key.contains(strategy_name)
            || (strategy == strategies::Strategy::DatedCarry && key.contains("dated-carry"))
    });
    state
        .scout_plan_profiles
        .retain(|key, value| key.contains(strategy_name) || value == strategy_name);
    state.scout_plan_results.retain(|key, response| {
        response.audits.retain(|audit| includes_strategy(audit));
        response
            .selected_groups
            .retain(|group| group.contains(strategy_name));
        !response.audits.is_empty()
            || !response.selected_groups.is_empty()
            || key.contains(strategy_name)
    });
    state.scout_pending_samples.retain(|key, sample| {
        key.contains(strategy_name)
            || serde_json::to_value(sample).is_ok_and(|value| includes_strategy(&value))
    });
    state.scout_observation_results.retain(|key, result| {
        key.contains(strategy_name)
            || (strategy == strategies::Strategy::DatedCarry && key.contains("dated-carry"))
            || serde_json::to_value(result).is_ok_and(|value| includes_strategy(&value))
    });
    state.scout_active_audits.retain(|key, audits| {
        audits.retain(|audit| includes_strategy(audit));
        !audits.is_empty() || key.contains(strategy_name)
    });
    let count = state.outcomes.len()
        + state.scout_instances.len()
        + state
            .scout_active_audits
            .values()
            .map(Vec::len)
            .sum::<usize>();
    persist_scout_state(
        destination_path,
        &state,
        &[
            "scout_configuration",
            "seen",
            "outcomes",
            "scout_instances",
            "pairs",
            "outbox",
            "scout_sample_at_ms",
            "scout_sample_active_scenarios",
            "scout_plan_profiles",
            "scout_plan_results",
            "scout_pending_samples",
            "scout_observation_results",
            "scout_active_audits",
            "scout_learning_profiles",
        ],
    )
    .map_err(|(_, error)| anyhow::anyhow!(error))?;
    Ok(count)
}

fn normalize_import_outbox(state: &mut serde_json::Value) {
    for item in state["outbox"].as_array_mut().into_iter().flatten() {
        let payload = &mut item["payload"];
        if payload["kind"] == "scout_outcome" && payload.get("comparison").is_none() {
            payload["comparison"] = serde_json::json!({"status":"independent"});
        }
    }
}

fn json_has_strategy(value: &serde_json::Value, strategy: &str) -> bool {
    match value {
        serde_json::Value::Object(object) => object.iter().any(|(key, value)| {
            (matches!(
                key.as_str(),
                "strategy" | "strategy_name" | "scout_strategy"
            ) && value.as_str().is_some_and(|name| {
                name == strategy || (strategy == "dated-futures-carry" && name == "dated-carry")
            })) || json_has_strategy(value, strategy)
        }),
        serde_json::Value::Array(values) => values
            .iter()
            .any(|value| json_has_strategy(value, strategy)),
        _ => false,
    }
}

fn router_with_state(state_path: PathBuf, worker_strategy: strategies::Strategy) -> Router {
    let learning_rsocket_url =
        std::env::var("LEARNING_RSOCKET_URL").unwrap_or_else(|_| "ws://127.0.0.1:10010".into());
    let auto_trader_rsocket_url =
        std::env::var("AUTO_TRADER_RSOCKET_URL").unwrap_or_else(|_| "ws://127.0.0.1:10006".into());
    router_with_state_and_endpoints(
        state_path,
        worker_strategy,
        learning_rsocket_url,
        auto_trader_rsocket_url,
    )
}

fn router_with_state_and_endpoints(
    state_path: PathBuf,
    worker_strategy: strategies::Strategy,
    learning_rsocket_url: String,
    auto_trader_rsocket_url: String,
) -> Router {
    if let Err(error) = retire_scout_source_history(&state_path) {
        eprintln!("WARN Could not retire obsolete Scout source-history storage: {error}");
    }
    let mut persisted = load_scout_state(&state_path).unwrap_or_default();
    let recovered_observations = recover_active_scout_observations(&mut persisted, scout_now_ms());
    if !recovered_observations.is_empty() {
        let sections = recovered_observations
            .iter()
            .map(|id| format!("scout_market_observations@{id}"))
            .collect::<Vec<_>>();
        let sections = sections.iter().map(String::as_str).collect::<Vec<_>>();
        if let Err(error) = persist_scout_state(&state_path, &persisted, &sections) {
            eprintln!(
                "WARN Could not persist recovered Scout observer checkpoints: {}",
                error.1
            );
        }
    }
    let startup_pair_changes = reconcile_and_expire_scout_pairs(&mut persisted, scout_now_ms());
    if !startup_pair_changes.is_empty() {
        let mut changed = startup_pair_changes
            .iter()
            .map(|key| format!("pairs@{key}"))
            .collect::<Vec<_>>();
        changed.push("outbox".to_owned());
        let changed = changed.iter().map(String::as_str).collect::<Vec<_>>();
        if let Err(error) = persist_scout_state(&state_path, &persisted, &changed) {
            eprintln!(
                "WARN Could not persist Scout comparison startup cleanup: {}",
                error.1
            );
        }
    }
    persisted.scout_configuration.strategies = vec![worker_strategy.as_str().to_owned()];
    let _ = persist_scout_state(&state_path, &persisted, &["scout_configuration"]);
    rebuild_strategy_outcome_profile_index(&mut persisted);
    if let Err(error) = rebuild_portfolio_instance_index_from_db(&state_path, &mut persisted) {
        eprintln!("WARN Could not rebuild portfolio instance evidence index: {error}");
    }
    let strategy_outcomes_by_profile = Arc::clone(&persisted.strategy_outcomes_by_profile);
    let portfolio_instances_by_group = Arc::clone(&persisted.portfolio_instances_by_group);
    let persisted_learning_profiles = persisted.scout_learning_profiles.clone();
    let startup_observation_symbols = persisted.scout_market_observations.values()
        .filter(|observer| !observer.observation_complete)
        .filter_map(|observer| observer.registration["symbol"].as_str().map(str::to_owned))
        .collect::<BTreeSet<_>>();
    let strategy_outcome_profile_index_ready = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let scout = ScoutState {
        data: Arc::new(Mutex::new(persisted)),
        path: state_path,
        flush_lock: Arc::new(Mutex::new(())),
        flush_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    // Retry durable pending work after startup or a transient downstream
    // failure, even if no new Scout observations arrive.
    let retry_scout = scout.clone();
    let retry_learning_rsocket_url = learning_rsocket_url.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(10));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let has_outbox = {
                let mut state = retry_scout.data.lock().await;
                let changes = reconcile_and_expire_scout_pairs(&mut state, scout_now_ms());
                if !changes.is_empty() {
                    let mut changed = changes
                        .iter()
                        .map(|key| format!("pairs@{key}"))
                        .collect::<Vec<_>>();
                    changed.push("outbox".to_owned());
                    let changed = changed.iter().map(String::as_str).collect::<Vec<_>>();
                    if let Err(error) = persist_scout_state(&retry_scout.path, &state, &changed) {
                        eprintln!(
                            "WARN Could not persist periodic Scout comparison cleanup: {}",
                            error.1
                        );
                    }
                }
                !state.outbox.is_empty()
            };
            if has_outbox {
                schedule_scout_outbox_flush_with(
                    retry_scout.clone(),
                    retry_learning_rsocket_url.clone(),
                );
            }
        }
    });
    let live_scout_maximum_duration_ms = Arc::new(std::sync::RwLock::new(BTreeMap::new()));
    let hold_refresh_cache = Arc::clone(&live_scout_maximum_duration_ms);
    let hold_refresh_rsocket_url = auto_trader_rsocket_url.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(300));
        loop {
            ticker.tick().await;
            let activity = strategies::request_scout_service_route(
                &hold_refresh_rsocket_url,
                &strategies::ScoutCoordinatorRouteCommand {
                    request_id: format!("scout-activity:{}", scout_now_ms()),
                    strategy: None,
                    method: strategies::ScoutWorkerHttpMethod::Get,
                    path: "/positions/auto-trader/activity".into(),
                    payload: serde_json::Value::Null,
                },
            )
            .await;
            let Ok(response) = activity else {
                continue;
            };
            if response.status >= 400 {
                continue;
            }
            let estimates = estimate_live_scout_maximum_durations(&response.body);
            if !estimates.is_empty() {
                *hold_refresh_cache
                    .write()
                    .unwrap_or_else(|error| error.into_inner()) = estimates;
            }
        }
    });
    let service = ServiceState {
        learning_rsocket_url,
        strategy_outcomes_by_profile,
        portfolio_instances_by_group,
        strategy_outcome_profile_index_ready,
        live_scout_maximum_duration_ms,
        live_profile_snapshot_cache: Arc::new(Mutex::new(persisted_learning_profiles)),
        scout_outcomes_cache: Arc::new(Mutex::new(BTreeMap::new())),
        scout,
    };
    if std::env::var("PAPER_EXCHANGE_RSOCKET_URL").is_ok() {
        for symbol in startup_observation_symbols {
            ensure_scout_market_stream(service.clone(), symbol);
        }
    }
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/process-cpu-seconds", get(process_cpu_seconds))
        .route("/process-memory-bytes", get(process_memory_bytes))
        .route(
            "/configuration",
            get(get_scout_configuration).post(set_scout_configuration),
        )
        .route("/status", get(get_scout_status))
        .route("/outcomes", get(get_scout_outcomes).post(forward_outcome))
        .route("/decision-funnel", get(get_scout_decision_funnel))
        .route("/samples", post(finalize_sample))
        .route("/scout-outcome", post(receive_scout_outcome))
        .route("/scout-markout", post(receive_scout_markout))
        .route("/scout-plan", post(create_scout_plan))
        .route("/daily-inputs", post(receive_daily_scout_inputs))
        .route("/live-inputs", post(receive_live_scout_inputs))
        .route(
            "/dated-carry-inputs",
            post(receive_dated_carry_scout_inputs),
        )
        .route("/internal/learning-snapshot", post(cache_learning_snapshot))
        .route(
            "/scout-lifecycle/state",
            get(get_scout_lifecycle_state).post(set_scout_lifecycle_state),
        )
        .route("/scout-lifecycle/observe", post(observe_scout_lifecycle))
        .route("/variants", post(generate_variants))
        .route("/variants/batch", post(generate_variants_batch))
        .route("/live-candidates", post(generate_live_candidates))
        .route("/select-entry", post(select_scout_entry))
        .route("/strategy-walk-forward", post(get_strategy_walk_forward))
        .with_state(service)
}

async fn process_cpu_seconds() -> String {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) } != 0 {
        return "0".to_owned();
    }
    let usage = unsafe { usage.assume_init() };
    let user = usage.ru_utime.tv_sec as f64 + usage.ru_utime.tv_usec as f64 / 1_000_000.0;
    let system = usage.ru_stime.tv_sec as f64 + usage.ru_stime.tv_usec as f64 / 1_000_000.0;
    (user + system).to_string()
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

async fn get_scout_configuration(State(service): State<ServiceState>) -> Json<ScoutConfiguration> {
    Json(service.scout.data.lock().await.scout_configuration.clone())
}

async fn cache_learning_snapshot(
    State(service): State<ServiceState>,
    Json(snapshot): Json<serde_json::Value>,
) -> Result<StatusCode, (StatusCode, String)> {
    let profiles = snapshot["profiles"].as_array().ok_or((
        StatusCode::BAD_REQUEST,
        "Learning snapshot omitted profiles".into(),
    ))?;
    let variants = snapshot["scout_parameter_variants"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let structure_policies = snapshot["structure_policies"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let structure_policy_assessments = snapshot["structure_policy_assessments"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if profiles.len() > 100_000
        || variants.len() > 100_000
        || structure_policies.len() > 2_048
        || structure_policy_assessments.len() > 2_048
    {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "Learning snapshot exceeds cache limits".into(),
        ));
    }
    let symbols = profiles
        .iter()
        .chain(variants.iter())
        .chain(structure_policies.iter())
        .chain(structure_policy_assessments.iter())
        .filter_map(|value| value["symbol"].as_str())
        .map(str::to_owned)
        .chain(
            snapshot["walk_forward_evidence"]
                .as_object()
                .into_iter()
                .flat_map(|evidence| {
                    evidence
                        .keys()
                        .filter_map(|key| key.split_once('|').map(|(symbol, _)| symbol.to_owned()))
                }),
        )
        .collect::<BTreeSet<_>>();
    let mut scoped_snapshots = BTreeMap::new();
    for symbol in symbols {
        let structure_policy_scope = structure_policy_snapshot_for_symbol(&snapshot, &symbol);
        let scoped = serde_json::json!({
            "profiles": profiles.iter().filter(|profile| profile["symbol"].as_str() == Some(symbol.as_str())).cloned().collect::<Vec<_>>(),
            "scout_parameter_variants": variants.iter().filter(|variant| variant["symbol"].as_str() == Some(symbol.as_str())).cloned().collect::<Vec<_>>(),
            "walk_forward_evidence": snapshot["walk_forward_evidence"].as_object().into_iter().flat_map(|evidence| evidence.iter()).filter(|(key, _)| key.starts_with(&format!("{symbol}|"))).map(|(key, value)| (key.clone(), value.clone())).collect::<BTreeMap<_, _>>(),
            "structure_policies": structure_policy_scope["structure_policies"],
            "structure_policy_assessments": structure_policy_scope["structure_policy_assessments"],
            "structure_policy_assessments_truncated": structure_policy_scope["structure_policy_assessments_truncated"],
        });
        let mut scoped = scoped;
        strip_scout_historical_paths(&mut scoped);
        scoped_snapshots.insert(symbol, scoped);
    }
    while scoped_snapshots.len() > 512 {
        let Some(key) = scoped_snapshots.keys().next().cloned() else {
            break;
        };
        scoped_snapshots.remove(&key);
    }
    let encoded_bytes = serde_json::to_vec(&scoped_snapshots)
        .map(|encoded| encoded.len())
        .unwrap_or(usize::MAX);
    if encoded_bytes > 64 * 1024 * 1024 {
        return Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            "persisted Learning profile snapshot exceeds 64 MiB".into(),
        ));
    }
    {
        let mut state = service.scout.data.lock().await;
        if let Err(message) = validate_scout_learning_profile_versions(
            &state.scout_learning_profiles,
            &scoped_snapshots,
        ) {
            return Err((StatusCode::CONFLICT, message));
        }
        let previous = std::mem::replace(
            &mut state.scout_learning_profiles,
            scoped_snapshots.clone(),
        );
        if let Err((status, message)) =
            persist_scout_state(&service.scout.path, &state, &["scout_learning_profiles"])
        {
            state.scout_learning_profiles = previous;
            return Err((status, message));
        }
    }
    let mut cache = service.live_profile_snapshot_cache.lock().await;
    *cache = scoped_snapshots;
    Ok(StatusCode::NO_CONTENT)
}

fn validate_scout_learning_profile_versions(
    previous: &BTreeMap<String, serde_json::Value>,
    incoming: &BTreeMap<String, serde_json::Value>,
) -> Result<(), String> {
    let mut previous_profiles = BTreeMap::new();
    for snapshot in previous.values() {
        for profile in snapshot["profiles"].as_array().into_iter().flatten() {
            let profile: strategies::StrategyProfile = serde_json::from_value(profile.clone())
                .map_err(|error| format!("stored Scout Learning profile is invalid: {error}"))?;
            previous_profiles.insert(
                (profile.symbol.clone(), profile.strategy.clone()),
                profile,
            );
        }
    }

    let mut seen = BTreeSet::new();
    for (symbol, snapshot) in incoming {
        if !strategies::is_autotrader_symbol_allowed(symbol) {
            return Err(format!("Learning profile snapshot contains disallowed symbol {symbol}"));
        }
        let profiles = snapshot["profiles"]
            .as_array()
            .ok_or_else(|| format!("Learning profile snapshot omitted profiles for {symbol}"))?;
        for value in profiles {
            let profile: strategies::StrategyProfile = serde_json::from_value(value.clone())
                .map_err(|error| format!("Learning profile for {symbol} is invalid: {error}"))?;
            let Some(kind) = strategies::Strategy::from_name(&profile.strategy) else {
                return Err(format!("Learning profile has unknown strategy {}", profile.strategy));
            };
            if profile.symbol != *symbol
                || profile.parameters.values().any(|value| !value.is_finite())
                || strategies::profile_id(&profile.symbol, &profile.strategy, &profile.parameters)
                    != profile.profile_id
                || profile.parameters.len() != kind.parameter_specs().len()
            {
                return Err(format!("Learning profile identity or parameters are invalid for {symbol}"));
            }
            for spec in kind.parameter_specs() {
                let Some(value) = profile.parameters.get(spec.key.as_str()) else {
                    return Err(format!("Learning profile is missing parameter {}", spec.key.as_str()));
                };
                let steps = (*value - spec.min) / spec.step;
                if !spec.step.is_finite()
                    || spec.step <= 0.0
                    || *value < spec.min
                    || *value > spec.max
                    || (steps.round() - steps).abs() > 1e-6
                {
                    return Err(format!("Learning profile parameter {} is outside its valid range", spec.key.as_str()));
                }
            }
            let key = (profile.symbol.clone(), profile.strategy.clone());
            if !seen.insert(key.clone()) {
                return Err(format!("Learning profile snapshot duplicates {}:{}", key.0, key.1));
            }
            if let Some(previous) = previous_profiles.get(&key) {
                if profile.version < previous.version
                    || (profile.version == previous.version
                        && profile.profile_id != previous.profile_id)
                {
                    return Err(format!("Learning profile version is stale or reused for {}:{}", key.0, key.1));
                }
            }
        }
    }
    Ok(())
}

async fn get_scout_status(State(service): State<ServiceState>) -> Json<ScoutStatus> {
    let state = service.scout.data.lock().await;
    let active_samples = state
        .scout_sample_active_scenarios
        .keys()
        .map(|key| key.split("|probe:").next().unwrap_or(key))
        .collect::<BTreeSet<_>>()
        .len();
    let learning_samples = state.outcomes.len();
    let positive_samples = state
        .outcomes
        .values()
        .filter(|outcome| outcome.net_return_percent > 0.0)
        .count();
    let realized_pnl_usd = state
        .outcomes
        .values()
        .map(|outcome| outcome.simulated_net_pnl_usd)
        .sum();
    let (unmatched_comparison_pairs, unmatched_comparison_outcomes) =
        scout_comparison_unmatched_counts(&state);
    Json(ScoutStatus {
        active_samples,
        learning_samples,
        positive_samples,
        win_rate: (learning_samples > 0)
            .then_some(positive_samples as f64 / learning_samples as f64),
        realized_pnl_usd,
        unmatched_comparison_pairs,
        unmatched_comparison_outcomes,
        expired_comparison_pairs: state.expired_scout_comparison_pairs,
    })
}

fn scout_comparison_unmatched_counts(state: &PersistedState) -> (usize, usize) {
    let outcomes = state
        .pairs
        .values()
        .map(|pair| usize::from(pair.baseline.is_some()) + usize::from(pair.variant.is_some()))
        .sum();
    (state.pairs.len(), outcomes)
}

async fn set_scout_configuration(
    State(service): State<ServiceState>,
    Json(configuration): Json<ScoutConfiguration>,
) -> Result<StatusCode, (StatusCode, String)> {
    if configuration.strategies.len() > 128
        || configuration.max_active_samples > 5_000
        || configuration.max_active_positions > 10_000
        || !configuration.max_sample_notional.is_finite()
        || configuration.max_sample_notional <= 0.0
        || !configuration.stop_loss_percent.is_finite()
        || configuration.stop_loss_percent <= 0.0
        || !configuration.take_profit_percent.is_finite()
        || configuration.take_profit_percent <= 0.0
        || configuration
            .strategies
            .iter()
            .collect::<BTreeSet<_>>()
            .len()
            != configuration.strategies.len()
        || configuration.strategies.iter().any(|name| {
            strategies::Strategy::from_name(name)
                .is_none_or(|strategy| strategy.is_legacy_composite())
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid Scout configuration".into(),
        ));
    }
    let mut state = service.scout.data.lock().await;
    state.scout_configuration = configuration;
    persist_scout_state(&service.scout.path, &state, &["scout_configuration"])?;
    Ok(StatusCode::ACCEPTED)
}

// Keep live exploration bounded while giving each symbol/profile enough arms
// to collect evidence faster. Profiles remain keyed by strategy, symbol and
// direction, so probes from unrelated instruments are never pooled.
const MAX_PARAMETER_VARIANTS_PER_BATCH: usize = 5;
const MAX_LIVE_PROFILES_PER_SYMBOL_DIRECTION: usize = 2;
const MAX_SCOUT_PLAN_CANDIDATES: usize = 512;
const SCOUT_PARAMETER_SAMPLE_INTERVAL_MS: u64 = 4 * 60 * 60 * 1_000;
const MIN_BASELINE_LOSS_SAMPLES_FOR_WIDER_STOP_EXPLORATION: usize = 20;
const MAX_BASELINE_WIN_RATE_FOR_WIDER_STOP_EXPLORATION: f64 = 0.45;
const WIDER_STOP_VARIANTS_PER_BATCH: usize = 2;

fn baseline_losses_are_obvious(
    snapshot: &serde_json::Value,
    profile_symbol: &str,
    strategy: &str,
    parameters: &BTreeMap<String, f64>,
) -> bool {
    snapshot["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|profile| {
            profile["symbol"].as_str() == Some(profile_symbol)
                && profile["strategy"].as_str() == Some(strategy)
                && serde_json::from_value::<BTreeMap<String, f64>>(profile["parameters"].clone())
                    .is_ok_and(|profile_parameters| profile_parameters == *parameters)
        })
        .is_some_and(|profile| {
            let samples = profile["learning_samples"].as_u64().unwrap_or_default() as usize;
            let positive = profile["positive_samples"].as_u64().unwrap_or_default() as usize;
            let realized_pnl = profile["realized_pnl"].as_f64().unwrap_or_default();
            samples >= MIN_BASELINE_LOSS_SAMPLES_FOR_WIDER_STOP_EXPLORATION
                && positive <= samples
                && positive as f64 / samples as f64
                    <= MAX_BASELINE_WIN_RATE_FOR_WIDER_STOP_EXPLORATION
                && realized_pnl.is_finite()
                && realized_pnl < 0.0
        })
}

fn validate_live_scout_candidate_capacity(
    candidate_count: usize,
) -> Result<(), (StatusCode, String)> {
    if candidate_count <= MAX_SCOUT_PLAN_CANDIDATES {
        return Ok(());
    }
    Err((
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "live Scout input produced {candidate_count} candidate groups, exceeding the {}-group ScoutPlan limit; request rejected without scheduling, retry as bounded source-opportunity batches",
            MAX_SCOUT_PLAN_CANDIDATES
        ),
    ))
}

fn wider_stop_loss_probe(
    candidate: &ParameterVariant,
    baseline: &BTreeMap<String, f64>,
    specs: &[ParameterSpec],
) -> bool {
    if candidate.key != "stop_loss_percent" {
        return false;
    }
    let current = baseline.get(&candidate.key).copied().or_else(|| {
        specs
            .iter()
            .find(|spec| spec.key == candidate.key)
            .map(|spec| spec.default)
    });
    let step = specs
        .iter()
        .find(|spec| spec.key == candidate.key)
        .map_or(0.0, |spec| spec.step);
    current.is_some_and(|current| candidate.value >= current + step * 1.5 - 1e-8)
}

fn ranked_parameter_variants(
    snapshot: &serde_json::Value,
    profile_symbol: &str,
    strategy: &str,
    parameters: &BTreeMap<String, f64>,
    specs: &[ParameterSpec],
    day: u64,
) -> Vec<ParameterVariant> {
    ranked_parameter_variants_for_case(
        snapshot,
        profile_symbol,
        strategy,
        parameters,
        specs,
        day,
        None,
    )
}

fn ranked_parameter_variants_for_case(
    snapshot: &serde_json::Value,
    profile_symbol: &str,
    strategy: &str,
    parameters: &BTreeMap<String, f64>,
    specs: &[ParameterSpec],
    day: u64,
    market_regime: Option<&str>,
) -> Vec<ParameterVariant> {
    let baseline_losses_are_obvious =
        baseline_losses_are_obvious(snapshot, profile_symbol, strategy, parameters);
    let candidates = single_parameter_variants(parameters, specs, day)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|changes| {
            let (key, value) = changes.iter().next()?;
            Some(ParameterVariant {
                key: key.clone(),
                value: *value,
                changes,
            })
        })
        .collect::<Vec<_>>();
    let baseline_profile_id = strategies::profile_id(profile_symbol, strategy, parameters);
    let mut known = Vec::<(f64, ParameterVariant)>::new();
    let mut unexplored = Vec::<ParameterVariant>::new();
    for candidate in candidates {
        if wider_stop_loss_probe(&candidate, parameters, specs) && !baseline_losses_are_obvious {
            continue;
        }
        let evidence = snapshot
            .get("scout_parameter_variants")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .find(|variant| {
                variant.get("symbol").and_then(serde_json::Value::as_str) == Some(profile_symbol)
                    && variant.get("strategy").and_then(serde_json::Value::as_str) == Some(strategy)
                    && variant.get("parameter").and_then(serde_json::Value::as_str)
                        == Some(candidate.key.as_str())
                    && variant
                        .get("candidate_value")
                        .and_then(serde_json::Value::as_f64)
                        .is_some_and(|value| (value - candidate.value).abs() <= 1e-8)
                    && market_regime.is_none_or(|regime| {
                        variant
                            .get("market_regime")
                            .and_then(serde_json::Value::as_str)
                            == Some(regime)
                            && variant
                                .get("baseline_profile_id")
                                .and_then(serde_json::Value::as_str)
                                == Some(baseline_profile_id.as_str())
                    })
            });
        match evidence {
            Some(variant)
                if variant.get("rejected").and_then(serde_json::Value::as_bool) != Some(true) =>
            {
                if let Some(score) = variant
                    .get("average_net_improvement_percent")
                    .and_then(serde_json::Value::as_f64)
                    .filter(|score| score.is_finite())
                {
                    known.push((score, candidate));
                } else {
                    unexplored.push(candidate);
                }
            }
            Some(_) => {}
            None => unexplored.push(candidate),
        }
    }
    known.sort_by(|left, right| {
        right
            .0
            .total_cmp(&left.0)
            .then_with(|| left.1.key.cmp(&right.1.key))
    });
    unexplored.sort_by(|left, right| left.key.cmp(&right.key));
    if !unexplored.is_empty() {
        let offset = day as usize % unexplored.len();
        unexplored.rotate_left(offset);
    }
    let direction_of = |candidate: &ParameterVariant| {
        candidate.changes.iter().next().and_then(|(key, value)| {
            parameters
                .get(key)
                .copied()
                .or_else(|| {
                    specs
                        .iter()
                        .find(|spec| spec.key == *key)
                        .map(|spec| spec.default)
                })
                .map(|baseline| if *value < baseline { -1_i8 } else { 1_i8 })
        })
    };
    let candidate_id =
        |candidate: &ParameterVariant| (candidate.key.clone(), format!("{:.8}", candidate.value));
    let mut selected = Vec::new();
    let mut selected_ids = BTreeSet::new();

    if baseline_losses_are_obvious {
        let mut wider_stops = unexplored
            .iter()
            .filter(|candidate| wider_stop_loss_probe(candidate, parameters, specs))
            .cloned()
            .collect::<Vec<_>>();
        wider_stops.sort_by(|left, right| left.value.total_cmp(&right.value));
        if !wider_stops.is_empty() {
            let start = (day as usize * WIDER_STOP_VARIANTS_PER_BATCH) % wider_stops.len();
            for offset in 0..wider_stops.len().min(WIDER_STOP_VARIANTS_PER_BATCH) {
                if selected.len() >= MAX_PARAMETER_VARIANTS_PER_BATCH {
                    break;
                }
                let candidate = wider_stops[(start + offset) % wider_stops.len()].clone();
                let id = candidate_id(&candidate);
                if selected_ids.insert(id.clone()) {
                    unexplored.retain(|pending| candidate_id(pending) != id);
                    selected.push(candidate);
                }
            }
        }
    }

    // Keep both sides represented in every live batch whenever each side has
    // an available candidate. Prefer an unexplored value on each side; use
    // the best known result only when that side has no unexplored value.
    for direction in [1_i8, -1_i8] {
        let unexplored_index = unexplored
            .iter()
            .position(|candidate| {
                direction_of(candidate) == Some(direction)
                    && !wider_stop_loss_probe(candidate, parameters, specs)
            })
            .or_else(|| {
                unexplored
                    .iter()
                    .position(|candidate| direction_of(candidate) == Some(direction))
            });
        let candidate = unexplored_index
            .map(|index| unexplored.remove(index))
            .or_else(|| {
                let known_index = known
                    .iter()
                    .position(|(_, candidate)| direction_of(candidate) == Some(direction))?;
                Some(known.remove(known_index).1)
            });
        if let Some(candidate) = candidate {
            selected_ids.insert(candidate_id(&candidate));
            selected.push(candidate);
        }
    }

    for (_, candidate) in known {
        if selected.len() >= MAX_PARAMETER_VARIANTS_PER_BATCH {
            break;
        }
        if selected_ids.insert(candidate_id(&candidate)) {
            selected.push(candidate);
        }
    }
    for candidate in unexplored {
        if selected.len() >= MAX_PARAMETER_VARIANTS_PER_BATCH {
            break;
        }
        if selected_ids.insert(candidate_id(&candidate)) {
            selected.push(candidate);
        }
    }
    selected
}

fn live_scout_evidence_regime(signal: &serde_json::Value) -> Option<&'static str> {
    let canonical = |value: Option<&str>| match value {
        Some("range") => Some("range"),
        Some("trend") => Some("trend"),
        Some("volatile") => Some("volatile"),
        Some("mixed") => Some("mixed"),
        _ => None,
    };
    canonical(
        signal
            .get("market_regime")
            .and_then(serde_json::Value::as_str),
    )
    .or_else(|| {
        canonical(
            signal
                .get("market_state")
                .and_then(|state| state.get("evidenceRegime"))
                .and_then(serde_json::Value::as_str),
        )
    })
    .or_else(|| {
        let structure = signal
            .get("market_state")
            .and_then(|state| state.get("structure"))
            .and_then(serde_json::Value::as_str);
        match structure {
            Some("range") => Some("range"),
            Some("trend_up" | "trend_down") => Some("trend"),
            Some("mixed") => Some("mixed"),
            _ => None,
        }
    })
    .or_else(|| {
        let typed = serde_json::from_value::<crate::StrategyMarketSignal>(signal.clone()).ok()?;
        crate::market_regime(&typed)
    })
}

fn live_scout_market_state_key(signal: &serde_json::Value) -> String {
    if let Some(profile_key) = signal
        .get("market_state")
        .and_then(|state| state.get("profileKey"))
        .and_then(serde_json::Value::as_str)
        .filter(|key| strategies::LiveMarketStateClassification::key_is_supported(key))
    {
        return profile_key.to_owned();
    }
    live_scout_evidence_regime(signal)
        .map_or_else(|| "unknown".to_owned(), |regime| format!("legacy:{regime}"))
}

/// Keep live parameter-probe batches scoped to the exact source opportunity.
/// Several detectors can report on one Insights event; grouping only by
/// profile/direction/time would otherwise overwrite their baseline arms.
fn live_scout_source_opportunity_key(signal: &serde_json::Value) -> String {
    let Some(attribution) = signal
        .get("structure_attribution")
        .filter(|attribution| attribution.is_object())
    else {
        return String::new();
    };
    let source_event_id = signal
        .get("source_insight_event_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    format!(
        "{}|{}",
        source_event_id,
        serde_json::to_string(attribution).unwrap_or_default()
    )
}

/// Keep the bounded live-profile selection budget independent for each exact
/// source opportunity. Signals without structural attribution retain the
/// shared legacy budget so an empty identity cannot multiply acquisition.
fn live_scout_profile_capacity_key(
    strategy: &str,
    symbol: &str,
    direction: &str,
    market_state_key: &str,
    source_opportunity_key: &str,
) -> String {
    let profile_key = format!("{strategy}|{symbol}|{direction}|{market_state_key}");
    if source_opportunity_key.is_empty() {
        profile_key
    } else {
        format!("{profile_key}|source-opportunity:{source_opportunity_key}")
    }
}

fn attach_live_scout_market_regime(signal: &mut serde_json::Value) {
    if let Some(regime) = live_scout_evidence_regime(signal) {
        signal["market_regime"] = serde_json::json!(regime);
    }
}

fn live_scout_learning_context(
    strategy: &str,
    symbol: &str,
    direction: &str,
    market_state_key: &str,
    profile_id: &str,
    stage: &str,
) -> String {
    format!(
        "scout:live:{strategy}:{symbol}:{direction}:{market_state_key}:profile:{profile_id}:{stage}"
    )
}

#[cfg(test)]
mod live_scout_regime_attach_tests {
    use super::{
        attach_live_scout_market_regime, live_scout_evidence_regime,
        live_scout_profile_capacity_key, live_scout_source_opportunity_key,
    };
    use serde_json::json;

    #[test]
    fn attaches_canonical_regime_from_same_signal_market_state() {
        let mut signal = json!({
            "market_state": {
                "structure": "trend_up"
            }
        });

        attach_live_scout_market_regime(&mut signal);

        assert_eq!(signal["market_regime"], "trend");
    }

    #[test]
    fn leaves_unknown_structure_unassigned_and_preserves_canonical_regime() {
        let mut unknown = json!({"market_state":{"structure":"unknown"}});
        attach_live_scout_market_regime(&mut unknown);
        assert!(unknown.get("market_regime").is_none());

        let mut canonical = json!({
            "market_regime":"range",
            "market_state":{"structure":"trend_up"}
        });
        attach_live_scout_market_regime(&mut canonical);
        assert_eq!(canonical["market_regime"], "range");
    }

    #[test]
    fn derives_regime_from_typed_live_insight_features_without_market_state() {
        let mut signal = json!({
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "ranging_probability":0.8,
            "market_state":null,
            "components":{
                "trend_5m_volatility_units":0.2,
                "volatility_1m_percent":0.1
            }
        });

        assert_eq!(live_scout_evidence_regime(&signal), Some("range"));
        attach_live_scout_market_regime(&mut signal);
        assert_eq!(signal["market_regime"], "range");

        let mut without_evidence = json!({
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "market_state":null,
            "ranging_probability":null,
            "components":{}
        });
        assert_eq!(live_scout_evidence_regime(&without_evidence), None);
        attach_live_scout_market_regime(&mut without_evidence);
        assert!(without_evidence.get("market_regime").is_none());
    }

    #[test]
    fn live_probe_identity_separates_source_opportunities_without_splitting_arms() {
        let baseline = json!({
            "source_insight_event_id":"insights-event:test-1",
            "structure_attribution":{
                "catalogue_id":"CLASS-DOUBLE",
                "detector_id":"CLASS-DOUBLE:v1",
                "detector_version":"CLASS-DOUBLE:v1",
                "variant_id":"default",
                "parameters_sha256":"sha256:test",
                "opportunity_cluster_id":"cluster-a"
            }
        });
        let variant = baseline.clone();
        let mut other_event = baseline.clone();
        other_event["source_insight_event_id"] = json!("insights-event:test-2");
        let other_opportunity = json!({
            "source_insight_event_id":"insights-event:test-1",
            "structure_attribution":{
                "catalogue_id":"CLASS-HS",
                "detector_id":"CLASS-HS:v1",
                "detector_version":"CLASS-HS:v1",
                "variant_id":"default",
                "parameters_sha256":"sha256:test",
                "opportunity_cluster_id":"cluster-b"
            }
        });

        assert_eq!(
            live_scout_source_opportunity_key(&baseline),
            live_scout_source_opportunity_key(&variant),
            "baseline and parameter arms from one exact opportunity must coalesce"
        );
        assert_ne!(
            live_scout_source_opportunity_key(&baseline),
            live_scout_source_opportunity_key(&other_opportunity),
            "different catalogue/cluster identities from one event must not overwrite"
        );
        assert_ne!(
            live_scout_source_opportunity_key(&baseline),
            live_scout_source_opportunity_key(&other_event),
            "different Insights event identities must not share a live probe batch"
        );
        assert!(live_scout_source_opportunity_key(&json!({"symbol":"BTC-USDT"})).is_empty());
    }

    #[test]
    fn live_profile_capacity_is_shared_by_arms_but_separate_by_opportunity() {
        let baseline = json!({
            "source_insight_event_id":"insights-event:test-1",
            "structure_attribution":{
                "catalogue_id":"CLASS-RECTANGLE",
                "detector_id":"CLASS-RECTANGLE:v1",
                "detector_version":"CLASS-RECTANGLE:v1",
                "variant_id":"default",
                "parameters_sha256":"sha256:rectangle",
                "opportunity_cluster_id":"cluster-rectangle"
            }
        });
        let variant = baseline.clone();
        let other_opportunity = json!({
            "source_insight_event_id":"insights-event:test-1",
            "structure_attribution":{
                "catalogue_id":"CLASS-DOUBLE",
                "detector_id":"CLASS-DOUBLE:v1",
                "detector_version":"CLASS-DOUBLE:v1",
                "variant_id":"default",
                "parameters_sha256":"sha256:double",
                "opportunity_cluster_id":"cluster-double"
            }
        });
        let capacity_key = |signal: &serde_json::Value| {
            live_scout_profile_capacity_key(
                "trend_following",
                "BTC-USDT",
                "bullish",
                "trend",
                &live_scout_source_opportunity_key(signal),
            )
        };

        assert_eq!(capacity_key(&baseline), capacity_key(&variant));
        assert_ne!(capacity_key(&baseline), capacity_key(&other_opportunity));
        assert_eq!(
            live_scout_profile_capacity_key("trend_following", "BTC-USDT", "bullish", "trend", ""),
            "trend_following|BTC-USDT|bullish|trend",
            "unattributed input must retain the bounded legacy budget"
        );
    }
}

fn live_scout_case_cooldown_ms(
    snapshot: &serde_json::Value,
    symbol: &str,
    strategy: &str,
    parameters: &BTreeMap<String, f64>,
    market_regime: Option<&str>,
    now_ms: u64,
) -> u64 {
    const UNDER_COVERED_COOLDOWN_MS: u64 = 5 * 60 * 1_000;
    const COVERED_COOLDOWN_MS: u64 = 60 * 60 * 1_000;
    let profile_id = strategies::profile_id(symbol, strategy, parameters);
    let evidence_key = market_regime.map_or_else(
        || profile_id.clone(),
        |regime| format!("{profile_id}|regime:{regime}"),
    );
    let Some(evidence) = snapshot
        .get("walk_forward_evidence")
        .and_then(|values| values.get(&evidence_key))
    else {
        return UNDER_COVERED_COOLDOWN_MS;
    };
    let minimum_samples = parameters
        .get(strategies::StrategyParameterKey::ScoutMinimumWalkForwardSamples.as_str())
        .copied()
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value.round() as usize)
        .unwrap_or(10);
    let maximum_age_ms = parameters
        .get(strategies::StrategyParameterKey::ScoutMaximumEvidenceAgeSeconds.as_str())
        .copied()
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| (value as u64).saturating_mul(1_000))
        .unwrap_or(24 * 60 * 60 * 1_000);
    let samples = evidence
        .get("sampleCount")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default() as usize;
    let last_sample = evidence
        .get("lastSampleTimestampMs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_default();
    if samples < minimum_samples
        || last_sample == 0
        || now_ms.saturating_sub(last_sample) > maximum_age_ms
    {
        UNDER_COVERED_COOLDOWN_MS
    } else {
        COVERED_COOLDOWN_MS
    }
}

fn daily_parameter_batch_key(signal: &serde_json::Value) -> String {
    let decision = &signal["strategy_decision"];
    let baseline = decision
        .get("scout_parameter_baseline_decision")
        .unwrap_or(decision);
    format!(
        "{}|{}|{}|{}|{}|window:{}",
        signal["strategy"].as_str().unwrap_or_default(),
        signal["symbol"].as_str().unwrap_or_default(),
        signal["direction"].as_str().unwrap_or_default(),
        baseline["bar_close_timestamp"]
            .as_u64()
            .or_else(|| baseline["monthly_anchor_close_time_ms"].as_u64())
            .or_else(|| signal["timestamp"].as_u64())
            .unwrap_or_default(),
        baseline["strategy_parameters"],
        signal["_scout_probe_window"].as_u64().unwrap_or_default()
    )
}

fn group_daily_parameter_variants(
    signals: Vec<serde_json::Value>,
) -> Vec<(usize, serde_json::Value, Vec<serde_json::Value>, String)> {
    let mut groups = BTreeMap::<String, (usize, Vec<serde_json::Value>)>::new();
    for (index, signal) in signals.into_iter().enumerate() {
        let is_probe = signal
            .get("strategy_decision")
            .and_then(|decision| decision.get("scout_parameter_probe"))
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        let key = if is_probe {
            format!("probe:{}", daily_parameter_batch_key(&signal))
        } else {
            format!("single:{index}")
        };
        let entry = groups.entry(key).or_insert_with(|| (index, Vec::new()));
        entry.0 = entry.0.min(index);
        entry.1.push(signal);
    }
    let mut batches = groups
        .into_iter()
        .map(|(key, (index, mut signals))| {
            signals.sort_by(|left, right| {
                left["strategy_decision"]["scout_parameter_key"]
                    .as_str()
                    .cmp(&right["strategy_decision"]["scout_parameter_key"].as_str())
                    .then_with(|| {
                        left["strategy_decision"]["scout_parameter_value"]
                            .as_f64()
                            .partial_cmp(
                                &right["strategy_decision"]["scout_parameter_value"].as_f64(),
                            )
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
            });
            if key.starts_with("probe:") && signals.len() > MAX_PARAMETER_VARIANTS_PER_BATCH {
                let day = signals[0]["timestamp"].as_u64().unwrap_or_default() / 86_400_000;
                let offset = day as usize % signals.len();
                signals.rotate_left(offset);
                signals.truncate(MAX_PARAMETER_VARIANTS_PER_BATCH);
            }
            let batch_id = probe_id(&key);
            (index, signals[0].clone(), signals, batch_id)
        })
        .collect::<Vec<_>>();
    batches.sort_by_key(|batch| batch.0);
    batches
}

async fn receive_daily_scout_inputs(
    State(service): State<ServiceState>,
    Json(request): Json<DailyScoutSignalsRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    if request.request_id.is_empty()
        || request.request_id.len() > 240
        || request.signals.len() > 2_000
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid daily Scout input batch".into(),
        ));
    }
    let configuration = service.scout.data.lock().await.scout_configuration.clone();
    let mut candidates = Vec::new();
    let mut portfolio_templates = Vec::new();
    let probe_window = request.now_ms / SCOUT_PARAMETER_SAMPLE_INTERVAL_MS;
    let signal_batches = group_daily_parameter_variants(
        request
            .signals
            .into_iter()
            .filter(|signal| {
                signal
                    .get("symbol")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(is_liquid_scout_symbol)
            })
            .map(|mut signal| {
                signal["_scout_probe_window"] = serde_json::json!(probe_window);
                signal
            })
            .collect(),
    );
    for (index, signal, probe_signals, batch_id) in signal_batches {
        let Some(strategy_name) = signal.get("strategy").and_then(serde_json::Value::as_str) else {
            continue;
        };
        if !configuration
            .strategies
            .iter()
            .any(|selected| selected == strategy_name)
        {
            continue;
        }
        let Some(strategy) = strategies::Strategy::from_name(strategy_name) else {
            continue;
        };
        if strategy.is_legacy_composite() || strategy.is_live_insight() || strategy.is_dated_carry()
        {
            continue;
        }
        let parameters = signal
            .get("strategy_decision")
            .and_then(|decision| decision.get("strategy_parameters"))
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
            .unwrap_or_default();
        let input =
            strategies::StrategyInput::from_candidate_json(signal.clone(), parameters.clone())
                .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
        let decision = strategy
            .evaluate(&input)
            .unwrap_or(strategies::StrategyDecision::Reject);
        let decision_name = match decision {
            strategies::StrategyDecision::Enter => "enter",
            strategies::StrategyDecision::Scout => "scout",
            _ => "reject",
        };
        let probe = signal.get("strategy_decision").and_then(|decision| {
            Some((
                decision.get("scout_parameter_key")?.as_str()?,
                decision.get("scout_parameter_value")?.as_f64()?,
            ))
        });
        let Some(symbol) = signal.get("symbol").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(direction) = signal.get("direction").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let timestamp = signal
            .get("timestamp")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(request.now_ms);
        let decision_id = format!(
            "{}|{}|{}|{}|scout:daily:{}:{index}",
            timestamp, symbol, direction, strategy_name, probe_window
        );
        let mut audit = signal.clone();
        audit
            .as_object_mut()
            .map(|object| object.remove("_scout_probe_window"));
        audit["decision_id"] = serde_json::json!(decision_id);
        audit["trade_id"] = serde_json::json!(decision_id);
        audit["timestamp"] = serde_json::json!(request.now_ms);
        audit["signal_timestamp"] = serde_json::json!(timestamp);
        audit["stage"] = serde_json::json!("decision");
        audit["status"] = serde_json::json!("scouted");
        audit["scout"] = serde_json::json!(true);
        audit["strategy_parameters"] = serde_json::to_value(&parameters).unwrap_or_default();
        audit["scout_notional_usd"] = serde_json::json!(configuration.max_sample_notional);
        audit["scout_learning_context"] = serde_json::json!(format!(
            "scout:daily:{strategy_name}:{symbol}:{direction}:trade"
        ));
        audit["market_context"] =
            serde_json::json!(format!("daily:{strategy_name}:{symbol}:{direction}"));
        if let Some((key, value)) = probe {
            audit["scout_parameter_key"] = serde_json::json!(key);
            audit["scout_parameter_value"] = serde_json::json!(value);
            audit["scout_parameter_profile_symbol"] = serde_json::json!(symbol);
        }
        let stop = parameters
            .get("stop_loss_percent")
            .copied()
            .unwrap_or(configuration.stop_loss_percent);
        let target = parameters
            .get("take_profit_percent")
            .copied()
            .unwrap_or(configuration.take_profit_percent);
        audit["stop_loss_percent"] = serde_json::json!(stop);
        audit["take_profit_percent"] = serde_json::json!(target);
        let daily_features_present = input.daily_features.is_some();
        let template = ScoutAuditTemplate {
            base_audit: audit,
            notional_usd: configuration.max_sample_notional,
            learning_context: format!("scout:daily:{strategy_name}:{symbol}:{direction}:scenario"),
            stop_loss_percent: stop,
            take_profit_percent: target,
            level_percent: 0.0,
            strategy_only: false,
            parameter_entry_eligible: probe.map(|_| {
                matches!(
                    decision,
                    strategies::StrategyDecision::Enter | strategies::StrategyDecision::Scout
                )
            }),
            parameter_specs: strategies::scout_parameter_specs(strategy),
        };
        if strategy == strategies::Strategy::RiskAdjustedTrendPortfolio
            && decision == strategies::StrategyDecision::Enter
            && probe.is_none()
        {
            portfolio_templates.push(template);
            continue;
        }
        let (audit_templates, entry_eligible, sample_group_id) = if let Some((_key, _value)) = probe
        {
            let Some(baseline_decision) = signal
                .get("strategy_decision")
                .and_then(|decision| decision.get("scout_parameter_baseline_decision"))
                .cloned()
            else {
                continue;
            };
            let baseline_parameters = baseline_decision
                .get("strategy_parameters")
                .cloned()
                .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
                .unwrap_or_default();
            let mut baseline_signal = signal.clone();
            baseline_signal["strategy_decision"] = baseline_decision.clone();
            let baseline_input = strategies::StrategyInput::from_candidate_json(
                baseline_signal,
                baseline_parameters.clone(),
            )
            .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
            let baseline_decision_result = strategy
                .evaluate(&baseline_input)
                .unwrap_or(strategies::StrategyDecision::Reject);
            let baseline_eligible = matches!(
                baseline_decision_result,
                strategies::StrategyDecision::Enter | strategies::StrategyDecision::Scout
            );
            let mut eligible_variants = Vec::new();
            for probe_signal in &probe_signals {
                let variant_decision = probe_signal
                    .get("strategy_decision")
                    .cloned()
                    .unwrap_or_default();
                let variant_parameters = variant_decision
                    .get("strategy_parameters")
                    .cloned()
                    .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
                    .unwrap_or_default();
                let variant_input = strategies::StrategyInput::from_candidate_json(
                    probe_signal.clone(),
                    variant_parameters.clone(),
                )
                .map_err(|error| (StatusCode::BAD_REQUEST, error))?;
                let variant_result = strategy
                    .evaluate(&variant_input)
                    .unwrap_or(strategies::StrategyDecision::Reject);
                let Some((variant_key, variant_value)) = variant_decision
                    .get("scout_parameter_key")
                    .and_then(serde_json::Value::as_str)
                    .zip(
                        variant_decision
                            .get("scout_parameter_value")
                            .and_then(serde_json::Value::as_f64),
                    )
                else {
                    continue;
                };
                let variant_key = variant_key.to_owned();
                let variant_eligible = matches!(
                    variant_result,
                    strategies::StrategyDecision::Enter | strategies::StrategyDecision::Scout
                );
                eligible_variants.push((
                    variant_decision,
                    variant_parameters,
                    variant_key,
                    variant_value,
                    variant_eligible,
                ));
            }
            let has_eligible_variant = eligible_variants
                .iter()
                .any(|(_, _, _, _, eligible)| *eligible);
            if !paired_probe_has_entering_side(baseline_eligible, has_eligible_variant) {
                continue;
            }
            let profile_symbol = signal
                .get("strategy_decision")
                .and_then(|decision| decision.get("scout_parameter_profile_symbol"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or(symbol);
            let mut templates = Vec::with_capacity(eligible_variants.len() + 1);
            let comparison_ids = eligible_variants
                .iter()
                .map(|(_, _, variant_key, variant_value, _)| {
                    format!(
                        "scout-pair:{}",
                        probe_id(&format!("{batch_id}|{variant_key}|{variant_value:.8}"))
                    )
                })
                .collect::<Vec<_>>();
            if baseline_eligible {
                let mut baseline_template = template.clone();
                baseline_template.strategy_only = true;
                baseline_template.parameter_entry_eligible = Some(true);
                baseline_template.base_audit["strategy_decision"] = baseline_decision;
                baseline_template.base_audit["strategy_parameters"] =
                    serde_json::to_value(&baseline_parameters).unwrap_or_default();
                baseline_template.base_audit["stop_loss_percent"] = serde_json::json!(
                    baseline_parameters
                        .get("stop_loss_percent")
                        .copied()
                        .unwrap_or(configuration.stop_loss_percent)
                );
                baseline_template.base_audit["take_profit_percent"] = serde_json::json!(
                    baseline_parameters
                        .get("take_profit_percent")
                        .copied()
                        .unwrap_or(configuration.take_profit_percent)
                );
                baseline_template.base_audit["scout_comparison_role"] =
                    serde_json::json!("baseline");
                baseline_template.base_audit["scout_comparison_ids"] =
                    serde_json::json!(comparison_ids);
                baseline_template.base_audit["scout_comparison_parameter_profile_symbol"] =
                    serde_json::json!(profile_symbol);
                let zero_sides = eligible_variants.iter().filter_map(|(_, _, variant_key, variant_value, eligible)| {
                    (!eligible).then(|| serde_json::json!({
                        "comparison_id": format!("scout-pair:{}", probe_id(&format!("{batch_id}|{variant_key}|{variant_value:.8}"))),
                        "parameter_key": variant_key,
                        "parameter_value": variant_value,
                        "profile_symbol": profile_symbol,
                    }))
                }).collect::<Vec<_>>();
                baseline_template.base_audit["scout_comparison_zero_sides"] =
                    serde_json::json!(zero_sides);
                baseline_template.base_audit.as_object_mut().map(|audit| {
                    audit.remove("scout_parameter_key");
                    audit.remove("scout_parameter_value");
                    audit.remove("scout_parameter_profile_symbol");
                    audit.remove("scout_parameter_entry_eligible");
                });
                templates.push(baseline_template);
            }
            for (
                variant_decision,
                variant_parameters,
                variant_key,
                variant_value,
                variant_eligible,
            ) in eligible_variants
            {
                if !variant_eligible {
                    continue;
                }
                let comparison_id = format!(
                    "scout-pair:{}",
                    probe_id(&format!("{batch_id}|{variant_key}|{variant_value:.8}"))
                );
                let mut variant_template = template.clone();
                variant_template.strategy_only = true;
                variant_template.parameter_entry_eligible = Some(true);
                variant_template.base_audit["strategy_decision"] = variant_decision;
                variant_template.base_audit["strategy_parameters"] =
                    serde_json::to_value(&variant_parameters).unwrap_or_default();
                variant_template.base_audit["stop_loss_percent"] = serde_json::json!(
                    variant_parameters
                        .get("stop_loss_percent")
                        .copied()
                        .unwrap_or(configuration.stop_loss_percent)
                );
                variant_template.base_audit["take_profit_percent"] = serde_json::json!(
                    variant_parameters
                        .get("take_profit_percent")
                        .copied()
                        .unwrap_or(configuration.take_profit_percent)
                );
                variant_template.base_audit["scout_parameter_key"] = serde_json::json!(variant_key);
                variant_template.base_audit["scout_parameter_value"] =
                    serde_json::json!(variant_value);
                variant_template.base_audit["scout_parameter_profile_symbol"] =
                    serde_json::json!(profile_symbol);
                variant_template.base_audit["scout_comparison_role"] = serde_json::json!("variant");
                variant_template.base_audit["scout_comparison_id"] =
                    serde_json::json!(comparison_id);
                variant_template.base_audit["scout_comparison_parameter_key"] =
                    serde_json::json!(variant_key);
                variant_template.base_audit["scout_comparison_parameter_value"] =
                    serde_json::json!(variant_value);
                variant_template.base_audit["scout_comparison_parameter_profile_symbol"] =
                    serde_json::json!(profile_symbol);
                if !baseline_eligible {
                    variant_template.base_audit["scout_comparison_zero_role"] =
                        serde_json::json!("baseline");
                }
                templates.push(variant_template);
            }
            (templates, true, format!("daily-parameter-batch:{batch_id}"))
        } else {
            (vec![template], true, String::new())
        };
        let cooldown_key = if sample_group_id.is_empty() {
            String::new()
        } else {
            format!("daily|paired-batch:{batch_id}")
        };
        candidates.push(ScoutPlanCandidate {
            generate_group_id: sample_group_id.is_empty(),
            sample_group_id,
            cooldown_key,
            profile_key: format!("{strategy_name}|{symbol}"),
            eligible: entry_eligible,
            parameter_variant: probe.is_some(),
            cooldown_ms: if probe.is_some() {
                SCOUT_PARAMETER_SAMPLE_INTERVAL_MS
            } else {
                300_000
            },
            audit_plans: Vec::new(),
            audit_templates,
            sample_payload: None,
            daily_policy: Some(DailyScoutPolicy {
                evaluator_decision: decision_name.into(),
                selected_scout: true,
                strategy_candidate: true,
                daily_features_present,
                independent_non_donchian_strategy: !strategy_name.starts_with("donchian-"),
                parameter_key: probe.map(|(key, _)| key.to_owned()),
                parameter_value: probe.map(|(_, value)| value),
            }),
            live_policy: None,
        });
    }
    if !portfolio_templates.is_empty()
        && portfolio_templates.len() <= configuration.max_active_positions
    {
        let sample_group_id = format!("risk-adjusted-trend-portfolio:{}", request.now_ms);
        candidates.insert(
            0,
            ScoutPlanCandidate {
                generate_group_id: false,
                sample_group_id,
                cooldown_key: "risk-adjusted-trend-portfolio".into(),
                profile_key: "risk-adjusted-trend-portfolio".into(),
                eligible: true,
                parameter_variant: false,
                cooldown_ms: 86_400_000,
                audit_plans: Vec::new(),
                audit_templates: portfolio_templates,
                sample_payload: None,
                daily_policy: None,
                live_policy: None,
            },
        );
    }
    if candidates.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let plan = ScoutPlanRequest {
        request_id: request.request_id,
        now_ms: request.now_ms,
        max_active_batches: configuration.max_active_samples,
        max_active_variants_per_profile: 6,
        legacy_cooldowns: BTreeMap::new(),
        legacy_comparisons: Vec::new(),
        candidates,
    };
    let _ = create_scout_plan(State(service), Json(plan)).await?;
    Ok(StatusCode::ACCEPTED)
}

fn paired_probe_has_entering_side(baseline_eligible: bool, variant_eligible: bool) -> bool {
    baseline_eligible || variant_eligible
}

#[derive(Default)]
struct LiveScoutProbeBatch {
    strategy: String,
    symbol: String,
    direction: String,
    signal_timestamp_ms: u64,
    baseline_profile_key: String,
    baseline_parameters: BTreeMap<String, f64>,
    baseline_signal: Option<serde_json::Value>,
    variants: BTreeMap<(String, String), (serde_json::Value, ParameterVariant)>,
}

fn live_profile_arm_key(profile: &LiveScoutProfile) -> String {
    format!(
        "{}|{}|{}|regime:{}",
        profile.strategy,
        profile.symbol,
        serde_json::to_string(&profile.parameters).unwrap_or_default(),
        profile.market_regime.as_deref().unwrap_or("unknown")
    )
}

#[cfg(test)]
mod paired_probe_tests {
    use super::{
        BTreeMap, BTreeSet, MAX_PARAMETER_VARIANTS_PER_BATCH, ParameterSpec,
        daily_parameter_batch_key, group_daily_parameter_variants, paired_probe_has_entering_side,
        ranked_parameter_variants,
    };
    use crate::scouts::probe_id;

    #[test]
    fn parameter_probe_skips_only_when_both_profiles_reject_the_signal() {
        assert!(paired_probe_has_entering_side(true, true));
        assert!(paired_probe_has_entering_side(true, false));
        assert!(paired_probe_has_entering_side(false, true));
        assert!(!paired_probe_has_entering_side(false, false));
    }

    #[test]
    fn cross_path_variant_ranking_caps_at_five_and_reserves_exploration() {
        let specs = ["a", "b", "c", "d"]
            .into_iter()
            .map(|key| ParameterSpec {
                key: key.into(),
                label: key.into(),
                default: 5.0,
                min: 0.0,
                max: 10.0,
                step: 1.0,
                unit: "units".into(),
                learning_direction: 1.0,
            })
            .collect::<Vec<_>>();
        let baseline = ["a", "b", "c", "d"]
            .into_iter()
            .map(|key| (key.to_owned(), 5.0))
            .collect::<BTreeMap<_, _>>();
        let snapshot = serde_json::json!({
            "scout_parameter_variants": [
                {"symbol":"BTC-USDT", "strategy":"live-momentum", "parameter":"a", "candidate_value":6.0, "average_net_improvement_percent":6.0, "rejected":false},
                {"symbol":"BTC-USDT", "strategy":"live-momentum", "parameter":"b", "candidate_value":6.0, "average_net_improvement_percent":3.0, "rejected":false},
                {"symbol":"BTC-USDT", "strategy":"live-momentum", "parameter":"c", "candidate_value":6.0, "average_net_improvement_percent":1.0, "rejected":false}
            ]
        });
        let selected =
            ranked_parameter_variants(&snapshot, "BTC-USDT", "live-momentum", &baseline, &specs, 0);
        assert_eq!(selected.len(), MAX_PARAMETER_VARIANTS_PER_BATCH);
        let directions = selected
            .iter()
            .map(|variant| {
                let value = variant.changes.values().next().unwrap();
                if value < &5.0 { -1_i8 } else { 1_i8 }
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(directions, BTreeSet::from([-1, 1]));
        assert!(selected.iter().any(|variant| variant.key == "a"));
    }

    #[test]
    fn live_entry_thresholds_reach_the_bounded_ranked_variant_batch() {
        let specs = strategies::scout_parameter_specs(strategies::Strategy::LiveMomentum);
        let mut baseline = specs
            .iter()
            .map(|spec| (spec.key.clone(), spec.default))
            .collect::<BTreeMap<_, _>>();
        for key in [
            "minimum_momentum_trend",
            "minimum_momentum_range",
            "minimum_momentum_volatile",
        ] {
            baseline.insert(key.to_owned(), 0.01);
        }
        let selected = ranked_parameter_variants(
            &serde_json::json!({}),
            "BTC-USDT",
            "live-momentum",
            &baseline,
            &specs,
            0,
        );
        assert!(!selected.is_empty());
        assert!(
            selected.iter().any(|variant| {
                matches!(
                    variant.key.as_str(),
                    "minimum_momentum_trend"
                        | "minimum_momentum_range"
                        | "minimum_momentum_volatile"
                )
            }),
            "the bounded batch should include an entry-threshold probe"
        );
        assert!(selected.iter().all(|variant| {
            variant.changes.len() == 1
                && specs
                    .iter()
                    .find(|spec| spec.key == variant.key)
                    .is_some_and(|spec| {
                        variant.value >= spec.min
                            && variant.value <= spec.max
                            && (((variant.value - spec.min) / spec.step).round()
                                - (variant.value - spec.min) / spec.step)
                                .abs()
                                <= 1e-6
                    })
        }));
    }

    #[test]
    fn obviously_losing_baseline_reserves_scout_slots_for_wider_stop_boundaries() {
        let spec = ParameterSpec {
            key: "stop_loss_percent".into(),
            label: "Stop loss".into(),
            default: 0.5,
            min: 0.1,
            max: 1.5,
            step: 0.05,
            unit: "%".into(),
            learning_direction: -1.0,
        };
        let specs = vec![spec];
        let baseline = BTreeMap::from([("stop_loss_percent".into(), 0.5)]);
        let profile = |learning_samples, positive_samples, realized_pnl| {
            serde_json::json!({
                "symbol": "BTC-USDT",
                "strategy": "live-momentum",
                "parameters": baseline,
                "learning_samples": learning_samples,
                "positive_samples": positive_samples,
                "realized_pnl": realized_pnl
            })
        };
        let losing_snapshot = serde_json::json!({"profiles": [profile(40, 16, -2.0)]});

        let selected = ranked_parameter_variants(
            &losing_snapshot,
            "BTC-USDT",
            "live-momentum",
            &baseline,
            &specs,
            0,
        );
        let values = selected
            .iter()
            .filter(|variant| variant.key == "stop_loss_percent")
            .map(|variant| variant.value)
            .collect::<Vec<_>>();
        assert!(values.contains(&0.65));
        assert!(values.contains(&0.75));
        assert!(values.contains(&1.0));

        let profitable_snapshot = serde_json::json!({"profiles": [profile(40, 25, 2.0)]});
        let selected = ranked_parameter_variants(
            &profitable_snapshot,
            "BTC-USDT",
            "live-momentum",
            &baseline,
            &specs,
            0,
        );
        assert!(
            selected
                .iter()
                .all(|variant| variant.value <= 0.55 || variant.key != "stop_loss_percent")
        );

        let thin_losing_snapshot = serde_json::json!({"profiles": [profile(19, 5, -2.0)]});
        let selected = ranked_parameter_variants(
            &thin_losing_snapshot,
            "BTC-USDT",
            "live-momentum",
            &baseline,
            &specs,
            0,
        );
        assert!(
            selected
                .iter()
                .all(|variant| variant.value <= 0.55 || variant.key != "stop_loss_percent")
        );
    }

    #[test]
    fn same_signal_variants_form_one_bounded_batch() {
        let baseline = serde_json::json!({
            "strategy_parameters": {"threshold": 0.5},
            "bar_close_timestamp": 100,
        });
        let signals = (0..5)
            .map(|index| {
                serde_json::json!({
                "strategy": "test-strategy",
                "symbol": "BTC-USDT",
                "direction": "bullish",
                "timestamp": 100,
                "strategy_decision": {
                    "scout_parameter_probe": true,
                    "scout_parameter_key": format!("parameter_{index}"),
                    "scout_parameter_value": index as f64,
                    "scout_parameter_baseline_decision": baseline,
                }
                })
            })
            .collect();
        let batches = group_daily_parameter_variants(signals);
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].2.len(), MAX_PARAMETER_VARIANTS_PER_BATCH);
        assert_eq!(
            batches[0].3,
            probe_id(&format!(
                "probe:{}",
                daily_parameter_batch_key(&batches[0].1)
            ))
        );
    }
}

#[derive(Clone, Copy, Default)]
struct LiveThesisSignalObservation {
    timestamp_ms: u64,
    bid: f64,
    ask: f64,
    taker_fee_rate: f64,
    bullish_strength: Option<f64>,
    bearish_strength: Option<f64>,
}

fn record_live_thesis_failure_observations(
    instances: &mut BTreeMap<String, serde_json::Value>,
    signals: &[serde_json::Value],
) -> Vec<String> {
    let mut observations = BTreeMap::<(String, String), LiveThesisSignalObservation>::new();
    for signal in signals {
        let (
            Some(strategy),
            Some(symbol),
            Some(direction),
            Some(timestamp_ms),
            Some(bid),
            Some(ask),
        ) = (
            signal.get("strategy").and_then(serde_json::Value::as_str),
            signal.get("symbol").and_then(serde_json::Value::as_str),
            signal.get("direction").and_then(serde_json::Value::as_str),
            signal
                .get("book_updated_at_ms")
                .and_then(serde_json::Value::as_u64),
            signal.get("best_bid").and_then(serde_json::Value::as_f64),
            signal.get("best_ask").and_then(serde_json::Value::as_f64),
        )
        else {
            continue;
        };
        let Some(strength) = signal
            .get("strength")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
        else {
            continue;
        };
        if !matches!(direction, "bullish" | "bearish")
            || !bid.is_finite()
            || !ask.is_finite()
            || bid <= 0.0
            || ask < bid
        {
            continue;
        }
        let fee_rate = signal
            .get("scout_taker_fee_rate")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && (0.0..=0.02).contains(value))
            .unwrap_or(0.001);
        let observation = observations
            .entry((strategy.to_owned(), symbol.to_owned()))
            .or_default();
        if timestamp_ms > observation.timestamp_ms {
            *observation = LiveThesisSignalObservation {
                timestamp_ms,
                bid,
                ask,
                taker_fee_rate: fee_rate,
                bullish_strength: None,
                bearish_strength: None,
            };
        }
        if timestamp_ms == observation.timestamp_ms {
            let same_direction_strength = if direction == "bullish" {
                &mut observation.bullish_strength
            } else {
                &mut observation.bearish_strength
            };
            *same_direction_strength =
                Some(same_direction_strength.map_or(strength, |previous| previous.max(strength)));
        }
    }

    let mut changed_ids = Vec::new();
    for (decision_id, instance) in instances {
        if instance["scout_exit_scenario"]
            .as_str()
            .unwrap_or("strategy")
            != "strategy"
            || instance["scout_net_return_percent"].is_number()
            || instance["scout_thesis_failure_exit_net_return_percent"].is_number()
            || instance["scout_thesis_failure_stop_timestamp_ms"].is_number()
        {
            continue;
        }
        let (Some(strategy), Some(symbol), Some(direction)) = (
            instance["strategy"].as_str(),
            instance["symbol"].as_str(),
            instance["direction"].as_str(),
        ) else {
            continue;
        };
        let Some(observation) = observations.get(&(strategy.to_owned(), symbol.to_owned())) else {
            continue;
        };
        let last_timestamp = instance["scout_thesis_failure_last_signal_timestamp_ms"]
            .as_u64()
            .unwrap_or_default();
        if observation.timestamp_ms <= last_timestamp {
            continue;
        }
        let parameters = instance["strategy_parameters"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let Some(loss_activation) = parameters
            .get("thesis_failure_loss_activation_percent")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
        else {
            continue;
        };
        let Some(confirmation_samples) = parameters
            .get("thesis_failure_confirmation_samples")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite())
            .map(|value| value.round().clamp(1.0, 4.0) as u32)
        else {
            continue;
        };
        let Some(minimum_strength) = parameters
            .get("thesis_failure_minimum_signal_strength")
            .and_then(serde_json::Value::as_f64)
            .filter(|value| value.is_finite())
        else {
            continue;
        };
        let stop_loss_percent = instance["stop_loss_percent"]
            .as_f64()
            .or_else(|| {
                parameters
                    .get("stop_loss_percent")
                    .and_then(serde_json::Value::as_f64)
            })
            .filter(|value| value.is_finite() && *value > 0.0);
        let (opposing_strength, exit_price, direction_sign) = match direction {
            "bullish" => (observation.bearish_strength, observation.bid, 1.0),
            "bearish" => (observation.bullish_strength, observation.ask, -1.0),
            _ => continue,
        };
        let entry_price = match direction {
            "bullish" => instance["scout_entry_ask"]
                .as_f64()
                .or_else(|| instance["scout_entry_price"].as_f64()),
            "bearish" => instance["scout_entry_bid"]
                .as_f64()
                .or_else(|| instance["scout_entry_price"].as_f64()),
            _ => None,
        };
        let Some(entry_price) = entry_price.filter(|value| value.is_finite() && *value > 0.0)
        else {
            continue;
        };
        let net_return_percent = ((exit_price / entry_price - 1.0) * direction_sign
            - 2.0 * observation.taker_fee_rate)
            * 100.0;
        if stop_loss_percent.is_some_and(|stop| net_return_percent <= -stop) {
            instance["scout_thesis_failure_confirmation_count"] = serde_json::json!(0);
            instance["scout_thesis_failure_last_signal_timestamp_ms"] =
                serde_json::json!(observation.timestamp_ms);
            instance["scout_thesis_failure_stop_timestamp_ms"] =
                serde_json::json!(observation.timestamp_ms);
            instance["scout_taker_fee_rate"] = serde_json::json!(observation.taker_fee_rate);
            changed_ids.push(decision_id.clone());
            continue;
        }
        let invalidation_confirmed = opposing_strength
            .is_some_and(|strength| strength >= minimum_strength)
            && net_return_percent <= -loss_activation
            && stop_loss_percent.is_none_or(|stop| net_return_percent > -stop);
        let current_count = instance["scout_thesis_failure_confirmation_count"]
            .as_u64()
            .unwrap_or_default() as u32;
        let next_count = if invalidation_confirmed {
            current_count.saturating_add(1).min(confirmation_samples)
        } else {
            0
        };
        instance["scout_thesis_failure_confirmation_count"] = serde_json::json!(next_count);
        instance["scout_thesis_failure_last_signal_timestamp_ms"] =
            serde_json::json!(observation.timestamp_ms);
        instance["scout_taker_fee_rate"] = serde_json::json!(observation.taker_fee_rate);
        if next_count >= confirmation_samples {
            instance["scout_thesis_failure_exit_net_return_percent"] =
                serde_json::json!(net_return_percent);
            instance["scout_thesis_failure_exit_timestamp_ms"] =
                serde_json::json!(observation.timestamp_ms);
        }
        changed_ids.push(decision_id.clone());
    }
    changed_ids
}

fn load_scout_instances_for_signals(
    path: &std::path::Path,
    signals: &[serde_json::Value],
) -> anyhow::Result<BTreeMap<String, serde_json::Value>> {
    let targets = signals
        .iter()
        .filter_map(|signal| {
            Some((
                signal.get("strategy")?.as_str()?.to_owned(),
                signal.get("symbol")?.as_str()?.to_owned(),
            ))
        })
        .collect::<BTreeSet<_>>();
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records WHERE collection='scout_instances' ORDER BY record_key",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut instances = BTreeMap::new();
    for row in rows {
        let (decision_id, payload) = row?;
        let instance: serde_json::Value = serde_json::from_str(&payload)?;
        let target = instance["strategy"]
            .as_str()
            .zip(instance["symbol"].as_str())
            .map(|(strategy, symbol)| (strategy.to_owned(), symbol.to_owned()));
        if target.is_some_and(|target| targets.contains(&target)) {
            instances.insert(decision_id, instance);
        }
    }
    Ok(instances)
}

fn persist_scout_instance_records(
    path: &std::path::Path,
    instances: &BTreeMap<String, serde_json::Value>,
    ids: &[String],
) -> anyhow::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut connection = rusqlite::Connection::open(path)?;
    let tx = connection.transaction()?;
    for id in ids {
        if let Some(instance) = instances.get(id) {
            tx.execute(
                "UPDATE scout_records SET payload=?1 WHERE collection='scout_instances' AND record_key=?2",
                rusqlite::params![serde_json::to_string(instance)?, id],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod live_thesis_failure_replay_tests {
    use super::*;

    fn instance(decision_id: &str, loss_activation: f64) -> serde_json::Value {
        serde_json::json!({
            "decision_id": decision_id,
            "strategy": "live-momentum",
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "scout_exit_scenario": "strategy",
            "scout_entry_price": 100.0,
            "scout_entry_bid": 100.0,
            "scout_entry_ask": 100.1,
            "scout_taker_fee_rate": 0.001,
            "stop_loss_percent": 0.5,
            "strategy_parameters": {
                "thesis_failure_loss_activation_percent": loss_activation,
                "thesis_failure_confirmation_samples": 2.0,
                "thesis_failure_minimum_signal_strength": 0.6
            }
        })
    }

    fn opposing_signal(timestamp_ms: u64, bid: f64) -> serde_json::Value {
        serde_json::json!({
            "strategy": "live-momentum",
            "symbol": "BTC-USDT",
            "direction": "bearish",
            "strength": 0.8,
            "timestamp": timestamp_ms,
            "book_updated_at_ms": timestamp_ms,
            "best_bid": bid,
            "best_ask": bid + 0.1,
            "scout_taker_fee_rate": 0.001
        })
    }

    #[test]
    fn records_candidate_specific_early_exit_returns_from_the_same_signal_path() {
        let mut state = PersistedState::default();
        state
            .scout_instances
            .insert("baseline".into(), instance("baseline", 0.2));
        state
            .scout_instances
            .insert("higher_threshold".into(), instance("higher_threshold", 0.7));
        let mut hard_stop = instance("hard_stop", 0.2);
        hard_stop["stop_loss_percent"] = serde_json::json!(0.4);
        state.scout_instances.insert("hard_stop".into(), hard_stop);

        let first = vec![opposing_signal(1_000, 99.85)];
        assert_eq!(
            record_live_thesis_failure_observations(&mut state.scout_instances, &first).len(),
            3
        );
        assert_eq!(
            state.scout_instances["baseline"]["scout_thesis_failure_confirmation_count"],
            1
        );
        assert_eq!(
            state.scout_instances["higher_threshold"]["scout_thesis_failure_confirmation_count"],
            0
        );

        let second = vec![opposing_signal(2_000, 99.85)];
        assert_eq!(
            record_live_thesis_failure_observations(&mut state.scout_instances, &second).len(),
            2
        );
        assert!(
            state.scout_instances["baseline"]["scout_thesis_failure_exit_net_return_percent"]
                .is_number()
        );
        assert!(state.scout_instances["higher_threshold"]
            ["scout_thesis_failure_exit_net_return_percent"]
            .is_null());
        assert!(
            state.scout_instances["hard_stop"]["scout_thesis_failure_exit_net_return_percent"]
                .is_null()
        );
        assert_eq!(
            state.scout_instances["hard_stop"]["scout_thesis_failure_stop_timestamp_ms"],
            1_000
        );
        assert_eq!(
            state.scout_instances["baseline"]["scout_thesis_failure_exit_timestamp_ms"],
            2_000
        );
    }
}

async fn cached_learning_profile_snapshot(service: &ServiceState) -> serde_json::Value {
    // These are the last validated persisted profiles, not a freshness cache.
    // Learning outages must not silently reset Scout policy after a TTL.
    let cache = service.live_profile_snapshot_cache.lock().await;
    merge_cached_learning_profile_snapshots(cache.values())
}

fn merge_cached_learning_profile_snapshots<'a>(
    snapshots: impl IntoIterator<Item = &'a serde_json::Value>,
) -> serde_json::Value {
    let mut profiles = BTreeMap::<String, serde_json::Value>::new();
    let mut variants = BTreeMap::<String, serde_json::Value>::new();
    let mut walk_forward_evidence = BTreeMap::<String, serde_json::Value>::new();
    let mut structure_policies = BTreeMap::<String, serde_json::Value>::new();
    let mut structure_policy_assessments = BTreeMap::<String, serde_json::Value>::new();
    let mut structure_policy_assessments_truncated = false;
    for snapshot in snapshots {
        for profile in snapshot["profiles"].as_array().into_iter().flatten() {
            let key = format!(
                "{}:{}:{}",
                profile["symbol"].as_str().unwrap_or_default(),
                profile["strategy"].as_str().unwrap_or_default(),
                profile["profile_id"].as_str().unwrap_or_default()
            );
            profiles.insert(key, profile.clone());
        }
        for variant in snapshot["scout_parameter_variants"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let key = serde_json::to_string(variant).unwrap_or_default();
            variants.insert(key, variant.clone());
        }
        for (key, evidence) in snapshot["walk_forward_evidence"]
            .as_object()
            .into_iter()
            .flatten()
        {
            walk_forward_evidence.insert(key.clone(), evidence.clone());
        }
        for policy in snapshot["structure_policies"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let key = format!(
                "{}|{}|{}",
                policy["profile_id"].as_str().unwrap_or_default(),
                policy["policy_id"].as_str().unwrap_or_default(),
                policy["policy_version"].as_u64().unwrap_or_default(),
            );
            structure_policies.insert(key, policy.clone());
        }
        for assessment in snapshot["structure_policy_assessments"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let key = serde_json::to_string(&serde_json::json!([
                assessment["profile_id"],
                assessment["profile_version"],
                assessment["symbol"],
                assessment["strategy"],
                assessment["identity"],
                assessment["action_sha256"],
            ]))
            .unwrap_or_default();
            structure_policy_assessments.insert(key, assessment.clone());
        }
        structure_policy_assessments_truncated |=
            snapshot["structure_policy_assessments_truncated"] == true;
    }
    serde_json::json!({
        "profiles": profiles.into_values().collect::<Vec<_>>(),
        "scout_parameter_variants": variants.into_values().collect::<Vec<_>>(),
        "walk_forward_evidence": walk_forward_evidence,
        "structure_policies": structure_policies.into_values().collect::<Vec<_>>(),
        "structure_policy_assessments": structure_policy_assessments.into_values().collect::<Vec<_>>(),
        "structure_policy_assessments_truncated": structure_policy_assessments_truncated,
    })
}

fn structure_policy_snapshot_for_symbol(
    snapshot: &serde_json::Value,
    symbol: &str,
) -> serde_json::Value {
    let structure_policies = snapshot["structure_policies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|policy| policy["symbol"].as_str() == Some(symbol))
        .cloned()
        .collect::<Vec<_>>();
    let structure_policy_assessments = snapshot["structure_policy_assessments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|assessment| assessment["symbol"].as_str() == Some(symbol))
        .cloned()
        .collect::<Vec<_>>();
    serde_json::json!({
        "structure_policies": structure_policies,
        "structure_policy_assessments": structure_policy_assessments,
        "structure_policy_assessments_truncated": snapshot["structure_policy_assessments_truncated"] == true,
    })
}

#[cfg(test)]
mod learning_structure_policy_snapshot_tests {
    use super::{merge_cached_learning_profile_snapshots, structure_policy_snapshot_for_symbol};
    use serde_json::json;

    #[test]
    fn scopes_structure_policy_and_assessment_to_exact_symbol() {
        let snapshot = json!({
            "structure_policies":[
                {"symbol":"BTC-USDT","policy_id":"btc","policy_version":2},
                {"symbol":"ETH-USDT","policy_id":"eth","policy_version":1}
            ],
            "structure_policy_assessments":[
                {"symbol":"BTC-USDT","evidence_run_id":"btc-run"},
                {"symbol":"ETH-USDT","evidence_run_id":"eth-run"}
            ],
            "structure_policy_assessments_truncated":false
        });
        let scoped = structure_policy_snapshot_for_symbol(&snapshot, "BTC-USDT");
        assert_eq!(scoped["structure_policies"].as_array().unwrap().len(), 1);
        assert_eq!(scoped["structure_policies"][0]["policy_id"], "btc");
        assert_eq!(
            scoped["structure_policy_assessments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            scoped["structure_policy_assessments"][0]["evidence_run_id"],
            "btc-run"
        );
    }

    #[test]
    fn cached_strategy_symbols_retain_policy_publication_and_assessments() {
        let btc = json!({
            "structure_policies":[{"symbol":"BTC-USDT","profile_id":"p1","policy_id":"btc","policy_version":2}],
            "structure_policy_assessments":[{"symbol":"BTC-USDT","profile_id":"p1","evidence_run_id":"btc-run"}],
            "structure_policy_assessments_truncated":false
        });
        let eth = json!({
            "structure_policies":[{"symbol":"ETH-USDT","profile_id":"p2","policy_id":"eth","policy_version":1}],
            "structure_policy_assessments":[{"symbol":"ETH-USDT","profile_id":"p2","evidence_run_id":"eth-run"}],
            "structure_policy_assessments_truncated":true
        });
        let merged = merge_cached_learning_profile_snapshots([&btc, &eth]);
        assert_eq!(merged["structure_policies"].as_array().unwrap().len(), 2);
        assert_eq!(
            merged["structure_policy_assessments"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(merged["structure_policy_assessments_truncated"], true);
    }
}

async fn receive_live_scout_inputs(
    State(service): State<ServiceState>,
    Json(request): Json<LiveScoutSignalsRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    if request.signals.len() > 2_000 {
        return Err((
            StatusCode::BAD_REQUEST,
            "too many live Scout signals".into(),
        ));
    }
    let configuration = service.scout.data.lock().await.scout_configuration.clone();
    if configuration.strategies.is_empty() || request.signals.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let now_ms = scout_now_ms();
    let mut signals = request
        .signals
        .into_iter()
        .filter(|signal| {
            signal
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .is_some_and(is_liquid_scout_symbol)
        })
        .filter(|signal| {
            let updated = signal
                .get("book_updated_at_ms")
                .and_then(serde_json::Value::as_u64);
            let bid = signal.get("best_bid").and_then(serde_json::Value::as_f64);
            let ask = signal.get("best_ask").and_then(serde_json::Value::as_f64);
            let price = signal.get("price").and_then(serde_json::Value::as_f64);
            updated.is_some_and(|updated| now_ms.saturating_sub(updated) <= 5_000)
                && bid.zip(ask).is_some_and(|(bid, ask)| {
                    bid.is_finite() && ask.is_finite() && bid > 0.0 && ask >= bid
                })
                && price.is_some_and(|price| price.is_finite() && price > 0.0)
        })
        .collect::<Vec<_>>();
    if signals.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    for signal in &mut signals {
        attach_live_scout_market_regime(signal);
    }
    update_scout_observation_strategy_state(&service, &signals).await?;
    let symbols = signals
        .iter()
        .filter_map(|signal| {
            signal
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect::<BTreeSet<_>>();
    // Learning profile state is delivered asynchronously over the Scout
    // update stream and cached by `cache_learning_snapshot`. A cache miss is
    // deliberately represented by an empty local snapshot rather than a
    // synchronous Learning request: Scout evaluation must remain available
    // while Learning is stopped, restarting, or processing a backlog.
    let snapshot = cached_learning_profile_snapshot(&service).await;
    let structure_policies = snapshot["structure_policies"]
        .as_array()
        .map(|_| {
            serde_json::from_value::<Vec<strategies::LearnedStructurePolicy>>(
                snapshot["structure_policies"].clone(),
            )
        })
        .transpose()
        .map_err(|error| {
            (
                StatusCode::BAD_GATEWAY,
                format!("invalid Learning structure policy snapshot: {error}"),
            )
        })?
        .unwrap_or_default();
    let mut profiles = Vec::new();
    for profile in snapshot
        .get("profiles")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(symbol), Some(strategy)) = (
            profile.get("symbol").and_then(serde_json::Value::as_str),
            profile.get("strategy").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        if !symbols.contains(symbol)
            || !configuration
                .strategies
                .iter()
                .any(|selected| selected == strategy)
        {
            continue;
        }
        let parameters = profile
            .get("parameters")
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
            .unwrap_or_default();
        let (Some(profile_id), Some(profile_version)) = (
            profile
                .get("profile_id")
                .and_then(serde_json::Value::as_str),
            profile.get("version").and_then(serde_json::Value::as_u64),
        ) else {
            // Do not generate learning-attributed Scouts from a profile
            // snapshot whose exact version cannot be recovered later.
            continue;
        };
        profiles.push(LiveScoutProfile {
            symbol: symbol.to_owned(),
            strategy: strategy.to_owned(),
            parameters,
            profile_id: Some(profile_id.to_owned()),
            profile_version: Some(profile_version),
            market_regime: None,
        });
    }
    if profiles.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let day = now_ms / 86_400_000;
    let mut expanded_profiles = Vec::new();
    let mut arm_metadata = BTreeMap::<String, (LiveScoutProfile, Option<ParameterVariant>)>::new();
    let mut selected_variants_by_profile = BTreeMap::<String, Vec<ParameterVariant>>::new();
    for mut baseline in profiles {
        baseline.market_regime = signals
            .iter()
            .filter(|signal| signal["symbol"].as_str() == Some(baseline.symbol.as_str()))
            .max_by_key(|signal| {
                signal["book_updated_at_ms"]
                    .as_u64()
                    .or_else(|| signal["timestamp"].as_u64())
                    .unwrap_or_default()
            })
            .and_then(live_scout_evidence_regime)
            .map(str::to_owned);
        let Some(strategy_kind) = strategies::Strategy::from_name(&baseline.strategy) else {
            continue;
        };
        let specs = strategies::scout_parameter_specs(strategy_kind);
        let variants = ranked_parameter_variants_for_case(
            &snapshot,
            &baseline.symbol,
            &baseline.strategy,
            &baseline.parameters,
            &specs,
            day,
            baseline.market_regime.as_deref(),
        );
        let baseline_key = live_profile_arm_key(&baseline);
        selected_variants_by_profile.insert(baseline_key.clone(), variants.clone());
        arm_metadata.insert(baseline_key, (baseline.clone(), None));
        expanded_profiles.push(baseline.clone());
        for variant in variants {
            let mut arm = baseline.clone();
            arm.parameters.extend(
                variant
                    .changes
                    .iter()
                    .map(|(key, value)| (key.clone(), *value)),
            );
            arm_metadata.insert(
                live_profile_arm_key(&arm),
                (baseline.clone(), Some(variant)),
            );
            expanded_profiles.push(arm);
        }
    }
    let mut generated = Vec::new();
    for profile_batch in expanded_profiles.chunks(100) {
        generated.extend(
            generate_live_candidates(Json(LiveScoutCandidatesRequest {
                signals: signals.clone(),
                profiles: profile_batch.to_vec(),
                structure_policies: structure_policies.clone(),
            }))
            .await?
            .0,
        );
    }
    for signal in &mut generated {
        let (Some(strategy), Some(symbol)) = (
            signal.get("strategy").and_then(serde_json::Value::as_str),
            signal.get("symbol").and_then(serde_json::Value::as_str),
        ) else {
            continue;
        };
        let Some(parameters) = signal
            .get("strategy_decision")
            .and_then(|decision| decision.get("strategy_parameters"))
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
        else {
            continue;
        };
        let arm_key = live_profile_arm_key(&LiveScoutProfile {
            strategy: strategy.to_owned(),
            symbol: symbol.to_owned(),
            parameters,
            profile_id: None,
            profile_version: None,
            market_regime: signal
                .get("market_regime")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        });
        if let Some((source_profile, _)) = arm_metadata.get(&arm_key) {
            signal["source_learning_profile_id"] = serde_json::json!(source_profile.profile_id);
            signal["source_learning_profile_version"] =
                serde_json::json!(source_profile.profile_version);
        }
    }
    let thesis_signal_candidates = generated
        .iter()
        .filter_map(|signal| {
            let strategy = signal.get("strategy")?.as_str()?;
            let symbol = signal.get("symbol")?.as_str()?;
            let parameters = signal
                .get("strategy_decision")?
                .get("strategy_parameters")?
                .clone();
            let parameters = serde_json::from_value::<BTreeMap<String, f64>>(parameters).ok()?;
            let arm_key = live_profile_arm_key(&LiveScoutProfile {
                strategy: strategy.to_owned(),
                symbol: symbol.to_owned(),
                parameters,
                profile_id: None,
                profile_version: None,
                market_regime: signal
                    .get("market_regime")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            });
            arm_metadata
                .get(&arm_key)
                .is_some_and(|(_, variant)| variant.is_none())
                .then(|| signal.clone())
        })
        .collect::<Vec<_>>();
    {
        let mut state = service.scout.data.lock().await;
        let mut candidate_instances =
            load_scout_instances_for_signals(&service.scout.path, &thesis_signal_candidates)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        let changed_instances = record_live_thesis_failure_observations(
            &mut candidate_instances,
            &thesis_signal_candidates,
        );
        persist_scout_instance_records(
            &service.scout.path,
            &candidate_instances,
            &changed_instances,
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        for decision_id in changed_instances {
            if let Some(instance) = candidate_instances.get(&decision_id) {
                cache_scout_instance(&mut state, &decision_id, instance.clone());
            }
        }
    }
    let mut batches = BTreeMap::<String, LiveScoutProbeBatch>::new();
    let mut unpaired = Vec::new();
    for signal in generated {
        let (Some(strategy), Some(symbol), Some(direction)) = (
            signal
                .get("strategy")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            signal
                .get("symbol")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            signal
                .get("direction")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        ) else {
            continue;
        };
        let parameters = signal
            .get("strategy_decision")
            .and_then(|decision| decision.get("strategy_parameters"))
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
            .unwrap_or_default();
        let arm_key = live_profile_arm_key(&LiveScoutProfile {
            symbol: symbol.clone(),
            strategy: strategy.clone(),
            parameters: parameters.clone(),
            profile_id: None,
            profile_version: None,
            market_regime: signal
                .get("market_regime")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
        });
        let Some((baseline, variant)) = arm_metadata.get(&arm_key).cloned() else {
            continue;
        };
        let signal_timestamp_ms = signal
            .get("book_updated_at_ms")
            .and_then(serde_json::Value::as_u64)
            .or_else(|| signal.get("timestamp").and_then(serde_json::Value::as_u64))
            .unwrap_or(now_ms);
        let market_state_key = live_scout_market_state_key(&signal);
        let mut batch_key = format!(
            "{}|{}|{}|{}|{}|{}",
            strategy,
            symbol,
            direction,
            market_state_key,
            signal_timestamp_ms,
            serde_json::to_string(&baseline.parameters).unwrap_or_default()
        );
        let source_opportunity_key = live_scout_source_opportunity_key(&signal);
        if !source_opportunity_key.is_empty() {
            batch_key.push_str("|source-opportunity:");
            batch_key.push_str(&source_opportunity_key);
        }
        if variant.is_none()
            && ranked_parameter_variants_for_case(
                &snapshot,
                &baseline.symbol,
                &baseline.strategy,
                &baseline.parameters,
                &strategies::scout_parameter_specs(
                    strategies::Strategy::from_name(&baseline.strategy).unwrap(),
                ),
                day,
                baseline.market_regime.as_deref(),
            )
            .is_empty()
        {
            unpaired.push((signal, baseline));
            continue;
        }
        let baseline_profile_key = live_profile_arm_key(&baseline);
        let batch = batches
            .entry(batch_key)
            .or_insert_with(|| LiveScoutProbeBatch {
                strategy: strategy.clone(),
                symbol: symbol.clone(),
                direction: direction.clone(),
                signal_timestamp_ms,
                baseline_profile_key,
                baseline_parameters: baseline.parameters.clone(),
                baseline_signal: None,
                variants: BTreeMap::new(),
            });
        if let Some(variant) = variant {
            batch.variants.insert(
                (variant.key.clone(), format!("{:.8}", variant.value)),
                (signal, variant),
            );
        } else {
            batch.baseline_signal = Some(signal);
        }
    }
    let mut candidates = Vec::new();
    let mut ordered_batches = batches.into_iter().collect::<Vec<_>>();
    ordered_batches
        .sort_by(|(_, left), (_, right)| right.signal_timestamp_ms.cmp(&left.signal_timestamp_ms));
    let mut selected_live_profiles = BTreeMap::<String, usize>::new();
    for (batch_key, mut batch) in ordered_batches {
        let market_state_key = batch
            .baseline_signal
            .as_ref()
            .or_else(|| batch.variants.values().next().map(|(signal, _)| signal))
            .map(live_scout_market_state_key)
            .unwrap_or_else(|| "unknown".to_owned());
        let source_opportunity_key = batch
            .baseline_signal
            .as_ref()
            .or_else(|| batch.variants.values().next().map(|(signal, _)| signal))
            .map(live_scout_source_opportunity_key)
            .unwrap_or_default();
        let symbol_direction_key = live_scout_profile_capacity_key(
            &batch.strategy,
            &batch.symbol,
            &batch.direction,
            &market_state_key,
            &source_opportunity_key,
        );
        let selected_count = selected_live_profiles
            .entry(symbol_direction_key)
            .or_default();
        if *selected_count >= MAX_LIVE_PROFILES_PER_SYMBOL_DIRECTION {
            continue;
        }
        *selected_count += 1;
        let selected_variants = selected_variants_by_profile
            .get(&batch.baseline_profile_key)
            .cloned()
            .unwrap_or_default();
        if selected_variants.is_empty() {
            if let Some(baseline_signal) = batch.baseline_signal.take() {
                let market_regime = baseline_signal
                    .get("market_regime")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let (profile_id, profile_version) = arm_metadata
                    .get(&batch.baseline_profile_key)
                    .map(|(profile, _)| (profile.profile_id.clone(), profile.profile_version))
                    .unwrap_or_default();
                unpaired.push((
                    baseline_signal,
                    LiveScoutProfile {
                        symbol: batch.symbol,
                        strategy: batch.strategy,
                        parameters: batch.baseline_parameters,
                        profile_id,
                        profile_version,
                        market_regime,
                    },
                ));
            }
            continue;
        }
        let Some(mut baseline_signal) = batch.baseline_signal.take().or_else(|| {
            batch
                .variants
                .values()
                .next()
                .map(|(signal, _)| signal.clone())
        }) else {
            continue;
        };
        let market_state_key = live_scout_market_state_key(&baseline_signal);
        let baseline_profile_id =
            strategies::profile_id(&batch.symbol, &batch.strategy, &batch.baseline_parameters);
        let market_regime = live_scout_evidence_regime(&baseline_signal);
        let sample_cooldown_ms = live_scout_case_cooldown_ms(
            &snapshot,
            &batch.symbol,
            &batch.strategy,
            &batch.baseline_parameters,
            market_regime,
            now_ms,
        );
        let learning_context = live_scout_learning_context(
            &batch.strategy,
            &batch.symbol,
            &batch.direction,
            &market_state_key,
            &baseline_profile_id,
            "scenario",
        );
        let trade_learning_context = live_scout_learning_context(
            &batch.strategy,
            &batch.symbol,
            &batch.direction,
            &market_state_key,
            &baseline_profile_id,
            "trade",
        );
        let cooldown_key = format!(
            "live-parameter|{}|{}|{}|{}|{}",
            batch.strategy, batch.symbol, batch.direction, market_state_key, baseline_profile_id
        );
        let baseline_eligible = live_strategy_enters(
            &batch.strategy,
            baseline_signal.clone(),
            &batch.direction,
            batch.baseline_parameters.clone(),
        );
        let mut evaluated_variants = Vec::new();
        for variant in selected_variants {
            let mut parameters = batch.baseline_parameters.clone();
            parameters.extend(
                variant
                    .changes
                    .iter()
                    .map(|(key, value)| (key.clone(), *value)),
            );
            let eligible = live_strategy_enters(
                &batch.strategy,
                baseline_signal.clone(),
                &batch.direction,
                parameters.clone(),
            );
            let mut variant_signal = baseline_signal.clone();
            if let Some(decision) = variant_signal.get_mut("strategy_decision") {
                decision["strategy_parameters"] =
                    serde_json::to_value(&parameters).unwrap_or_default();
                decision["scout_parameter_key"] = serde_json::json!(variant.key);
                decision["scout_parameter_value"] = serde_json::json!(variant.value);
                decision["scout_parameter_profile_symbol"] = serde_json::json!(batch.symbol);
            }
            evaluated_variants.push((variant_signal, variant, parameters, eligible));
        }
        if !paired_probe_has_entering_side(
            baseline_eligible,
            evaluated_variants
                .iter()
                .any(|(_, _, _, eligible)| *eligible),
        ) {
            continue;
        }
        let strategy_kind = strategies::Strategy::from_name(&batch.strategy).unwrap();
        let specs = strategies::scout_parameter_specs(strategy_kind);
        let batch_id = probe_id(&batch_key);
        let comparison_ids = evaluated_variants
            .iter()
            .map(|(_, variant, _, _)| {
                format!(
                    "scout-pair:{}",
                    probe_id(&format!("{batch_id}|{}|{:.8}", variant.key, variant.value))
                )
            })
            .collect::<Vec<_>>();
        let sample_group_id = format!("live-parameter-batch:{batch_id}");
        let base_stop = batch
            .baseline_parameters
            .get("stop_loss_percent")
            .copied()
            .unwrap_or(configuration.stop_loss_percent);
        let base_target = batch
            .baseline_parameters
            .get("take_profit_percent")
            .copied()
            .unwrap_or(configuration.take_profit_percent);
        let maximum_scout_duration_ms = service
            .live_scout_maximum_duration_ms
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(&batch.strategy)
            .copied()
            .unwrap_or(LIVE_SCOUT_DEFAULT_HOLD_MS.saturating_mul(2));
        let entry_price = baseline_signal
            .get("price")
            .cloned()
            .or_else(|| baseline_signal.get("observed_close").cloned())
            .or_else(|| {
                baseline_signal
                    .get("strategy_decision")
                    .and_then(|decision| decision.get("observed_close"))
                    .cloned()
            })
            .unwrap_or(serde_json::Value::Null);
        if let Some(decision) = baseline_signal.get_mut("strategy_decision") {
            decision["strategy_parameters"] =
                serde_json::to_value(&batch.baseline_parameters).unwrap_or_default();
        }
        baseline_signal["decision_id"] = serde_json::json!(format!("{sample_group_id}|baseline"));
        baseline_signal["trade_id"] = baseline_signal["decision_id"].clone();
        baseline_signal["timestamp"] = serde_json::json!(now_ms);
        baseline_signal["signal_timestamp"] = serde_json::json!(batch.signal_timestamp_ms);
        baseline_signal["stage"] = serde_json::json!("decision");
        baseline_signal["status"] = serde_json::json!("scouted");
        baseline_signal["scout"] = serde_json::json!(true);
        baseline_signal["scout_notional_usd"] =
            serde_json::json!(configuration.max_sample_notional);
        baseline_signal["scout_entry_price"] = entry_price.clone();
        baseline_signal["scout_entry_bid"] = baseline_signal
            .get("best_bid")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        baseline_signal["scout_entry_ask"] = baseline_signal
            .get("best_ask")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        baseline_signal["scout_learning_context"] = serde_json::json!(trade_learning_context);
        baseline_signal["scout_sample_group_id"] = serde_json::json!(sample_group_id);
        baseline_signal["scout_maximum_duration_ms"] = serde_json::json!(maximum_scout_duration_ms);
        baseline_signal["scout_cooldown_key"] = serde_json::json!(cooldown_key);
        baseline_signal["strategy_parameters"] =
            serde_json::to_value(&batch.baseline_parameters).unwrap_or_default();
        baseline_signal["strategy_parameter_specs"] =
            serde_json::to_value(&specs).unwrap_or_default();
        baseline_signal["stop_loss_percent"] = serde_json::json!(base_stop);
        baseline_signal["take_profit_percent"] = serde_json::json!(base_target);
        baseline_signal["scout_comparison_role"] = serde_json::json!("baseline");
        baseline_signal["scout_comparison_ids"] = serde_json::json!(comparison_ids);
        baseline_signal["scout_comparison_parameter_profile_symbol"] =
            serde_json::json!(batch.symbol);
        let mut templates =
            Vec::with_capacity(evaluated_variants.len() + usize::from(baseline_eligible));
        if baseline_eligible {
            baseline_signal["scout_comparison_role"] = serde_json::json!("baseline");
            baseline_signal["scout_comparison_ids"] = serde_json::json!(comparison_ids);
            baseline_signal["scout_comparison_parameter_profile_symbol"] =
                serde_json::json!(batch.symbol);
            let zero_sides = evaluated_variants.iter().filter_map(|(_, variant, _, eligible)| {
                (!eligible).then(|| serde_json::json!({
                    "comparison_id": format!("scout-pair:{}", probe_id(&format!("{batch_id}|{}|{:.8}", variant.key, variant.value))),
                    "parameter_key": variant.key,
                    "parameter_value": variant.value,
                    "profile_symbol": batch.symbol,
                }))
            }).collect::<Vec<_>>();
            baseline_signal["scout_comparison_zero_sides"] = serde_json::json!(zero_sides);
            baseline_signal.as_object_mut().map(|audit| {
                audit.remove("scout_parameter_key");
                audit.remove("scout_parameter_value");
                audit.remove("scout_parameter_profile_symbol");
            });
            templates.push(ScoutAuditTemplate {
                base_audit: baseline_signal.clone(),
                notional_usd: configuration.max_sample_notional,
                learning_context: learning_context.clone(),
                stop_loss_percent: base_stop,
                take_profit_percent: base_target,
                level_percent: 0.0,
                strategy_only: true,
                parameter_entry_eligible: Some(true),
                parameter_specs: specs.clone(),
            });
        }
        for (mut variant_signal, variant, variant_parameters, eligible) in evaluated_variants {
            if !eligible {
                continue;
            }
            let comparison_id = format!(
                "scout-pair:{}",
                probe_id(&format!("{batch_id}|{}|{:.8}", variant.key, variant.value))
            );
            let stop = variant_parameters
                .get("stop_loss_percent")
                .copied()
                .unwrap_or(configuration.stop_loss_percent);
            let target = variant_parameters
                .get("take_profit_percent")
                .copied()
                .unwrap_or(configuration.take_profit_percent);
            variant_signal["decision_id"] = serde_json::json!(format!(
                "{sample_group_id}|variant:{}:{:.8}",
                variant.key, variant.value
            ));
            variant_signal["trade_id"] = variant_signal["decision_id"].clone();
            variant_signal["timestamp"] = serde_json::json!(now_ms);
            variant_signal["signal_timestamp"] = serde_json::json!(batch.signal_timestamp_ms);
            variant_signal["stage"] = serde_json::json!("decision");
            variant_signal["status"] = serde_json::json!("scouted");
            variant_signal["scout"] = serde_json::json!(true);
            variant_signal["scout_notional_usd"] =
                serde_json::json!(configuration.max_sample_notional);
            variant_signal["scout_entry_price"] = entry_price.clone();
            variant_signal["scout_entry_bid"] = variant_signal
                .get("best_bid")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            variant_signal["scout_entry_ask"] = variant_signal
                .get("best_ask")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            variant_signal["scout_learning_context"] = serde_json::json!(trade_learning_context);
            variant_signal["scout_sample_group_id"] = serde_json::json!(sample_group_id);
            variant_signal["scout_maximum_duration_ms"] =
                serde_json::json!(maximum_scout_duration_ms);
            variant_signal["scout_cooldown_key"] = serde_json::json!(cooldown_key);
            variant_signal["strategy_parameters"] =
                serde_json::to_value(&variant_parameters).unwrap_or_default();
            variant_signal["strategy_parameter_specs"] =
                serde_json::to_value(&specs).unwrap_or_default();
            variant_signal["stop_loss_percent"] = serde_json::json!(stop);
            variant_signal["take_profit_percent"] = serde_json::json!(target);
            variant_signal["scout_parameter_key"] = serde_json::json!(variant.key);
            variant_signal["scout_parameter_value"] = serde_json::json!(variant.value);
            variant_signal["scout_parameter_profile_symbol"] = serde_json::json!(batch.symbol);
            if let Some(decision) = variant_signal.get_mut("strategy_decision") {
                decision["scout_parameter_probe"] = serde_json::json!(true);
                decision["scout_parameter_key"] = serde_json::json!(variant.key);
                decision["scout_parameter_value"] = serde_json::json!(variant.value);
                decision["scout_parameter_profile_symbol"] = serde_json::json!(batch.symbol);
            }
            variant_signal["scout_comparison_role"] = serde_json::json!("variant");
            variant_signal["scout_comparison_id"] = serde_json::json!(comparison_id);
            variant_signal["scout_comparison_parameter_key"] = serde_json::json!(variant.key);
            variant_signal["scout_comparison_parameter_value"] = serde_json::json!(variant.value);
            variant_signal["scout_comparison_parameter_profile_symbol"] =
                serde_json::json!(batch.symbol);
            if !baseline_eligible {
                variant_signal["scout_comparison_zero_role"] = serde_json::json!("baseline");
            }
            templates.push(ScoutAuditTemplate {
                base_audit: variant_signal,
                notional_usd: configuration.max_sample_notional,
                learning_context: learning_context.clone(),
                stop_loss_percent: stop,
                take_profit_percent: target,
                level_percent: 0.0,
                strategy_only: true,
                parameter_entry_eligible: Some(true),
                parameter_specs: specs.clone(),
            });
        }
        candidates.push(ScoutPlanCandidate {
            generate_group_id: false,
            sample_group_id,
            cooldown_key,
            profile_key: format!(
                "{}|{}|{}|{}",
                batch.strategy, batch.symbol, batch.direction, market_state_key
            ),
            eligible: true,
            parameter_variant: true,
            cooldown_ms: sample_cooldown_ms,
            audit_plans: Vec::new(),
            audit_templates: templates,
            sample_payload: None,
            daily_policy: None,
            live_policy: None,
        });
    }
    for (index, (mut signal, profile)) in unpaired.into_iter().enumerate() {
        let strategy = profile.strategy;
        let symbol = profile.symbol;
        let direction = signal
            .get("direction")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("bullish")
            .to_owned();
        let parameters = profile.parameters;
        let market_state_key = live_scout_market_state_key(&signal);
        let market_regime = live_scout_evidence_regime(&signal);
        let profile_id = strategies::profile_id(&symbol, &strategy, &parameters);
        let sample_cooldown_ms = live_scout_case_cooldown_ms(
            &snapshot,
            &symbol,
            &strategy,
            &parameters,
            market_regime,
            now_ms,
        );
        let trade_learning_context = live_scout_learning_context(
            &strategy,
            &symbol,
            &direction,
            &market_state_key,
            &profile_id,
            "trade",
        );
        let scenario_learning_context = live_scout_learning_context(
            &strategy,
            &symbol,
            &direction,
            &market_state_key,
            &profile_id,
            "scenario",
        );
        let maximum_scout_duration_ms = service
            .live_scout_maximum_duration_ms
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(&strategy)
            .copied()
            .unwrap_or(LIVE_SCOUT_DEFAULT_HOLD_MS.saturating_mul(2));
        let stop = parameters
            .get("stop_loss_percent")
            .copied()
            .unwrap_or(configuration.stop_loss_percent);
        let target = parameters
            .get("take_profit_percent")
            .copied()
            .unwrap_or(configuration.take_profit_percent);
        let decision_id = format!(
            "live-scout:{}:{}:{}:{}",
            strategy,
            symbol,
            direction,
            now_ms.saturating_add(index as u64)
        );
        signal["decision_id"] = serde_json::json!(decision_id);
        signal["trade_id"] = signal["decision_id"].clone();
        signal["timestamp"] = serde_json::json!(now_ms);
        signal["stage"] = serde_json::json!("decision");
        signal["status"] = serde_json::json!("scouted");
        signal["scout"] = serde_json::json!(true);
        signal["scout_notional_usd"] = serde_json::json!(configuration.max_sample_notional);
        signal["scout_learning_context"] = serde_json::json!(trade_learning_context);
        signal["scout_entry_price"] = signal
            .get("price")
            .cloned()
            .or_else(|| signal.get("observed_close").cloned())
            .or_else(|| {
                signal
                    .get("strategy_decision")
                    .and_then(|decision| decision.get("observed_close"))
                    .cloned()
            })
            .unwrap_or(serde_json::Value::Null);
        signal["scout_entry_bid"] = signal
            .get("best_bid")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        signal["scout_entry_ask"] = signal
            .get("best_ask")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let group =
            format!("live-scout:{strategy}|{symbol}|{direction}|{market_state_key}|{profile_id}");
        signal["scout_sample_group_id"] = serde_json::json!(group);
        signal["scout_maximum_duration_ms"] = serde_json::json!(maximum_scout_duration_ms);
        signal["scout_cooldown_key"] = serde_json::json!(group);
        signal["scout_exit_scenario"] = serde_json::json!("strategy");
        signal["strategy_parameters"] = serde_json::to_value(&parameters).unwrap_or_default();
        let strategy_kind = strategies::Strategy::from_name(&strategy).unwrap();
        signal["strategy_parameter_specs"] =
            serde_json::to_value(strategies::scout_parameter_specs(strategy_kind))
                .unwrap_or_default();
        signal["stop_loss_percent"] = serde_json::json!(stop);
        signal["take_profit_percent"] = serde_json::json!(target);
        candidates.push(ScoutPlanCandidate {
            generate_group_id: false,
            sample_group_id: group.clone(),
            cooldown_key: group,
            profile_key: format!("{strategy}|{symbol}|{direction}|{market_state_key}"),
            eligible: true,
            parameter_variant: false,
            cooldown_ms: sample_cooldown_ms,
            audit_plans: vec![signal.clone()],
            audit_templates: vec![ScoutAuditTemplate {
                base_audit: signal,
                notional_usd: configuration.max_sample_notional,
                learning_context: scenario_learning_context,
                stop_loss_percent: stop,
                take_profit_percent: target,
                level_percent: 0.0,
                strategy_only: false,
                parameter_entry_eligible: None,
                parameter_specs: strategies::scout_parameter_specs(strategy_kind),
            }],
            sample_payload: None,
            daily_policy: None,
            live_policy: None,
        });
    }
    if candidates.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    // Reject the entire source batch before calling the planner. Never truncate
    // here: omitted source opportunities would otherwise disappear without a
    // durable disposition, while a larger ScoutPlan is rejected atomically.
    validate_live_scout_candidate_capacity(candidates.len())?;
    let request_id = format!(
        "live-inputs:{}",
        probe_id(&serde_json::to_string(&candidates).unwrap_or_default())
    );
    let plan = ScoutPlanRequest {
        request_id,
        now_ms,
        max_active_batches: configuration.max_active_samples,
        max_active_variants_per_profile: 6,
        legacy_cooldowns: BTreeMap::new(),
        legacy_comparisons: Vec::new(),
        candidates,
    };
    let _ = create_scout_plan(State(service), Json(plan)).await?;
    Ok(StatusCode::ACCEPTED)
}

/// The owning Scout worker consumes the same event-driven Insights strategy
/// updates as its live candidate path. Track only active/invalidation state in
/// the Scout DB; Insights does not receive lifecycle callbacks or take locks.
async fn update_scout_observation_strategy_state(
    service: &ServiceState,
    signals: &[serde_json::Value],
) -> Result<(), (StatusCode, String)> {
    let mut state = service.scout.data.lock().await;
    let enabled = state
        .scout_configuration
        .strategies
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    let ids = state.scout_market_observations.keys().cloned().collect::<Vec<_>>();
    let mut changed = Vec::new();
    for id in ids {
        let Some(observer) = state.scout_market_observations.get_mut(&id) else {
            continue;
        };
        let symbol = observer.registration["symbol"].as_str().unwrap_or_default();
        let strategy = observer.registration["strategy"].as_str().unwrap_or_default();
        let Some(signal) = signals.iter().find(|signal| {
            signal["symbol"].as_str() == Some(symbol)
        }) else {
            continue;
        };
        let signal_strategy = signal["strategy"].as_str().or_else(|| {
            (enabled.len() == 1).then(|| enabled.iter().next().map(String::as_str)).flatten()
        });
        let configured = enabled.contains(strategy);
        let strategy_matches = signal_strategy == Some(strategy);
        let parameter_matches = observer.registration["scout_parameter_key"]
            .as_str()
            .zip(observer.registration["scout_parameter_value"].as_f64())
            .is_none_or(|(key, expected)| {
                signal["strategy_decision"]["strategy_parameters"][key]
                    .as_f64()
                    .is_some_and(|actual| (actual - expected).abs() <= 1e-8)
            });
        if configured && strategy_matches && parameter_matches {
            if !observer.strategy_active_seen {
                observer.strategy_active_seen = true;
                changed.push(id);
            }
        } else if observer.strategy_active_seen && !observer.strategy_exit_requested {
            observer.strategy_exit_requested = true;
            changed.push(id);
        }
    }
    for id in changed {
        let section = format!("scout_market_observations@{id}");
        persist_scout_state(&service.scout.path, &state, &[&section])
            .map_err(|(_, error)| (StatusCode::INTERNAL_SERVER_ERROR, error))?;
    }
    Ok(())
}

#[cfg(test)]
mod live_scout_capacity_tests {
    use super::{MAX_SCOUT_PLAN_CANDIDATES, validate_live_scout_candidate_capacity};
    use axum::http::StatusCode;

    #[test]
    fn live_input_candidate_capacity_rejects_atomically_without_truncation() {
        assert!(validate_live_scout_candidate_capacity(MAX_SCOUT_PLAN_CANDIDATES).is_ok());

        let (status, detail) =
            validate_live_scout_candidate_capacity(MAX_SCOUT_PLAN_CANDIDATES + 1).unwrap_err();
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(detail.contains("513 candidate groups"));
        assert!(detail.contains("rejected without scheduling"));
        assert!(detail.contains("bounded source-opportunity batches"));
    }
}

#[cfg(test)]
fn auto_trader_live_profiles(
    response: &serde_json::Value,
    symbols: &BTreeSet<&str>,
    enabled_strategies: &[String],
) -> Vec<LiveScoutProfile> {
    response
        .get("strategy_profiles")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|profile| {
            let symbol = profile.get("symbol")?.as_str()?;
            let strategy = profile.get("strategy")?.as_str()?;
            if !symbols.contains(symbol)
                || !enabled_strategies.iter().any(|enabled| enabled == strategy)
                || !matches!(
                    strategy,
                    "live-momentum"
                        | "live-trade-flow"
                        | "live-order-book"
                        | "live-vwap-dislocation"
                        | "live-absorption-pressure"
                        | "live-range-mean-reversion"
                )
            {
                return None;
            }
            let parameters = profile
                .get("parameters")?
                .as_array()?
                .iter()
                .filter_map(|parameter| {
                    Some((
                        parameter.get("key")?.as_str()?.to_owned(),
                        parameter.get("value")?.as_f64()?,
                    ))
                })
                .collect::<BTreeMap<_, _>>();
            (!parameters.is_empty() && parameters.values().all(|value| value.is_finite())).then(
                || LiveScoutProfile {
                    symbol: symbol.to_owned(),
                    strategy: strategy.to_owned(),
                    parameters,
                    profile_id: profile
                        .get("profile_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    profile_version: profile.get("version").and_then(serde_json::Value::as_u64),
                    market_regime: None,
                },
            )
        })
        .collect()
}

async fn receive_dated_carry_scout_inputs(
    State(service): State<ServiceState>,
    Json(request): Json<DatedCarryScoutInputsRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    if request.request_id.is_empty()
        || request.request_id.len() > 240
        || request.candidates.len() > 2_000
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "invalid dated-carry Scout input batch".into(),
        ));
    }
    let configuration = service.scout.data.lock().await.scout_configuration.clone();
    if !configuration
        .strategies
        .iter()
        .any(|strategy| strategy == "dated-futures-carry")
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    let candidates = request
        .candidates
        .into_iter()
        .filter_map(|candidate| {
            serde_json::from_value::<strategies::DatedCarryEntryCandidate>(candidate).ok()
        })
        .filter(|candidate| dated_carry_profile_symbol(&candidate.spot_symbol).is_some())
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }

    let observation = ScoutLifecycleObserveRequest {
        request_id: format!("dated-carry-mark:{}", request.now_ms),
        now_ms: request.now_ms,
        candidates: candidates.clone(),
    };
    {
        let mut state = service.scout.data.lock().await;
        let (_, changed_records) =
            apply_scout_lifecycle_observation_with_changes(&mut state, &observation);
        if !changed_records.is_empty() {
            let mut changed_sections = vec!["outbox".to_owned()];
            changed_sections.extend(changed_records);
            let changed_sections = changed_sections
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            persist_scout_state(&service.scout.path, &state, &changed_sections)?;
        }
    }
    schedule_scout_outbox_flush(&service);

    // Use only snapshots already delivered through the Learning update
    // stream. Missing profile data must not turn a live dated-carry request
    // into a synchronous dependency on Learning.
    let snapshot = cached_learning_profile_snapshot(&service).await;
    let profiles = snapshot
        .get("profiles")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let day = request.now_ms / 86_400_000;
    let mut plans = Vec::new();
    for candidate in candidates.iter().filter(|candidate| {
        candidate.eligible && candidate.expiry_ms > request.now_ms.saturating_add(86_400_000)
    }) {
        let Some(profile_symbol) = dated_carry_profile_symbol(&candidate.spot_symbol) else {
            continue;
        };
        let Some(profile) = profiles.iter().find(|profile| {
            profile.get("symbol").and_then(serde_json::Value::as_str)
                == Some(profile_symbol.as_str())
                && profile.get("strategy").and_then(serde_json::Value::as_str)
                    == Some("dated-futures-carry")
        }) else {
            continue;
        };
        let baseline = profile
            .get("parameters")
            .cloned()
            .and_then(|value| serde_json::from_value::<BTreeMap<String, f64>>(value).ok())
            .unwrap_or_default();
        if baseline.is_empty() {
            continue;
        }
        let specs = strategies::scout_parameter_specs(strategies::Strategy::DatedCarry);
        let variants = ranked_parameter_variants(
            &snapshot,
            &profile_symbol,
            "dated-futures-carry",
            &baseline,
            &specs,
            day,
        );
        if variants.is_empty() {
            continue;
        }
        let baseline_minimum_days = baseline
            .get("carry_minimum_days_to_expiry")
            .copied()
            .unwrap_or(f64::NAN);
        let baseline_cost_gate = baseline
            .get("carry_cost_gate_percent")
            .copied()
            .unwrap_or(f64::NAN);
        let baseline_would_enter = strategies::dated_carry_entry_is_eligible(
            candidate,
            request.now_ms,
            request.now_ms,
            baseline_minimum_days,
            baseline_cost_gate,
        );
        let mut evaluated_variants = Vec::new();
        for variant in variants {
            let mut parameters = baseline.clone();
            parameters.extend(
                variant
                    .changes
                    .iter()
                    .map(|(key, value)| (key.clone(), *value)),
            );
            let minimum_days = parameters
                .get("carry_minimum_days_to_expiry")
                .copied()
                .unwrap_or(f64::NAN);
            let cost_gate = parameters
                .get("carry_cost_gate_percent")
                .copied()
                .unwrap_or(f64::NAN);
            let would_enter = strategies::dated_carry_entry_is_eligible(
                candidate,
                request.now_ms,
                request.now_ms,
                minimum_days,
                cost_gate,
            );
            if baseline_would_enter || would_enter {
                evaluated_variants.push((variant, parameters, would_enter));
            }
        }
        if evaluated_variants.is_empty() {
            continue;
        }
        let batch_id = probe_id(&format!(
            "dated-carry|{}|{}|{day}|{}",
            profile_symbol,
            candidate.future_symbol,
            serde_json::to_string(&baseline).unwrap_or_default(),
        ));
        let baseline_sample_id = format!("dated-carry-batch:{batch_id}|baseline");
        let comparison_ids = evaluated_variants
            .iter()
            .map(|(variant, _, _)| {
                format!(
                    "scout-pair:{}",
                    probe_id(&format!("{batch_id}|{}|{:.8}", variant.key, variant.value))
                )
            })
            .collect::<Vec<_>>();
        plans.push(ScoutPlanCandidate {
            generate_group_id: false,
            sample_group_id: baseline_sample_id.clone(),
            cooldown_key: format!(
                "dated-carry-base|{profile_symbol}|{}|{day}",
                candidate.future_symbol
            ),
            profile_key: format!("{profile_symbol}:dated-futures-carry"),
            eligible: true,
            parameter_variant: false,
            cooldown_ms: 86_400_000,
            audit_plans: Vec::new(),
            audit_templates: Vec::new(),
            sample_payload: Some(ScoutSamplePayload::DatedCarryProbe(DatedCarryProbe {
                sample_id: baseline_sample_id,
                parameter_key: String::new(),
                parameter_value: 0.0,
                comparison_role: Some("baseline".into()),
                comparison_id: None,
                comparison_ids,
                opened_at_ms: request.now_ms,
                candidate: candidate.clone(),
                strategy: "dated-futures-carry".into(),
                profile_symbol: profile_symbol.clone(),
                parameters: baseline.clone(),
                tested_parameters: BTreeMap::new(),
                parameter_specs: specs.clone(),
                would_enter: baseline_would_enter,
            })),
            daily_policy: None,
            live_policy: None,
        });
        for (variant, parameters, would_enter) in evaluated_variants {
            let comparison_id = format!(
                "scout-pair:{}",
                probe_id(&format!("{batch_id}|{}|{:.8}", variant.key, variant.value))
            );
            let sample_id = format!(
                "dated-carry-batch:{batch_id}|variant:{}:{:.8}",
                variant.key, variant.value
            );
            plans.push(ScoutPlanCandidate {
                generate_group_id: false,
                sample_group_id: sample_id.clone(),
                cooldown_key: format!(
                    "dated-carry-variant|{profile_symbol}|{}|{}|{:.8}",
                    candidate.future_symbol, variant.key, variant.value
                ),
                profile_key: format!("{profile_symbol}:dated-futures-carry"),
                eligible: true,
                parameter_variant: true,
                cooldown_ms: 86_400_000,
                audit_plans: Vec::new(),
                audit_templates: Vec::new(),
                sample_payload: Some(ScoutSamplePayload::DatedCarryProbe(DatedCarryProbe {
                    sample_id,
                    parameter_key: variant.key,
                    parameter_value: variant.value,
                    comparison_role: Some("variant".into()),
                    comparison_id: Some(comparison_id),
                    comparison_ids: Vec::new(),
                    opened_at_ms: request.now_ms,
                    candidate: candidate.clone(),
                    strategy: "dated-futures-carry".into(),
                    profile_symbol: profile_symbol.clone(),
                    parameters,
                    tested_parameters: variant.changes,
                    parameter_specs: specs.clone(),
                    would_enter,
                })),
                daily_policy: None,
                live_policy: None,
            });
        }
    }
    if plans.is_empty() {
        return Ok(StatusCode::NO_CONTENT);
    }
    let plan = ScoutPlanRequest {
        request_id: format!("dated-carry-input:{}", request.request_id),
        now_ms: request.now_ms,
        max_active_batches: configuration.max_active_samples,
        max_active_variants_per_profile: 3,
        legacy_cooldowns: BTreeMap::new(),
        legacy_comparisons: Vec::new(),
        candidates: plans,
    };
    let _ = create_scout_plan(State(service), Json(plan)).await?;
    Ok(StatusCode::ACCEPTED)
}

async fn finalize_sample(
    State(service): State<ServiceState>,
    Json(request): Json<FinalizeRequest>,
) -> Result<StatusCode, (StatusCode, String)> {
    if !is_liquid_scout_symbol(&request.sample.symbol) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Scout sample symbol is outside the Scout allowlist".into(),
        ));
    }
    let event_id = request.sample.event_id.clone();
    if service.scout.data.lock().await.seen.contains(&event_id)
        || scout_record_exists(&service.scout.path, "seen", &event_id)?
    {
        return Ok(StatusCode::NO_CONTENT);
    }
    let event = request
        .sample
        .finalize(
            request.closed_at_ms,
            request.exit_price,
            request.cost_percent,
        )
        .ok_or((StatusCode::BAD_REQUEST, "invalid scout sample".into()))?;
    forward_event(&service, &event).await?;
    {
        let mut persisted = service.scout.data.lock().await;
        persisted.seen.insert(event_id.clone());
        while persisted.seen.len() > 100_000 {
            if let Some(oldest) = persisted.seen.iter().next().cloned() {
                persisted.seen.remove(&oldest);
            }
        }
        persist_scout_state(
            &service.scout.path,
            &persisted,
            &[&format!("seen@{event_id}")],
        )?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn scout_context_learning_key(context: &str) -> Option<String> {
    let context = context.strip_prefix("scout:")?.split(":scenario:").next()?;
    let context = context.strip_suffix(":trade")?;
    (!context.is_empty()).then(|| format!("scout:{context}:trade"))
}

fn scout_outcome_idempotency_key(outcome: &ScoutOutcomeRequest) -> String {
    format!(
        "{}|{}|{}",
        outcome.decision_id,
        outcome.exit_scenario,
        outcome.scout_comparison_role.as_deref().unwrap_or("single")
    )
}

fn scout_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or_default()
}

fn parameter_keys(outcome: &ScoutOutcomeRequest) -> Option<BTreeMap<String, f64>> {
    match (
        outcome.scout_parameter_key.as_deref(),
        outcome.scout_parameter_value,
    ) {
        (None, None) => Some(BTreeMap::new()),
        (Some(key), Some(value)) if key.starts_with("combo:") => (value == 0.0
            && value.is_finite())
        .then(|| parse_combination(key, &outcome.strategy_parameter_specs))
        .flatten(),
        (Some(key), Some(value)) => {
            if key == "learning_rate" || !value.is_finite() {
                return None;
            }
            let spec = outcome
                .strategy_parameter_specs
                .iter()
                .find(|spec| spec.key == key)?;
            let position = (value - spec.min) / spec.step;
            (spec.step > 0.0
                && value >= spec.min
                && value <= spec.max
                && (position - position.round()).abs() <= 1e-6)
                .then(|| BTreeMap::from([(key.to_owned(), value)]))
        }
        _ => None,
    }
}

fn validate_scout_outcome(
    outcome: &ScoutOutcomeRequest,
) -> Result<BTreeMap<String, f64>, (StatusCode, String)> {
    if outcome
        .structure_attribution
        .as_ref()
        .is_some_and(|attribution| !attribution.is_valid())
        || outcome
            .structure_policy_reference
            .as_ref()
            .is_some_and(|reference| {
                outcome
                    .source_profile_id
                    .as_deref()
                    .zip(outcome.source_profile_version)
                    .is_none_or(|(profile_id, profile_version)| {
                        !reference.matches_profile(profile_id, profile_version)
                    })
            })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid Scout structure attribution or policy reference".into(),
        ));
    }
    let profile_symbol = outcome
        .scout_parameter_profile_symbol
        .as_deref()
        .or(outcome.scout_comparison_parameter_profile_symbol.as_deref())
        .unwrap_or(&outcome.symbol);
    let mut zero_side_ids = BTreeSet::new();
    let has_duplicate_zero_sides = outcome
        .scout_comparison_zero_sides
        .iter()
        .any(|side| !zero_side_ids.insert(side.comparison_id.as_str()));
    if outcome.decision_id.is_empty()
        || outcome.decision_id.len() > 240
        || outcome
            .source_insight_event_id
            .as_deref()
            .is_some_and(|id| !strategies::core::feedback::valid_source_insight_event_id(id))
        || outcome.source_profile_id.as_deref() == Some("")
        || outcome.source_profile_id.is_some() != outcome.source_profile_version.is_some()
        || outcome.horizon_seconds == Some(0)
        || outcome.horizon_seconds.is_some_and(|horizon| {
            !matches!(horizon, 60 | 300 | 900 | 3_600)
                || outcome
                    .exit_scenario
                    .strip_prefix("horizon-")
                    .and_then(|seconds| seconds.parse::<u64>().ok())
                    .is_some_and(|scenario_horizon| scenario_horizon != horizon)
        })
        || !outcome.learning_context.starts_with("scout:")
        || !outcome.simulated_net_pnl_usd.is_finite()
        || outcome.symbol.is_empty()
        || outcome.symbol.len() > 32
        || !is_liquid_scout_symbol(profile_symbol)
        || outcome
            .scout_comparison_zero_sides
            .iter()
            .any(|side| !is_liquid_scout_symbol(&side.profile_symbol))
        || outcome.strategy.is_empty()
        || outcome.strategy.len() > 120
        || outcome
            .market_regime
            .as_deref()
            .is_some_and(|regime| !matches!(regime, "range" | "trend" | "volatile" | "mixed"))
        || outcome
            .strategy_parameters
            .values()
            .any(|value| !value.is_finite())
        || !(matches!(
            outcome.exit_scenario.as_str(),
            "strategy" | "tight" | "wide"
        ) || outcome
            .exit_scenario
            .strip_prefix("horizon-")
            .and_then(|seconds| seconds.parse::<u64>().ok())
            .is_some_and(|seconds| matches!(seconds, 60 | 300 | 900 | 3_600)))
        || (outcome.scout_comparison_role.is_none()
            != (outcome.scout_comparison_id.is_none() && outcome.scout_comparison_ids.is_empty()))
        || (!outcome.scout_comparison_ids.is_empty()
            && (outcome.scout_comparison_role.as_deref() != Some("baseline")
                || outcome.scout_comparison_ids.len() > MAX_PARAMETER_VARIANTS_PER_BATCH
                || outcome.scout_comparison_id.is_some()
                || outcome
                    .scout_comparison_ids
                    .iter()
                    .any(|id| id.is_empty() || id.len() > 240)))
        || (!outcome.scout_comparison_zero_sides.is_empty()
            && (outcome.scout_comparison_role.as_deref() != Some("baseline")
                || has_duplicate_zero_sides
                || outcome.scout_comparison_zero_sides.len() > MAX_PARAMETER_VARIANTS_PER_BATCH
                || outcome.scout_comparison_zero_sides.iter().any(|side| {
                    side.comparison_id.is_empty()
                        || side.comparison_id.len() > 240
                        || !outcome.scout_comparison_ids.contains(&side.comparison_id)
                        || side.parameter_key.is_empty()
                        || !side.parameter_value.is_finite()
                        || side.profile_symbol.is_empty()
                        || !outcome.strategy_parameter_specs.iter().any(|spec| {
                            spec.key == side.parameter_key
                                && side.parameter_value >= spec.min
                                && side.parameter_value <= spec.max
                        })
                })))
        || outcome
            .scout_comparison_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 240)
        || outcome
            .scout_comparison_role
            .as_deref()
            .is_some_and(|role| !matches!(role, "baseline" | "variant"))
        || outcome
            .scout_comparison_zero_role
            .as_deref()
            .is_some_and(|role| !matches!(role, "baseline" | "variant"))
        || outcome
            .scout_comparison_zero_role
            .as_deref()
            .is_some_and(|zero_role| Some(zero_role) == outcome.scout_comparison_role.as_deref())
        || outcome.scout_comparison_parameter_key.is_some()
            != outcome.scout_comparison_parameter_value.is_some()
        || (outcome.scout_comparison_role.as_deref() == Some("variant")
            && outcome.scout_parameter_key.is_none())
        || (outcome.scout_comparison_role.as_deref() == Some("baseline")
            && outcome.scout_parameter_key.is_some())
        || outcome.signal_timestamp_ms > outcome.evaluated_timestamp_ms
        || outcome.evaluated_timestamp_ms > scout_now_ms().saturating_add(5_000)
        || scout_now_ms().saturating_sub(outcome.signal_timestamp_ms) > 7 * 86_400_000
        || !outcome.net_return_percent.is_finite()
        || !outcome.taker_fee_rate.is_finite()
        || outcome.taker_fee_rate < 0.0
        || outcome.strategy_parameter_specs.iter().any(|spec| {
            spec.key.is_empty()
                || !spec.default.is_finite()
                || !spec.min.is_finite()
                || !spec.max.is_finite()
                || !spec.step.is_finite()
                || !spec.learning_direction.is_finite()
                || spec.min > spec.max
                || spec.step <= 0.0
        })
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "Invalid scout learning outcome".into(),
        ));
    }
    let keys = parameter_keys(outcome).ok_or((
        StatusCode::BAD_REQUEST,
        "Invalid Scout parameter probe".into(),
    ))?;
    if let (Some(key), Some(value)) = (
        &outcome.scout_comparison_parameter_key,
        outcome.scout_comparison_parameter_value,
    ) {
        if key.starts_with("combo:") {
            if !value.is_finite()
                || value != 0.0
                || parse_combination(key, &outcome.strategy_parameter_specs).is_none()
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Invalid Scout comparison combination".into(),
                ));
            }
        } else {
            let Some(spec) = outcome
                .strategy_parameter_specs
                .iter()
                .find(|spec| spec.key == *key)
            else {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Unknown Scout comparison parameter".into(),
                ));
            };
            let position = (value - spec.min) / spec.step;
            if !value.is_finite()
                || value < spec.min
                || value > spec.max
                || spec.step <= 0.0
                || (position - position.round()).abs() > 1e-6
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Scout comparison parameter is outside its bounds or step".into(),
                ));
            }
        }
    }
    if let Some(profile_symbol) = outcome.scout_parameter_profile_symbol.as_deref() {
        if profile_symbol.is_empty() || profile_symbol.len() > 32 {
            return Err((
                StatusCode::BAD_REQUEST,
                "Invalid strategy profile symbol".into(),
            ));
        }
    }
    Ok(keys)
}

fn outcome_event(outcome: &ScoutOutcomeRequest, tested: &BTreeMap<String, f64>) -> FeedbackEvent {
    let profile_symbol = outcome
        .scout_parameter_profile_symbol
        .as_deref()
        .unwrap_or(&outcome.symbol);
    let mut parameters = outcome.strategy_parameters.clone();
    parameters.extend(tested.clone());
    let specs = outcome
        .strategy_parameter_specs
        .iter()
        .filter(|spec| tested.contains_key(&spec.key) && parameters.contains_key(&spec.key))
        .cloned()
        .collect();
    FeedbackEvent::ScoutOutcome {
        event_id: format!("scout:{}:{}", outcome.decision_id, outcome.exit_scenario),
        observed_at_ms: outcome.evaluated_timestamp_ms,
        source_insight_event_id: outcome.source_insight_event_id.clone(),
        learning_context: canonical_paired_learning_context(
            &outcome.learning_context,
            outcome.market_regime.as_deref(),
            profile_symbol,
            &outcome.strategy,
        )
        .or_else(|| {
            (outcome.exit_scenario == "strategy")
                .then(|| scout_context_learning_key(&outcome.learning_context))
                .flatten()
        }),
        market_regime: outcome.market_regime.clone(),
        symbol: profile_symbol.to_owned(),
        strategy: outcome.strategy.clone(),
        source_profile_id: outcome.source_profile_id.clone(),
        source_profile_version: outcome.source_profile_version,
        horizon_seconds: outcome.horizon_seconds.or_else(|| {
            outcome
                .exit_scenario
                .strip_prefix("horizon-")
                .and_then(|seconds| seconds.parse::<u64>().ok())
        }),
        structure_attribution: outcome.structure_attribution.clone(),
        structure_policy_reference: outcome.structure_policy_reference.clone(),
        structure_evidence_disposition: outcome.structure_evidence_disposition.clone(),
        structure_observation: outcome.structure_observation.clone(),
        structure_observation_disposition: outcome.structure_observation_disposition.clone(),
        executable_arm_evidence: outcome.executable_arm_evidence.clone(),
        profile_id: strategies::profile_id(profile_symbol, &outcome.strategy, &parameters),
        parameters,
        baseline_parameters: BTreeMap::new(),
        comparison: strategies::ScoutComparisonMetadata::Independent,
        specs,
        net_return_percent: outcome.net_return_percent,
    }
}

fn learning_outcome_event(
    outcome: &ScoutOutcomeRequest,
    tested: &BTreeMap<String, f64>,
) -> Option<FeedbackEvent> {
    if outcome.scout_parameter_key.is_some()
        || (outcome.scout_comparison_role.as_deref() == Some("baseline")
            && outcome.exit_scenario != "strategy")
    {
        return None;
    }
    Some(outcome_event(outcome, tested))
}

fn canonical_paired_learning_context(
    raw_context: &str,
    market_regime: Option<&str>,
    profile_symbol: &str,
    strategy: &str,
) -> Option<String> {
    let regime = market_regime
        .filter(|regime| matches!(*regime, "range" | "trend" | "volatile" | "mixed"))?;
    let mut parts = raw_context.splitn(5, ':');
    if parts.next()? != "scout" || parts.next()? != "live" {
        return None;
    }
    let raw_strategy = parts.next()?;
    let raw_symbol = parts.next()?;
    let directional_and_profile = parts.next()?;
    if raw_strategy != strategy || raw_symbol != profile_symbol {
        return None;
    }
    let (raw_direction, remaining) = directional_and_profile.split_once(':')?;
    let direction = match raw_direction {
        "bullish" | "long" => "long",
        "bearish" | "short" => "short",
        _ => return None,
    };
    let (market_state_key, profile_and_stage) = remaining.split_once(":profile:")?;
    if market_state_key.is_empty() {
        return None;
    }
    let (profile_id, stage) = profile_and_stage.split_once(':')?;
    if profile_id.is_empty() || !matches!(stage, "trade" | "scenario") {
        return None;
    }
    Some(format!(
        "scout:v1:{direction}:{regime}:{profile_symbol}:{strategy}:trade"
    ))
}

fn paired_event(
    comparison_id: &str,
    baseline: &ScoutOutcomeRequest,
    variant: &ScoutOutcomeRequest,
) -> Option<FeedbackEvent> {
    // A comparison is meaningful only when both arms describe the same
    // opportunity. In particular, never let a reused comparison identifier
    // mix observations from different markets or directions.
    let same_insight_source = baseline.source_insight_event_id.is_some()
        && baseline.source_insight_event_id == variant.source_insight_event_id;
    // Dated-carry probes are persisted from a separate candidate-scan source
    // and use their exact dated-carry comparison/sample identity. They do not
    // originate from an Insights StrategyInsightUpdate, so do not require an
    // Insights event ID for that one explicit source context.
    let same_dated_carry_source = baseline.strategy == strategies::Strategy::DatedCarry.as_str()
        && baseline.source_insight_event_id.is_none()
        && variant.source_insight_event_id.is_none()
        && baseline.learning_context.starts_with("scout:dated-carry:");
    if baseline.symbol != variant.symbol
        || baseline.strategy != variant.strategy
        || baseline.market_regime != variant.market_regime
        || !(same_insight_source || same_dated_carry_source)
        || baseline.learning_context != variant.learning_context
        || !same_structure_attribution(
            baseline.structure_attribution.as_ref(),
            variant.structure_attribution.as_ref(),
        )
        || baseline
            .signal_timestamp_ms
            .abs_diff(variant.signal_timestamp_ms)
            > 10_000
        || !same_source_structure_observation(baseline, variant)
    {
        return None;
    }
    let tested = parameter_keys(variant)?;
    let mut parameters = baseline.strategy_parameters.clone();
    parameters.extend(tested.clone());
    let baseline_parameters = tested
        .keys()
        .filter_map(|key| {
            baseline
                .strategy_parameters
                .get(key)
                .copied()
                .map(|value| (key.clone(), value))
        })
        .collect();
    let profile_symbol = variant
        .scout_parameter_profile_symbol
        .as_deref()
        .unwrap_or(&variant.symbol);
    let specs = variant
        .strategy_parameter_specs
        .iter()
        .filter(|spec| tested.contains_key(&spec.key) && parameters.contains_key(&spec.key))
        .cloned()
        .collect();
    let horizon_seconds = variant
        .exit_scenario
        .strip_prefix("horizon-")
        .and_then(|seconds| seconds.parse::<u64>().ok());
    if baseline.source_profile_id != variant.source_profile_id
        || baseline.source_profile_version != variant.source_profile_version
        || !same_structure_attribution(
            baseline.structure_attribution.as_ref(),
            variant.structure_attribution.as_ref(),
        )
    {
        return None;
    }
    let comparison_group = comparison_id
        .split_once("|scenario:")
        .map_or(comparison_id, |(group, _)| group);
    let event_id = format!("scout-comparison:{comparison_id}");
    Some(FeedbackEvent::ScoutOutcome {
        event_id,
        observed_at_ms: baseline
            .evaluated_timestamp_ms
            .max(variant.evaluated_timestamp_ms),
        source_insight_event_id: baseline.source_insight_event_id.clone(),
        learning_context: canonical_paired_learning_context(
            &baseline.learning_context,
            baseline.market_regime.as_deref(),
            profile_symbol,
            &variant.strategy,
        ),
        market_regime: baseline.market_regime.clone(),
        symbol: profile_symbol.to_owned(),
        strategy: variant.strategy.clone(),
        source_profile_id: baseline.source_profile_id.clone(),
        source_profile_version: baseline.source_profile_version,
        horizon_seconds,
        structure_attribution: variant.structure_attribution.clone(),
        structure_policy_reference: variant.structure_policy_reference.clone(),
        structure_evidence_disposition: variant.structure_evidence_disposition.clone(),
        structure_observation: baseline
            .structure_observation
            .clone()
            .or_else(|| variant.structure_observation.clone()),
        structure_observation_disposition: baseline
            .structure_observation_disposition
            .clone()
            .or_else(|| variant.structure_observation_disposition.clone()),
        executable_arm_evidence: variant.executable_arm_evidence.clone(),
        profile_id: strategies::profile_id(profile_symbol, &variant.strategy, &parameters),
        parameters,
        baseline_parameters,
        comparison: strategies::ScoutComparisonMetadata::Paired {
            group_id: comparison_group.to_owned(),
            horizon_seconds,
        },
        specs,
        net_return_percent: variant.net_return_percent - baseline.net_return_percent,
    })
}

fn same_source_structure_observation(
    baseline: &ScoutOutcomeRequest,
    variant: &ScoutOutcomeRequest,
) -> bool {
    (baseline.structure_observation.is_none()
        || variant.structure_observation.is_none()
        || baseline.structure_observation == variant.structure_observation)
        && (baseline.structure_observation_disposition.is_none()
            || variant.structure_observation_disposition.is_none()
            || baseline.structure_observation_disposition
                == variant.structure_observation_disposition)
}

fn same_structure_attribution(
    baseline: Option<&strategies::StructureAttribution>,
    variant: Option<&strategies::StructureAttribution>,
) -> bool {
    match (baseline, variant) {
        (None, None) => true,
        (Some(baseline), Some(variant)) => {
            baseline.schema_version == variant.schema_version
                && baseline.catalogue_id == variant.catalogue_id
                && baseline.detector_id == variant.detector_id
                && baseline.detector_version == variant.detector_version
                && baseline.variant_id == variant.variant_id
                && baseline.parameters_sha256 == variant.parameters_sha256
                && baseline.parameters == variant.parameters
                && baseline.opportunity_cluster_id == variant.opportunity_cluster_id
                && baseline.context == variant.context
                && baseline.is_valid()
                && variant.is_valid()
                && baseline.arm_role == "baseline"
                && matches!(
                    variant.arm_role.as_str(),
                    "context" | "confirmation" | "abstain"
                )
        }
        _ => false,
    }
}

#[cfg(test)]
mod structure_attribution_pair_tests {
    use super::*;
    use std::collections::BTreeMap;

    fn attribution(
        arm_role: &str,
        opportunity_cluster_id: &str,
    ) -> strategies::StructureAttribution {
        strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "REV-SFP".into(),
            detector_id: "sfp".into(),
            detector_version: "v1".into(),
            variant_id: "reclaim-close".into(),
            parameters_sha256: format!("sha256:{}", "a".repeat(64)),
            parameters: None,
            opportunity_cluster_id: opportunity_cluster_id.into(),
            arm_role: arm_role.into(),
            context: None,
        }
    }

    fn rectangle_attribution(
        arm_role: &str,
        opportunity_cluster_id: &str,
    ) -> strategies::StructureAttribution {
        let parameters = BTreeMap::from([
            ("shared_confirmed_channel_lines".into(), 1.0),
            ("confirmed_alternating_boundary_interactions".into(), 4.0),
            ("minimum_formation_bars".into(), 10.0),
            ("maximum_formation_bars".into(), 100.0),
            ("maximum_boundary_drift_atr".into(), 0.25),
            ("minimum_width_atr".into(), 0.5),
            ("maximum_width_atr".into(), 8.0),
            ("strict_closed_bar_breakout".into(), 1.0),
            ("invalidation_close_reclaims_rectangle".into(), 1.0),
            ("expiry_bars_after_line_confirmation".into(), 20.0),
        ]);
        let geometry = strategies::StructurePatternGeometry {
            detector_id: "CLASS-RECTANGLE:v1".into(),
            harmonic_geometry: None,
            observed_at_ms: Some(500),
            pivots: Some(vec![(100, 110.0), (200, 100.0), (300, 111.0), (400, 99.0)]),
            pivot_detection_at_ms: Some(vec![110, 210, 310, 410]),
            pivot_confirmation_at_ms: Some(vec![120, 220, 320, 420]),
            invalidation_anchor_index: Some(2),
            invalidation_level: Some(111.0),
            // At confirmed_at_ms=500 the causal lower boundary projects to
            // 98.5 and the upper boundary to 112.0; a one-width measured move
            // therefore targets 85.0 for this bearish fixture.
            target_level: Some(85.0),
            occurred_at_ms: Some(100),
            detected_at_ms: Some(410),
            confirmed_at_ms: Some(500),
            expiry_at_ms: Some(2_500),
            ..Default::default()
        };
        let context = strategies::StructureAttributionContext {
            timeframe: Some("60000ms".into()),
            direction: Some("bearish".into()),
            level: geometry.invalidation_level,
            target_level: geometry.target_level,
            structure_pattern_geometry: Some(geometry),
            ..Default::default()
        };
        strategies::StructureAttribution {
            schema_version: strategies::StructureAttribution::SCHEMA_VERSION.into(),
            catalogue_id: "CLASS-RECTANGLE".into(),
            detector_id: "CLASS-RECTANGLE:v1".into(),
            detector_version: "CLASS-RECTANGLE:v1".into(),
            variant_id: "default".into(),
            parameters_sha256: strategies::StructureAttribution::parameters_sha256_for(&parameters),
            parameters: Some(parameters),
            opportunity_cluster_id: opportunity_cluster_id.into(),
            arm_role: arm_role.into(),
            context: Some(context),
        }
    }

    fn paired_outcome(
        role: &str,
        attribution: strategies::StructureAttribution,
    ) -> ScoutOutcomeRequest {
        let baseline = role == "baseline";
        ScoutOutcomeRequest {
            decision_id: format!("{role}-decision"),
            source_insight_event_id: Some("insights-event:structure-pair".into()),
            learning_context:
                "scout:live:live-momentum:BTC-USDT:bearish:trend:profile:profile-btc-v1:trade"
                    .into(),
            simulated_net_pnl_usd: 0.1,
            net_return_percent: if baseline { 0.1 } else { 0.2 },
            signal_timestamp_ms: 1_800_000_000_000,
            evaluated_timestamp_ms: 1_800_000_000_100,
            market_regime: Some("trend".into()),
            taker_fee_rate: 0.001,
            symbol: "BTC-USDT".into(),
            strategy: strategies::Strategy::LiveMomentum.as_str().into(),
            source_profile_id: Some("profile-btc-v1".into()),
            source_profile_version: Some(1),
            structure_attribution: Some(attribution),
            structure_policy_reference: None,
            structure_evidence_disposition: Some("untested".into()),
            structure_observation: None,
            structure_observation_disposition: None,
            executable_arm_evidence: None,
            horizon_seconds: Some(60),
            strategy_parameters: BTreeMap::from([("minimum_momentum".into(), 0.5)]),
            exit_scenario: "horizon-60".into(),
            sample_group_id: "structure-sample".into(),
            scout_parameter_key: (!baseline).then(|| "minimum_momentum".into()),
            scout_parameter_value: (!baseline).then_some(0.6),
            scout_parameter_profile_symbol: Some("BTC-USDT".into()),
            scout_comparison_id: Some("structure-comparison".into()),
            scout_comparison_ids: Vec::new(),
            scout_comparison_zero_sides: Vec::new(),
            scout_comparison_role: Some(role.into()),
            scout_comparison_zero_role: None,
            scout_comparison_parameter_key: (!baseline).then(|| "minimum_momentum".into()),
            scout_comparison_parameter_value: (!baseline).then_some(0.6),
            scout_comparison_parameter_profile_symbol: Some("BTC-USDT".into()),
            strategy_parameter_specs: vec![strategies::ParameterSpec {
                key: "minimum_momentum".into(),
                label: "Minimum momentum".into(),
                default: 0.5,
                min: 0.1,
                max: 1.0,
                step: 0.1,
                unit: "percent".into(),
                learning_direction: 1.0,
            }],
        }
    }

    #[test]
    fn structure_pair_requires_exact_cluster_and_catalogue_identity() {
        let baseline = attribution("baseline", "cluster-a");
        let candidate = attribution("context", "cluster-a");
        let other = attribution("context", "cluster-b");
        assert!(same_structure_attribution(
            Some(&baseline),
            Some(&candidate)
        ));
        assert!(!same_structure_attribution(Some(&baseline), Some(&other)));
        assert!(!same_structure_attribution(Some(&baseline), None));

        let mut mismatched = candidate.clone();
        mismatched.catalogue_id = "REV-2BAR".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.detector_id = "REV-2BAR:v1".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.detector_version = "v2".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.variant_id = "different-variant".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.parameters_sha256 = format!("sha256:{}", "b".repeat(64));
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.parameters = Some(BTreeMap::from([("bars_required".into(), 2.0)]));
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.context = Some(strategies::StructureAttributionContext {
            timeframe: Some("60000ms".into()),
            ..Default::default()
        });
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
    }

    #[test]
    fn paired_structure_outcome_requires_exact_source_detector_identity() {
        let baseline = paired_outcome("baseline", attribution("baseline", "cluster-a"));
        let candidate = paired_outcome("variant", attribution("context", "cluster-a"));
        assert!(paired_event("structure-comparison", &baseline, &candidate).is_some());

        let mut mismatched = candidate.clone();
        mismatched
            .structure_attribution
            .as_mut()
            .unwrap()
            .opportunity_cluster_id = "cluster-b".into();
        assert!(paired_event("structure-comparison", &baseline, &mismatched).is_none());
        mismatched = candidate.clone();
        mismatched
            .structure_attribution
            .as_mut()
            .unwrap()
            .detector_id = "REV-2BAR:v1".into();
        assert!(paired_event("structure-comparison", &baseline, &mismatched).is_none());
        mismatched = candidate.clone();
        mismatched
            .structure_attribution
            .as_mut()
            .unwrap()
            .variant_id = "other".into();
        assert!(paired_event("structure-comparison", &baseline, &mismatched).is_none());
        mismatched = candidate.clone();
        mismatched
            .structure_attribution
            .as_mut()
            .unwrap()
            .parameters_sha256 = format!("sha256:{}", "b".repeat(64));
        assert!(paired_event("structure-comparison", &baseline, &mismatched).is_none());
        mismatched = candidate;
        mismatched.source_insight_event_id = Some("insights-event:other".into());
        assert!(paired_event("structure-comparison", &baseline, &mismatched).is_none());
    }

    #[test]
    fn rectangle_pair_requires_exact_verified_source_identity_and_arm_roles() {
        let baseline = rectangle_attribution("baseline", "op1-00000000000000000000000000000005");
        let candidate = rectangle_attribution("context", "op1-00000000000000000000000000000005");
        assert!(baseline.is_valid());
        assert!(candidate.is_valid());
        assert!(same_structure_attribution(
            Some(&baseline),
            Some(&candidate)
        ));

        let mut mismatched = candidate.clone();
        mismatched.opportunity_cluster_id = "op1-00000000000000000000000000000006".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.parameters_sha256 = format!("sha256:{}", "b".repeat(64));
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate.clone();
        mismatched.detector_version = "CLASS-RECTANGLE:v2".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
        mismatched = candidate;
        mismatched.arm_role = "baseline".into();
        assert!(!same_structure_attribution(
            Some(&baseline),
            Some(&mismatched)
        ));
    }

    #[test]
    fn paired_outcome_preserves_source_observation_without_merging_conflicts() {
        let mut baseline = paired_outcome("baseline", attribution("baseline", "cluster-a"));
        let mut variant = paired_outcome("variant", attribution("context", "cluster-a"));
        let source_observation = serde_json::json!({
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
        });
        baseline.structure_observation = Some(source_observation.clone());
        baseline.structure_observation_disposition = Some("incomplete".into());
        let event = paired_event("structure-comparison", &baseline, &variant).unwrap();
        let FeedbackEvent::ScoutOutcome {
            structure_observation,
            structure_observation_disposition,
            ..
        } = event
        else {
            panic!()
        };
        assert_eq!(structure_observation, Some(source_observation.clone()));
        assert_eq!(
            structure_observation_disposition.as_deref(),
            Some("incomplete")
        );

        // A valid second arm can provide the identical source evidence, but
        // two incompatible source observations must never be coalesced.
        variant.structure_observation = Some(source_observation);
        variant.structure_observation_disposition = Some("incomplete".into());
        assert!(paired_event("structure-comparison", &baseline, &variant).is_some());
        variant.structure_observation.as_mut().unwrap()["source_projection"]["detector_id"] =
            serde_json::json!("REV-3BAR:v1");
        assert!(paired_event("structure-comparison", &baseline, &variant).is_none());
    }
}

fn parse_legacy_learning_key(key: &str) -> Option<(String, String, String, f64)> {
    if let Some(rest) = key.strip_prefix("paired_probe_combo:") {
        let (profile, rest) = rest.split_once(':')?;
        let (strategy, parameter_key) = rest.split_once(':')?;
        return Some((
            profile.to_owned(),
            strategy.to_owned(),
            parameter_key.to_owned(),
            0.0,
        ));
    }
    let rest = key.strip_prefix("paired_probe:")?;
    let mut parts = rest.splitn(4, ':');
    let profile = parts.next()?;
    let strategy = parts.next()?;
    let parameter_key = parts.next()?;
    let parameter_value = parts.next()?.parse::<f64>().ok()?;
    parameter_value.is_finite().then(|| {
        (
            profile.to_owned(),
            strategy.to_owned(),
            parameter_key.to_owned(),
            parameter_value,
        )
    })
}

fn paired_event_with_legacy_side(
    comparison_id: &str,
    pair: &ScoutPair,
    latest: &ScoutOutcomeRequest,
) -> Option<FeedbackEvent> {
    // Legacy pair records contain returns but no durable source-event identity
    // for the missing arm; cloning `latest` would falsely claim same-source
    // attribution, so those comparisons remain uncorrelated.
    if pair.baseline.is_none() || pair.variant.is_none() {
        return None;
    }
    let baseline_return = pair
        .baseline
        .as_ref()
        .map(|o| o.net_return_percent)
        .or(pair.legacy_baseline_return_percent)?;
    let variant_return = pair
        .variant
        .as_ref()
        .map(|o| o.net_return_percent)
        .or(pair.legacy_variant_return_percent)?;
    let mut baseline = pair.baseline.clone().unwrap_or_else(|| latest.clone());
    let mut variant = pair.variant.clone().unwrap_or_else(|| latest.clone());
    baseline.net_return_percent = baseline_return;
    variant.net_return_percent = variant_return;
    if pair.variant.is_none() {
        let (profile_symbol, strategy, key, value) =
            parse_legacy_learning_key(&pair.legacy_learning_key)?;
        if strategy != latest.strategy {
            return None;
        }
        variant.scout_parameter_profile_symbol = Some(profile_symbol);
        variant.scout_parameter_key = Some(key);
        variant.scout_parameter_value = Some(value);
        variant.scout_comparison_role = Some("variant".into());
    }
    if pair.baseline.is_none() {
        baseline.scout_parameter_key = None;
        baseline.scout_parameter_value = None;
        baseline.scout_comparison_role = Some("baseline".into());
    }
    let mut event = paired_event(comparison_id, &baseline, &variant)?;
    if pair.baseline.is_none() {
        // A legacy pair can retain its return but not the original control
        // profile parameters. Don't fabricate direction from the variant.
        if let FeedbackEvent::ScoutOutcome {
            baseline_parameters,
            ..
        } = &mut event
        {
            baseline_parameters.clear();
        }
    }
    Some(event)
}

const SCOUT_COMPARISON_TTL_MS: u64 = 7 * 86_400_000;

fn expire_scout_comparison_pairs(state: &mut PersistedState, now_ms: u64) -> Vec<String> {
    let expired = state
        .pairs
        .iter()
        .filter_map(|(key, pair)| {
            (now_ms.saturating_sub(pair.updated_at_ms) > SCOUT_COMPARISON_TTL_MS)
                .then_some(key.clone())
        })
        .collect::<Vec<_>>();
    for key in &expired {
        state.pairs.remove(key);
    }
    state.expired_scout_comparison_pairs = state
        .expired_scout_comparison_pairs
        .saturating_add(expired.len() as u64);
    expired
}

fn outcome_proves_comparison_scenario(
    outcome: &ScoutOutcomeRequest,
    comparison_id: &str,
    scenario: &str,
) -> bool {
    outcome.exit_scenario == scenario
        && (outcome.scout_comparison_id.as_deref() == Some(comparison_id)
            || outcome
                .scout_comparison_ids
                .iter()
                .any(|id| id == comparison_id))
}

/// Reconcile only the known legacy shape: an unsuffixed strategy comparison
/// arm and its `|scenario:strategy` counterpart. Both rows must independently
/// identify the same comparison, scenario, and strategy before they are joined.
fn reconcile_legacy_scout_comparison_pairs(state: &mut PersistedState) -> Vec<String> {
    let legacy_keys = state
        .pairs
        .keys()
        .filter(|key| !key.contains("|scenario:"))
        .cloned()
        .collect::<Vec<_>>();
    let mut changed = Vec::new();
    for comparison_id in legacy_keys {
        let canonical_key = format!("{comparison_id}|scenario:strategy");
        let (Some(legacy), Some(canonical)) = (
            state.pairs.get(&comparison_id).cloned(),
            state.pairs.get(&canonical_key).cloned(),
        ) else {
            continue;
        };
        let complementary = match (
            legacy.baseline.as_ref(),
            legacy.variant.as_ref(),
            canonical.baseline.as_ref(),
            canonical.variant.as_ref(),
        ) {
            (Some(baseline), None, None, Some(variant))
                if outcome_proves_comparison_scenario(baseline, &comparison_id, "strategy")
                    && outcome_proves_comparison_scenario(variant, &comparison_id, "strategy")
                    && baseline.strategy == variant.strategy =>
            {
                Some((baseline.clone(), variant.clone()))
            }
            (None, Some(variant), Some(baseline), None)
                if outcome_proves_comparison_scenario(baseline, &comparison_id, "strategy")
                    && outcome_proves_comparison_scenario(variant, &comparison_id, "strategy")
                    && baseline.strategy == variant.strategy =>
            {
                Some((baseline.clone(), variant.clone()))
            }
            _ => None,
        };
        let Some((baseline, variant)) = complementary else {
            continue;
        };
        if paired_event(&canonical_key, &baseline, &variant).is_none() {
            continue;
        }
        let mut merged = canonical;
        merged.baseline = Some(baseline);
        merged.variant = Some(variant);
        merged.updated_at_ms = legacy.updated_at_ms.max(merged.updated_at_ms);
        state.pairs.remove(&comparison_id);
        if let Some(event) = merged
            .baseline
            .as_ref()
            .zip(merged.variant.as_ref())
            .and_then(|(baseline, variant)| paired_event(&canonical_key, baseline, variant))
        {
            if !outbox_has_learning(state, &event) {
                state.outbox.push(ScoutOutboxItem::Learning(event));
            }
            state.pairs.remove(&canonical_key);
        } else {
            state.pairs.insert(canonical_key.clone(), merged);
        }
        changed.push(comparison_id);
        changed.push(canonical_key);
    }
    changed
}

fn reconcile_and_expire_scout_pairs(state: &mut PersistedState, now_ms: u64) -> Vec<String> {
    let mut changed = expire_scout_comparison_pairs(state, now_ms);
    changed.extend(reconcile_legacy_scout_comparison_pairs(state));
    changed.sort();
    changed.dedup();
    changed
}

fn record_paired_scout_outcome(
    state: &mut PersistedState,
    outcome: &ScoutOutcomeRequest,
) -> (Vec<(String, f64)>, Vec<String>) {
    let Some(role) = outcome.scout_comparison_role.as_deref() else {
        return (Vec::new(), Vec::new());
    };
    let mut touched_ids = expire_scout_comparison_pairs(state, outcome.evaluated_timestamp_ms);
    let comparison_ids = outcome_comparison_ids(outcome);
    let mut paired_updates = Vec::new();
    touched_ids.extend(comparison_ids.iter().cloned());
    for comparison_id in comparison_ids {
        // A parameter comparison can produce more than one exit-scenario
        // outcome. Keep each scenario's baseline and variant together; sharing
        // one pair slot lets whichever side closes last overwrite a different
        // scenario and silently loses (or misattributes) the other result.
        let pair_key = format!("{comparison_id}|scenario:{}", outcome.exit_scenario);
        let pair = state.pairs.entry(pair_key.clone()).or_default();
        pair.updated_at_ms = outcome.evaluated_timestamp_ms;
        match role {
            "baseline" => {
                let mut baseline = outcome.clone();
                baseline.scout_comparison_id = Some(comparison_id.clone());
                baseline.scout_comparison_ids.clear();
                baseline.scout_comparison_zero_sides.clear();
                pair.baseline = Some(baseline);
            }
            "variant" => pair.variant = Some(outcome.clone()),
            _ => unreachable!(),
        }
        if let Some(zero_role) = outcome.scout_comparison_zero_role.as_deref() {
            let mut zero = outcome.clone();
            zero.scout_comparison_role = Some(zero_role.to_owned());
            zero.scout_comparison_zero_role = None;
            zero.scout_comparison_ids.clear();
            zero.scout_comparison_zero_sides.clear();
            zero.net_return_percent = 0.0;
            zero.simulated_net_pnl_usd = 0.0;
            if zero_role == "variant" && zero.scout_parameter_key.is_none() {
                zero.scout_parameter_key = zero.scout_comparison_parameter_key.clone();
                zero.scout_parameter_value = zero.scout_comparison_parameter_value;
                zero.scout_parameter_profile_symbol = zero
                    .scout_comparison_parameter_profile_symbol
                    .clone()
                    .or_else(|| zero.scout_parameter_profile_symbol.clone());
            }
            if zero_role == "baseline" {
                pair.baseline = Some(zero);
            } else {
                pair.variant = Some(zero);
            }
        }
        for zero_side in outcome
            .scout_comparison_zero_sides
            .iter()
            .filter(|zero_side| zero_side.comparison_id == comparison_id)
        {
            let mut zero_variant = outcome.clone();
            zero_variant.scout_comparison_id = Some(comparison_id.clone());
            zero_variant.scout_comparison_ids.clear();
            zero_variant.scout_comparison_zero_sides.clear();
            zero_variant.scout_comparison_role = Some("variant".into());
            zero_variant.scout_comparison_zero_role = None;
            zero_variant.scout_parameter_key = Some(zero_side.parameter_key.clone());
            zero_variant.scout_parameter_value = Some(zero_side.parameter_value);
            zero_variant.scout_parameter_profile_symbol = Some(zero_side.profile_symbol.clone());
            zero_variant.scout_comparison_parameter_key = Some(zero_side.parameter_key.clone());
            zero_variant.scout_comparison_parameter_value = Some(zero_side.parameter_value);
            zero_variant.scout_comparison_parameter_profile_symbol =
                Some(zero_side.profile_symbol.clone());
            zero_variant.net_return_percent = 0.0;
            zero_variant.simulated_net_pnl_usd = 0.0;
            pair.variant = Some(zero_variant);
        }
        if let Some(event) = paired_event_with_legacy_side(&pair_key, pair, outcome) {
            if let FeedbackEvent::ScoutOutcome {
                net_return_percent, ..
            } = &event
            {
                if let Some(variant) = pair.variant.as_ref() {
                    paired_updates.push((variant.decision_id.clone(), *net_return_percent));
                }
            }
            if !outbox_has_learning(state, &event) {
                state.outbox.push(ScoutOutboxItem::Learning(event));
            }
            state.pairs.remove(&pair_key);
            touched_ids.push(pair_key);
        }
    }
    while state.pairs.len() > 20_000 {
        let Some(oldest) = state
            .pairs
            .iter()
            .min_by_key(|(_, pair)| pair.updated_at_ms)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        state.pairs.remove(&oldest);
        touched_ids.push(oldest);
    }
    touched_ids.sort();
    touched_ids.dedup();
    (paired_updates, touched_ids)
}

fn scout_registration(audit: &serde_json::Value) -> Option<serde_json::Value> {
    scout_registration_at(audit, scout_now_ms())
}

/// Migrate the bounded active audit cache into the Scout-owned scalar observer
/// checkpoints when upgrading from Insights-owned Scout evaluation. This is
/// restart state recovery, not a historical audit replay: expired audit rows
/// are rejected by `scout_registration_at`, and existing checkpoints win.
fn recover_active_scout_observations(state: &mut PersistedState, now_ms: u64) -> Vec<String> {
    let audits = state
        .scout_active_audits
        .values()
        .flat_map(|audits| audits.iter())
        .cloned()
        .collect::<Vec<_>>();
    let mut recovered = Vec::new();
    for audit in audits {
        let Some(registration) = scout_registration_at(&audit, now_ms) else {
            continue;
        };
        let Some(decision_id) = registration["decision_id"].as_str().map(str::to_owned) else {
            continue;
        };
        if state.scout_market_observations.contains_key(&decision_id) {
            continue;
        }
        let Some(observer) = ScoutMarketObservation::from_registration(registration) else {
            continue;
        };
        state
            .scout_market_observations
            .insert(decision_id.clone(), observer);
        recovered.push(decision_id);
    }
    recovered.sort();
    recovered
}

#[cfg(test)]
mod scout_observer_recovery_tests {
    use super::*;

    fn active_audit(decision_id: &str, timestamp: u64) -> serde_json::Value {
        serde_json::json!({
            "decision_id": decision_id,
            "strategy": "live-momentum",
            "symbol": "BTC-USDT",
            "direction": "bullish",
            "timestamp": timestamp,
            "scout_entry_price": 100.0,
            "scout_entry_bid": 99.9,
            "scout_entry_ask": 100.1,
            "sourceQuotePath": [{"timestamp": timestamp, "bid": 99.9, "ask": 100.1}],
            "strategy_decision": {"strategy_parameters": {}}
        })
    }

    #[test]
    fn startup_recovers_recent_active_audits_once_without_quote_history() {
        let now = 10_000_000_000;
        let mut state = PersistedState::default();
        state.scout_active_audits.insert(
            "active-group".into(),
            vec![active_audit("active-decision", now - 60_000)],
        );

        assert_eq!(recover_active_scout_observations(&mut state, now), ["active-decision"]);
        assert_eq!(recover_active_scout_observations(&mut state, now), Vec::<String>::new());
        let observer = &state.scout_market_observations["active-decision"];
        assert_eq!(observer.registration["symbol"], "BTC-USDT");
        assert!(observer.registration.get("sourceQuotePath").is_none());
        assert!(observer.source_cursor.is_none());
        assert!(observer.continuity_uncertain);
    }

    #[test]
    fn startup_does_not_recover_expired_active_audits() {
        let now = 10_000_000_000;
        let mut state = PersistedState::default();
        state.scout_active_audits.insert(
            "active-group".into(),
            vec![active_audit("expired-decision", now - 7 * 86_400_000 - 1)],
        );
        assert!(recover_active_scout_observations(&mut state, now).is_empty());
        assert!(state.scout_market_observations.is_empty());
    }
}

fn scout_registration_at(audit: &serde_json::Value, now: u64) -> Option<serde_json::Value> {
    let decision = audit.get("strategy_decision")?;
    let decision_id = audit.get("decision_id")?.as_str()?;
    let strategy = audit.get("strategy")?.as_str()?;
    let symbol = audit.get("symbol")?.as_str()?;
    let direction = audit.get("direction")?.as_str()?;
    let timestamp = audit.get("timestamp")?.as_u64()?;
    // Scout markout registration is intentionally limited to recent source
    // decisions; historical audit rows are not replayed into live outcomes.
    if timestamp > now.saturating_add(5_000) || now.saturating_sub(timestamp) > 7 * 86_400_000 {
        return None;
    }
    let entry_price = audit.get("scout_entry_price")?.as_f64()?;
    let parameters = decision.get("strategy_parameters");
    let parameter = |key: &str, default: f64| {
        parameters
            .and_then(|p| p.get(key))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(default)
    };
    let optional_enabled_exit_parameter = |key: &str| {
        parameters
            .and_then(|p| p.get(key))
            .and_then(serde_json::Value::as_f64)
            .filter(|value| *value != 0.0)
    };
    let strategy_exit_enabled =
        !strategy.starts_with("live-") && strategy != "dated-carry" && strategy != "unattributed";
    Some(serde_json::json!({
        "decision_id": decision_id,
        "symbol": symbol,
        "timestamp": timestamp,
        "direction": direction,
        "entry_price": entry_price,
        "entry_bid": audit.get("scout_entry_bid").and_then(serde_json::Value::as_f64),
        "entry_ask": audit.get("scout_entry_ask").and_then(serde_json::Value::as_f64),
        "strategy": strategy,
        "exit_scenario": audit.get("scout_exit_scenario").and_then(serde_json::Value::as_str).unwrap_or("strategy"),
        "strategy_exit_enabled": strategy_exit_enabled,
        "stop_loss_percent": audit.get("stop_loss_percent").and_then(serde_json::Value::as_f64).unwrap_or(0.5),
        "take_profit_percent": audit.get("take_profit_percent").and_then(serde_json::Value::as_f64).unwrap_or(0.8),
        "profit_protection_activation_percent": parameter("profit_protection_activation_percent", 0.15),
        "profit_protection_giveback_percent": parameter("profit_protection_giveback_percent", 0.10),
        "profit_protection_minimum_lock_percent": parameter("profit_protection_minimum_lock_percent", 0.05),
        "trailing_activation_percent": optional_enabled_exit_parameter("trailing_activation_percent"),
        "trailing_distance_percent": optional_enabled_exit_parameter("trailing_distance_percent"),
        "breakeven_activation_percent": optional_enabled_exit_parameter("breakeven_activation_percent"),
        "scout_parameter_key": decision.get("scout_parameter_key"),
        "scout_parameter_value": decision.get("scout_parameter_value"),
        "scout_minimum_hold_days": parameters.and_then(|p| p.get("minimum_hold_days")),
        "scout_maximum_hold_days": parameters.and_then(|p| p.get("maximum_hold_days")),
        "scout_maximum_duration_ms": audit.get("scout_maximum_duration_ms"),
        "scout_comparison_id": audit.get("scout_comparison_id"),
        "scout_comparison_ids": audit.get("scout_comparison_ids")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default(),
        "scout_comparison_role": audit.get("scout_comparison_role"),
    }))
}

#[cfg(test)]
mod scout_registration_expiry_tests {
    use super::scout_registration_at;

    fn audit(timestamp: u64) -> serde_json::Value {
        serde_json::json!({
            "decision_id":"expiry-check",
            "strategy":"live-momentum",
            "symbol":"BTC-USDT",
            "direction":"bullish",
            "timestamp":timestamp,
            "scout_entry_price":100.0,
            "strategy_decision":{"strategy_parameters":{}}
        })
    }

    #[test]
    fn active_registration_expires_after_seven_days() {
        let now = 10_000_000_000;
        assert!(scout_registration_at(&audit(now - 7 * 86_400_000), now).is_some());
        assert!(scout_registration_at(&audit(now - 7 * 86_400_000 - 1), now).is_none());
        assert!(scout_registration_at(&audit(now + 5_001), now).is_none());
    }

    #[test]
    fn active_registration_forwards_profile_owned_trailing_and_breakeven_parameters() {
        let now = 10_000_000_000;
        let mut source = audit(now);
        source["strategy_decision"]["strategy_parameters"] = serde_json::json!({
            "trailing_activation_percent": 0.6,
            "trailing_distance_percent": 0.25,
            "breakeven_activation_percent": 0.4
        });
        let registration = scout_registration_at(&source, now).unwrap();
        assert_eq!(registration["trailing_activation_percent"], 0.6);
        assert_eq!(registration["trailing_distance_percent"], 0.25);
        assert_eq!(registration["breakeven_activation_percent"], 0.4);
    }

    #[test]
    fn active_registration_maps_disabled_zero_exit_parameters_to_unset() {
        let now = 10_000_000_000;
        let mut source = audit(now);
        source["strategy_decision"]["strategy_parameters"] = serde_json::json!({
            "trailing_activation_percent": 0.0,
            "trailing_distance_percent": 0.0,
            "breakeven_activation_percent": 0.0
        });
        let registration = scout_registration_at(&source, now).unwrap();
        assert!(registration["trailing_activation_percent"].is_null());
        assert!(registration["trailing_distance_percent"].is_null());
        assert!(registration["breakeven_activation_percent"].is_null());

        source["strategy_decision"]["strategy_parameters"]["breakeven_activation_percent"] =
            serde_json::json!(-0.1);
        let invalid = scout_registration_at(&source, now).unwrap();
        assert_eq!(invalid["breakeven_activation_percent"], -0.1);
    }
}

fn build_scout_audits(template: &ScoutAuditTemplate, group_id: &str) -> Vec<serde_json::Value> {
    let mut base = template.base_audit.clone();
    let strategy = base
        .get("strategy")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let symbol = base
        .get("symbol")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let decision = base.get("strategy_decision").cloned().unwrap_or_default();
    let parameters = decision
        .get("strategy_parameters")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}));
    let parameter_map =
        serde_json::from_value::<BTreeMap<String, f64>>(parameters.clone()).unwrap_or_default();
    base["signal_timestamp"] = serde_json::json!(
        base.get("timestamp")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or_default()
    );
    base["scout"] = serde_json::json!(true);
    base["scout_notional_usd"] = serde_json::json!(template.notional_usd);
    base["strategy_parameters"] = serde_json::json!(parameter_map);
    base["scout_sample_group_id"] = serde_json::json!(group_id);
    base["strategy_parameter_specs"] =
        serde_json::to_value(&template.parameter_specs).unwrap_or_else(|_| serde_json::json!([]));
    base["learning_profile_id"] =
        serde_json::json!(strategies::profile_id(&symbol, &strategy, &parameter_map));
    if strategy.starts_with("donchian-") {
        base["scout_level_percent"] = serde_json::json!(template.level_percent);
    }
    let parameter_key = decision
        .get("scout_parameter_key")
        .and_then(serde_json::Value::as_str);
    if let Some(key) = parameter_key {
        base["scout_parameter_key"] = serde_json::json!(key);
        base["scout_parameter_value"] = decision
            .get("scout_parameter_value")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        base["scout_parameter_profile_symbol"] = decision
            .get("scout_parameter_profile_symbol")
            .cloned()
            .unwrap_or_else(|| serde_json::json!(symbol));
        if let Some(eligible) = template.parameter_entry_eligible {
            base["scout_parameter_entry_eligible"] = serde_json::json!(eligible);
        }
    }
    for field in [
        "scout_comparison_id",
        "scout_comparison_ids",
        "scout_comparison_zero_sides",
        "scout_comparison_role",
        "scout_comparison_zero_role",
        "scout_comparison_parameter_key",
        "scout_comparison_parameter_value",
        "scout_comparison_parameter_profile_symbol",
    ] {
        if let Some(value) = decision
            .get(field)
            .or_else(|| template.base_audit.get(field))
        {
            base[field] = value.clone();
        }
    }
    if base.get("scout_comparison_role").is_some()
        && base.get("scout_comparison_id").is_none()
        && base.get("scout_comparison_ids").is_none()
    {
        let comparison_id = format!("scout-pair:{}", probe_id(group_id));
        base["scout_comparison_id"] = serde_json::json!(comparison_id);
        if let Some(decision) = base.get_mut("strategy_decision") {
            decision["scout_comparison_id"] = serde_json::json!(comparison_id);
        }
    }
    let source_id = template
        .base_audit
        .get("decision_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("scout");
    let id_prefix = source_id.split("|exit:").next().unwrap_or(source_id);
    let group_fingerprint = probe_id(group_id);
    if let Some(level) = decision
        .get("primary_level")
        .and_then(serde_json::Value::as_f64)
        .filter(|_| strategy.starts_with("donchian-"))
    {
        base["scout_entry_price"] =
            serde_json::json!(level * (1.0 - template.level_percent / 100.0));
    } else if let Some(price) = decision
        .get("observed_close")
        .and_then(serde_json::Value::as_f64)
    {
        base["scout_entry_price"] = serde_json::json!(price);
    }
    let scenarios: &[(&str, f64)] = if template.strategy_only {
        &[("strategy", 1.0)]
    } else {
        &[("strategy", 1.0), ("tight", 0.5), ("wide", 1.5)]
    };
    scenarios
        .iter()
        .enumerate()
        .map(|(index, (scenario, multiplier))| {
            let mut audit = base.clone();
            let timestamp = template
                .base_audit
                .get("timestamp")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or_default();
            audit["timestamp"] = serde_json::json!(timestamp.saturating_add(index as u64));
            audit["stop_loss_percent"] = serde_json::json!(template.stop_loss_percent * multiplier);
            audit["take_profit_percent"] =
                serde_json::json!(template.take_profit_percent * multiplier);
            audit["scout_exit_scenario"] = serde_json::json!(scenario);
            audit["scout_sample_group_id"] = serde_json::json!(group_id);
            audit["scout"] = serde_json::json!(true);
            let learning_context = if template.learning_context.ends_with(":scenario") {
                format!("{}:{scenario}:trade", template.learning_context)
            } else {
                template.learning_context.clone()
            };
            audit["scout_learning_context"] = serde_json::json!(learning_context);
            let role = audit
                .get("scout_comparison_role")
                .and_then(serde_json::Value::as_str);
            let comparison_suffix = role.map_or_else(String::new, |role| {
                let comparison_id = audit
                    .get("scout_comparison_id")
                    .and_then(serde_json::Value::as_str);
                comparison_id.map_or_else(
                    || format!("|comparison:{role}"),
                    |id| format!("|comparison:{role}:{}", probe_id(id)),
                )
            });
            let decision_id = format!(
                "{id_prefix}|sample:{group_fingerprint}|exit:{scenario}{comparison_suffix}"
            );
            audit["decision_id"] = serde_json::json!(decision_id);
            audit["trade_id"] = serde_json::json!(decision_id);
            audit
        })
        .collect()
}

fn persist_scout_state(
    path: &std::path::Path,
    state: &PersistedState,
    changed_sections: &[&str],
) -> Result<(), (StatusCode, String)> {
    let mut changes = serde_json::Map::new();
    let mut sync_outbox = false;
    let mut sync_seen = false;
    for section in changed_sections {
        if *section == "outbox" {
            sync_outbox = true;
            continue;
        }
        if *section == "seen" || section.starts_with("seen@") {
            sync_seen = true;
        }
        if let Some((collection, key)) = section.split_once('@') {
            let value = scout_state_record(state, collection, key)?;
            let mut value = value;
            strip_scout_historical_paths(&mut value);
            changes.insert(format!("{collection}@{key}"), value);
        } else {
            let mut value = scout_state_section(state, section)?;
            strip_scout_historical_paths(&mut value);
            changes.insert((*section).to_owned(), value);
        }
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    let mut connection = rusqlite::Connection::open(path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    connection.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;\
         CREATE TABLE IF NOT EXISTS scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
         CREATE INDEX IF NOT EXISTS scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';\
         CREATE INDEX IF NOT EXISTS scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';\
         CREATE INDEX IF NOT EXISTS scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';\
         CREATE TABLE IF NOT EXISTS scout_configuration (id INTEGER PRIMARY KEY CHECK(id=1), strategies TEXT NOT NULL, max_active_samples INTEGER NOT NULL, max_active_positions INTEGER NOT NULL, max_sample_notional REAL NOT NULL, stop_loss_percent REAL NOT NULL, take_profit_percent REAL NOT NULL);\
         CREATE TABLE IF NOT EXISTS scout_metadata (id INTEGER PRIMARY KEY CHECK(id=1), variant_rotation_cursor INTEGER NOT NULL, lifecycle_updated_at_ms INTEGER NOT NULL);",
    ).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let tx = connection
        .transaction()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let configuration = scout_state_section(state, "scout_configuration")?;
    sync_configuration(&tx, &configuration)?;
    sync_metadata(&tx, state)?;
    for (section, current) in &changes {
        if let Some((collection, key)) = section.split_once('@') {
            sync_record(&tx, collection, key, current)?;
        } else if matches!(
            section.as_str(),
            "scout_variant_rotation_cursor"
                | "scout_lifecycle_updated_at_ms"
                | "scout_configuration"
        ) {
            continue;
        } else if section == "seen" {
            sync_record_array(&tx, section, current, true)?;
        } else if section != "scout_configuration" {
            sync_record_map(&tx, section, current)?;
        }
    }
    if sync_outbox {
        sync_outbox_delta(&tx, &state.outbox)?;
    }
    if sync_seen {
        tx.execute(
            "DELETE FROM scout_records WHERE collection='seen' AND record_key IN (SELECT record_key FROM scout_records WHERE collection='seen' ORDER BY record_key LIMIT MAX(0, (SELECT COUNT(*) FROM scout_records WHERE collection='seen') - 100000))",
            [],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    tx.commit()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(())
}

/// Removes the append-only duplicate of Scout records from older worker
/// databases exactly once during worker startup. It contains historical
/// research/source replay only; current operational records, outbox receipts,
/// and active Scout state remain in `scout_records`.
fn retire_scout_source_history(path: &std::path::Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let connection = rusqlite::Connection::open(path).map_err(|error| error.to_string())?;
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;\
             DROP TRIGGER IF EXISTS scout_source_history_insert;\
             DROP TRIGGER IF EXISTS scout_source_history_update;\
             DROP TRIGGER IF EXISTS scout_source_history_delete;\
             DROP TRIGGER IF EXISTS scout_source_history_events_no_update;\
             DROP TRIGGER IF EXISTS scout_source_history_events_no_delete;\
             DROP TABLE IF EXISTS scout_source_history_events;\
             DROP TABLE IF EXISTS scout_source_history_metadata;\
             CREATE TABLE IF NOT EXISTS scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));\
             CREATE INDEX IF NOT EXISTS scout_instances_by_timestamp ON scout_records (CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key) WHERE collection='scout_instances';\
             CREATE INDEX IF NOT EXISTS scout_outcomes_by_evaluated_at ON scout_records (CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key) WHERE collection='outcomes';\
             CREATE INDEX IF NOT EXISTS scout_search_ledger_by_as_of ON scout_records (CAST(json_extract(payload, '$.as_of_timestamp_ms') AS INTEGER), record_key) WHERE collection='scout_search_ledger';\
             CREATE TABLE IF NOT EXISTS scout_configuration (id INTEGER PRIMARY KEY CHECK(id=1), strategies TEXT NOT NULL, max_active_samples INTEGER NOT NULL, max_active_positions INTEGER NOT NULL, max_sample_notional REAL NOT NULL, stop_loss_percent REAL NOT NULL, take_profit_percent REAL NOT NULL);\
             CREATE TABLE IF NOT EXISTS scout_metadata (id INTEGER PRIMARY KEY CHECK(id=1), variant_rotation_cursor INTEGER NOT NULL, lifecycle_updated_at_ms INTEGER NOT NULL);",
        )
        .map_err(|error| error.to_string())
}

fn sync_outbox_delta(
    tx: &rusqlite::Transaction<'_>,
    outbox: &[ScoutOutboxItem],
) -> Result<(), (StatusCode, String)> {
    let existing_count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM scout_records WHERE collection='outbox'",
            [],
            |row| row.get(0),
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let existing_count = existing_count.max(0) as usize;
    if outbox.len() < existing_count {
        let remove_count = existing_count - outbox.len();
        let oldest_keys = {
            let mut statement = tx
                .prepare("SELECT record_key FROM scout_records WHERE collection='outbox' ORDER BY record_key LIMIT ?1")
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            statement
                .query_map([remove_count as i64], |row| row.get::<_, String>(0))
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
        };
        for key in oldest_keys {
            tx.execute(
                "DELETE FROM scout_records WHERE collection='outbox' AND record_key=?1",
                [key],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
    } else if outbox.len() > existing_count {
        let mut next_key: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(CAST(record_key AS INTEGER)), -1) + 1 FROM scout_records WHERE collection='outbox'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        for item in &outbox[existing_count..] {
            let mut value = serde_json::to_value(item)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            strip_scout_historical_paths(&mut value);
            let payload = serde_json::to_string(&value)
                .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            tx.execute(
                "INSERT INTO scout_records(collection,record_key,payload) VALUES('outbox',?1,?2)",
                rusqlite::params![format!("{next_key:020}"), payload],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
            next_key += 1;
        }
    }
    Ok(())
}

fn persist_scout_outbox_order(
    path: &std::path::Path,
    outbox: &[ScoutOutboxItem],
) -> Result<(), (StatusCode, String)> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    let mut connection = rusqlite::Connection::open(path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    connection
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS scout_records (collection TEXT NOT NULL, record_key TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(collection, record_key));",
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    let tx = connection
        .transaction()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    tx.execute("DELETE FROM scout_records WHERE collection='outbox'", [])
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    for (index, item) in outbox.iter().enumerate() {
        let mut value = serde_json::to_value(item)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        strip_scout_historical_paths(&mut value);
        let payload = serde_json::to_string(&value)
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        tx.execute(
            "INSERT INTO scout_records(collection,record_key,payload) VALUES('outbox',?1,?2)",
            rusqlite::params![format!("{index:020}"), payload],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    tx.commit()
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn scout_state_record(
    state: &PersistedState,
    collection: &str,
    key: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let value = match collection {
        "scout_plan_results" => state
            .scout_plan_results
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_search_ledger" => state
            .scout_search_ledger
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_instances" => state
            .scout_instances
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_market_observations" => state
            .scout_market_observations
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_pending_samples" => state
            .scout_pending_samples
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_sample_at_ms" => state
            .scout_sample_at_ms
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_plan_profiles" => state
            .scout_plan_profiles
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_active_audits" => state
            .scout_active_audits
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_sample_active_scenarios" => state
            .scout_sample_active_scenarios
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "scout_observation_results" => state
            .scout_observation_results
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "outcomes" => state
            .outcomes
            .get(key)
            .map(serde_json::to_value)
            .transpose(),
        "pairs" => state.pairs.get(key).map(serde_json::to_value).transpose(),
        "seen" => Ok(state
            .seen
            .contains(key)
            .then(|| serde_json::Value::String(key.to_owned()))),
        _ => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("unknown Scout persistence record collection {collection}"),
            ));
        }
    };
    value
        .map(Option::unwrap_or_default)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn scout_state_section(
    state: &PersistedState,
    section: &str,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let value = match section {
        "scout_configuration" => serde_json::to_value(&state.scout_configuration),
        "scout_variant_rotation_cursor" => {
            serde_json::to_value(state.scout_variant_rotation_cursor)
        }
        "scout_lifecycle_updated_at_ms" => {
            serde_json::to_value(state.scout_lifecycle_updated_at_ms)
        }
        "seen" => serde_json::to_value(&state.seen),
        "outcomes" => serde_json::to_value(&state.outcomes),
        "scout_instances" => serde_json::to_value(&state.scout_instances),
        "scout_market_observations" => serde_json::to_value(&state.scout_market_observations),
        "pairs" => serde_json::to_value(&state.pairs),
        "outbox" => serde_json::to_value(&state.outbox),
        "scout_sample_at_ms" => serde_json::to_value(&state.scout_sample_at_ms),
        "scout_sample_active_scenarios" => {
            serde_json::to_value(&state.scout_sample_active_scenarios)
        }
        "scout_plan_profiles" => serde_json::to_value(&state.scout_plan_profiles),
        "scout_plan_results" => serde_json::to_value(&state.scout_plan_results),
        "scout_pending_samples" => serde_json::to_value(&state.scout_pending_samples),
        "scout_observation_results" => serde_json::to_value(&state.scout_observation_results),
        "scout_active_audits" => serde_json::to_value(&state.scout_active_audits),
        "scout_learning_profiles" => serde_json::to_value(&state.scout_learning_profiles),
        _ if section.starts_with("scout_plan_results@") => {
            let key = section
                .split_once('@')
                .map(|(_, key)| key)
                .unwrap_or_default();
            state
                .scout_plan_results
                .get(key)
                .map(serde_json::to_value)
                .transpose()
                .map(|value| value.unwrap_or(serde_json::Value::Null))
        }
        _ => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("unknown Scout persistence section {section}"),
            ));
        }
    };
    value.map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn sync_configuration(
    tx: &rusqlite::Transaction<'_>,
    current: &serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    let config = current;
    let strategies = serde_json::to_string(&config["strategies"])
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    tx.execute(
        "INSERT INTO scout_configuration VALUES(1, ?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(id) DO UPDATE SET strategies=excluded.strategies, max_active_samples=excluded.max_active_samples, max_active_positions=excluded.max_active_positions, max_sample_notional=excluded.max_sample_notional, stop_loss_percent=excluded.stop_loss_percent, take_profit_percent=excluded.take_profit_percent WHERE scout_configuration.strategies IS NOT excluded.strategies OR scout_configuration.max_active_samples IS NOT excluded.max_active_samples OR scout_configuration.max_active_positions IS NOT excluded.max_active_positions OR scout_configuration.max_sample_notional IS NOT excluded.max_sample_notional OR scout_configuration.stop_loss_percent IS NOT excluded.stop_loss_percent OR scout_configuration.take_profit_percent IS NOT excluded.take_profit_percent",
        rusqlite::params![strategies, config["max_active_samples"].as_u64().unwrap_or_default() as i64, config["max_active_positions"].as_u64().unwrap_or_default() as i64, config["max_sample_notional"].as_f64().unwrap_or_default(), config["stop_loss_percent"].as_f64().unwrap_or_default(), config["take_profit_percent"].as_f64().unwrap_or_default()],
    ).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(())
}

fn sync_metadata(
    tx: &rusqlite::Transaction<'_>,
    state: &PersistedState,
) -> Result<(), (StatusCode, String)> {
    let cursor = state.scout_variant_rotation_cursor;
    let lifecycle = state.scout_lifecycle_updated_at_ms;
    tx.execute(
        "INSERT INTO scout_metadata VALUES(1, ?1, ?2) ON CONFLICT(id) DO UPDATE SET variant_rotation_cursor=excluded.variant_rotation_cursor, lifecycle_updated_at_ms=excluded.lifecycle_updated_at_ms WHERE scout_metadata.variant_rotation_cursor IS NOT excluded.variant_rotation_cursor OR scout_metadata.lifecycle_updated_at_ms IS NOT excluded.lifecycle_updated_at_ms",
        rusqlite::params![cursor as i64, lifecycle as i64],
    ).map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    Ok(())
}

fn sync_record(
    tx: &rusqlite::Transaction<'_>,
    collection: &str,
    key: &str,
    current: &serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    if current.is_null() && collection == "scout_search_ledger" {
        // Search history is append-only; cache eviction must never delete it.
    } else if current.is_null() {
        tx.execute(
            "DELETE FROM scout_records WHERE collection=?1 AND record_key=?2",
            rusqlite::params![collection, key],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    } else {
        if collection == "scout_search_ledger" {
            tx.execute(
                "INSERT OR IGNORE INTO scout_records(collection,record_key,payload) VALUES(?1,?2,?3)",
                rusqlite::params![collection, key, current.to_string()],
            )
        } else {
            tx.execute("INSERT INTO scout_records(collection,record_key,payload) VALUES(?1,?2,?3) ON CONFLICT(collection,record_key) DO UPDATE SET payload=excluded.payload", rusqlite::params![collection, key, current.to_string()])
        }
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    Ok(())
}

fn sync_record_map(
    tx: &rusqlite::Transaction<'_>,
    collection: &str,
    current: &serde_json::Value,
) -> Result<(), (StatusCode, String)> {
    let entries = current.as_object();
    let existing = {
        let mut statement = tx
            .prepare("SELECT record_key FROM scout_records WHERE collection=?1")
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        statement
            .query_map([collection], |row| row.get::<_, String>(0))
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .collect::<Result<BTreeSet<_>, _>>()
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
    };
    if let Some(entries) = entries {
        for (key, payload) in entries {
            tx.execute("INSERT INTO scout_records(collection,record_key,payload) VALUES(?1,?2,?3) ON CONFLICT(collection,record_key) DO UPDATE SET payload=excluded.payload WHERE scout_records.payload IS NOT excluded.payload", rusqlite::params![collection, key, payload.to_string()])
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
    }
    if let Some(entries) = entries {
        for key in existing.iter().filter(|key| !entries.contains_key(*key)) {
            tx.execute(
                "DELETE FROM scout_records WHERE collection=?1 AND record_key=?2",
                rusqlite::params![collection, key],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
    } else {
        tx.execute(
            "DELETE FROM scout_records WHERE collection=?1",
            [collection],
        )
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    }
    Ok(())
}

fn sync_record_array(
    tx: &rusqlite::Transaction<'_>,
    collection: &str,
    current: &serde_json::Value,
    keyed_by_value: bool,
) -> Result<(), (StatusCode, String)> {
    tx.execute(
        "DELETE FROM scout_records WHERE collection=?1",
        [collection],
    )
    .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    if let Some(items) = current.as_array() {
        for (index, payload) in items.iter().enumerate() {
            let key = if keyed_by_value {
                payload.as_str().unwrap_or_default().to_owned()
            } else {
                format!("{index:020}")
            };
            let serialized = if keyed_by_value {
                "null".to_owned()
            } else {
                payload.to_string()
            };
            tx.execute(
                "INSERT INTO scout_records(collection,record_key,payload) VALUES(?1,?2,?3)",
                rusqlite::params![collection, key, serialized],
            )
            .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
        }
    }
    Ok(())
}

fn open_scout_read_connection(path: &std::path::Path) -> anyhow::Result<rusqlite::Connection> {
    let connection = rusqlite::Connection::open(path)?;
    // Full-history JSON ordering must spill to disk instead of retaining a
    // sorter proportional to the entire Scout database in each worker.
    connection
        .execute_batch("PRAGMA temp_store=FILE; PRAGMA cache_size=-4096; PRAGMA mmap_size=0;")?;
    Ok(connection)
}

fn load_scout_state(path: &std::path::Path) -> anyhow::Result<PersistedState> {
    // Startup hydrates only bounded runtime caches and restart-critical state.
    // Decode each persisted record directly into its final collection. Building
    // one giant serde_json::Value tree first duplicated the full database in
    // memory during startup (and again while converting that tree into state).
    // The offline importer still uses load_scout_state_value when it needs a
    // whole-file transformation; runtime workers do not.
    let connection = open_scout_read_connection(path)?;
    let config = connection.query_row(
        "SELECT strategies, max_active_samples, max_active_positions, max_sample_notional, stop_loss_percent, take_profit_percent FROM scout_configuration WHERE id=1",
        [],
        |row| Ok(serde_json::json!({
            "strategies": serde_json::from_str::<Vec<String>>(&row.get::<_, String>(0)?).unwrap_or_default(),
            "max_active_samples": row.get::<_, i64>(1)?,
            "max_active_positions": row.get::<_, i64>(2)?,
            "max_sample_notional": row.get::<_, f64>(3)?,
            "stop_loss_percent": row.get::<_, f64>(4)?,
            "take_profit_percent": row.get::<_, f64>(5)?,
        })),
    )?;
    let (cursor, lifecycle): (i64, i64) = connection.query_row(
        "SELECT variant_rotation_cursor, lifecycle_updated_at_ms FROM scout_metadata WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let mut state = PersistedState {
        scout_configuration: serde_json::from_value(config)?,
        scout_variant_rotation_cursor: cursor.max(0) as usize,
        scout_lifecycle_updated_at_ms: lifecycle.max(0) as u64,
        ..PersistedState::default()
    };
    // Seen IDs are an exact SQLite-backed set. Loading up to 100k string keys
    // into runtime state duplicated memory without helping membership checks.
    state.outcomes = load_recent_scout_outcomes(&connection)?;
    state.scout_market_observations = load_scout_collection(
        &connection,
        "scout_market_observations",
        |_, payload| decode_scout_path_free(payload),
    )?;
    for observation in state.scout_market_observations.values_mut() {
        observation.continuity_uncertain = true;
    }
    // `scout_instances` in PersistedState is a bounded cache of recently
    // touched decisions. Older Scout research rows are intentionally retired.
    state.pairs = load_scout_collection(&connection, "pairs", |_, payload| {
        decode_scout_path_free(payload)
    })?;
    let (outbox, legacy_outbox_paths_found) = load_scout_outbox(&connection)?;
    state.outbox = outbox;
    state.scout_sample_at_ms =
        load_scout_collection(&connection, "scout_sample_at_ms", |_, payload| {
            decode_scout_path_free(payload)
        })?;
    state.scout_sample_active_scenarios = load_scout_collection(
        &connection,
        "scout_sample_active_scenarios",
        |_, payload| decode_scout_path_free(payload),
    )?;
    state.scout_plan_profiles =
        load_scout_collection(&connection, "scout_plan_profiles", |_, payload| {
            decode_scout_path_free(payload)
        })?;
    state.scout_plan_results = load_recent_scout_map(
        &connection,
        "scout_plan_results",
        MAX_CACHED_SCOUT_PLAN_RESULTS,
        |payload| decode_scout_path_free(payload),
    )?;
    state.scout_search_ledger = load_recent_scout_map(
        &connection,
        "scout_search_ledger",
        MAX_CACHED_SCOUT_SEARCH_LEDGER,
        |payload| decode_scout_path_free(payload),
    )?;
    state.scout_pending_samples =
        load_scout_collection(&connection, "scout_pending_samples", |_, payload| {
            decode_scout_path_free(payload)
        })?;
    state.scout_observation_results =
        load_scout_collection(&connection, "scout_observation_results", |_, payload| {
            decode_scout_path_free(payload)
        })?;
    state.scout_active_audits = load_recent_active_audits(&connection)?;
    let learning_profiles = load_scout_collection(
        &connection,
        "scout_learning_profiles",
        |_, payload| decode_scout_path_free(payload),
    )?;
    if let Err(error) =
        validate_scout_learning_profile_versions(&BTreeMap::new(), &learning_profiles)
    {
        eprintln!("WARN ignoring invalid persisted Scout Learning profiles: {error}");
    } else {
        state.scout_learning_profiles = learning_profiles;
    }
    trim_active_scout_audits(&mut state);
    drop(connection);
    if legacy_outbox_paths_found {
        // A prior version sanitized outbox rows in memory but left unchanged
        // rows on disk. Rewrite only when a legacy path field was actually
        // present. The serializer preserves each durable event ID and the
        // queue's exact relative delivery order.
        persist_scout_outbox_order(path, &state.outbox)
            .map_err(|(_, error)| anyhow::anyhow!(error))?;
        eprintln!("INFO Scout startup removed legacy historical-path payloads from durable outbox");
    }
    eprintln!(
        "INFO Strategy Scout hydration: outcomes={} (limit {}), plan_results={} (limit {}), active_audits={} groups/{} rows (limits {}/{}), pairs={}, outbox={}, pending_samples={}, observation_results={}",
        state.outcomes.len(),
        MAX_CACHED_SCOUT_OUTCOMES,
        state.scout_plan_results.len(),
        MAX_CACHED_SCOUT_PLAN_RESULTS,
        state.scout_active_audits.len(),
        state
            .scout_active_audits
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        MAX_ACTIVE_SCOUT_AUDIT_GROUPS,
        MAX_ACTIVE_SCOUT_AUDITS,
        state.pairs.len(),
        state.outbox.len(),
        state.scout_pending_samples.len(),
        state.scout_observation_results.len()
    );
    Ok(state)
}

#[cfg(all(test, target_os = "linux"))]
mod scout_state_startup_tests {
    use super::*;

    #[test]
    fn persisted_scout_profiles_reject_stale_or_invalid_versions() {
        let kind = strategies::Strategy::LiveMomentum;
        let parameters = kind
            .parameter_specs()
            .into_iter()
            .map(|spec| (spec.key, spec.default))
            .collect::<BTreeMap<_, _>>();
        let profile = |version| {
            serde_json::json!({
                "symbol":"BTC-USDT",
                "strategy":kind.as_str(),
                "version":version,
                "profile_id":strategies::profile_id("BTC-USDT", kind.as_str(), &parameters),
                "parameters":parameters,
                "learning_samples":0,
                "positive_samples":0,
                "realized_pnl":0.0
            })
        };
        let prior = BTreeMap::from([(
            "BTC-USDT".to_owned(),
            serde_json::json!({"profiles":[profile(4)]}),
        )]);
        let fresh = BTreeMap::from([(
            "BTC-USDT".to_owned(),
            serde_json::json!({"profiles":[profile(5)]}),
        )]);
        let stale = BTreeMap::from([(
            "BTC-USDT".to_owned(),
            serde_json::json!({"profiles":[profile(3)]}),
        )]);
        assert!(validate_scout_learning_profile_versions(&prior, &fresh).is_ok());
        assert!(validate_scout_learning_profile_versions(&prior, &stale).is_err());

        let invalid = BTreeMap::from([(
            "BTC-USDT".to_owned(),
            serde_json::json!({"profiles":[{"symbol":"BTC-USDT","strategy":"live-momentum","version":6,"profile_id":"wrong","parameters":parameters}]}),
        )]);
        assert!(validate_scout_learning_profile_versions(&prior, &invalid).is_err());
    }

    fn thread_read_chars() -> u64 {
        std::fs::read_to_string("/proc/thread-self/io")
            .expect("read thread I/O counters")
            .lines()
            .find_map(|line| {
                line.strip_prefix("rchar:")
                    .and_then(|value| value.trim().parse().ok())
            })
            .expect("process rchar counter")
    }

    #[test]
    fn scout_state_startup_does_not_read_unhydrated_collection_payloads() {
        const UNUSED_PAYLOAD_BYTES: usize = 8 * 1024 * 1024;
        const MAX_STARTUP_READ_BYTES: u64 = 4 * 1024 * 1024;

        let path = std::env::temp_dir().join(format!(
            "scout-state-startup-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let initial_state = PersistedState::default();
        persist_scout_state(&path, &initial_state, &[])
            .expect("create minimal Scout state database");
        rusqlite::Connection::open(&path)
            .expect("open Scout state database")
            .execute(
                "INSERT INTO scout_records(collection, record_key, payload) VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    "unhydrated_payload_fixture",
                    "large-record",
                    "x".repeat(UNUSED_PAYLOAD_BYTES)
                ],
            )
            .expect("insert large payload outside startup hydration collections");

        let reads_before = thread_read_chars();
        let loaded = load_scout_state(&path).expect("load bounded Scout runtime state");
        let bytes_read = thread_read_chars().saturating_sub(reads_before);

        for suffix in ["", "-wal", "-shm"] {
            let database_path = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            let _ = std::fs::remove_file(database_path);
        }

        assert!(loaded.scout_search_ledger.is_empty());
        assert!(
            bytes_read < MAX_STARTUP_READ_BYTES,
            "Scout startup read {bytes_read} bytes while the unhydrated payload is {UNUSED_PAYLOAD_BYTES} bytes"
        );
    }

    #[test]
    fn scout_persistence_retires_duplicate_source_history_and_never_recreates_it() {
        let path = std::env::temp_dir().join(format!(
            "scout-source-history-retirement-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE scout_records(collection TEXT NOT NULL,record_key TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(collection,record_key));\
                 CREATE TABLE scout_source_history_metadata(id INTEGER PRIMARY KEY,source_epoch TEXT,initialized_at_ms INTEGER,untracked_legacy_records INTEGER);\
                 CREATE TABLE scout_source_history_events(source_cursor INTEGER PRIMARY KEY,collection TEXT,record_key TEXT,operation TEXT,payload TEXT);\
                 CREATE TRIGGER scout_source_history_insert AFTER INSERT ON scout_records BEGIN INSERT INTO scout_source_history_events(collection,record_key,operation,payload) VALUES(NEW.collection,NEW.record_key,'insert',NEW.payload); END;\
                 INSERT INTO scout_records VALUES('outcomes','old','{\"quote_path\":[1]}');\
                 INSERT INTO scout_source_history_events VALUES(99,'outcomes','old','insert','{\"quote_path\":[1]}');",
            )
            .unwrap();
        drop(connection);

        let mut state = PersistedState::default();
        state.scout_active_audits.insert(
            "audit-1".to_owned(),
            vec![serde_json::json!({"source_record_id":"record-1","mfe_percent":1.2,"quote_path":[1,2]})],
        );
        retire_scout_source_history(&path).expect("startup retires legacy source history");
        persist_scout_state(&path, &state, &["scout_active_audits"])
            .expect("persist path-free runtime state");

        let connection = rusqlite::Connection::open(&path).unwrap();
        let retired_objects: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'scout_source_history%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(retired_objects, 0, "source-history schema must be deleted");
        let persisted_audit: String = connection
            .query_row(
                "SELECT payload FROM scout_records WHERE collection='scout_active_audits' AND record_key='audit-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(persisted_audit.contains("record-1"));
        assert!(persisted_audit.contains("1.2"));
        assert!(!persisted_audit.contains("quote_path"));
        connection
            .execute(
                "INSERT INTO scout_records(collection,record_key,payload) VALUES('outcomes','new','{}')",
                [],
            )
            .unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'scout_source_history%'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap(),
            0,
            "subsequent writes must not recreate source-history objects"
        );
        drop(connection);
        for suffix in ["", "-wal", "-shm"] {
            let database_path = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            let _ = std::fs::remove_file(database_path);
        }
    }

    #[test]
    fn startup_rewrites_legacy_outbox_paths_without_changing_event_identity_or_order() {
        let path = std::env::temp_dir().join(format!(
            "scout-outbox-path-retirement-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        persist_scout_state(&path, &PersistedState::default(), &[])
            .expect("create Scout database");

        let make_legacy_item = |event_id: &str| {
            let event = FeedbackEvent::ScoutOutcome {
                event_id: event_id.to_owned(),
                observed_at_ms: 123,
                source_insight_event_id: Some("insight-source-7".into()),
                learning_context: Some("context".into()),
                market_regime: Some("mixed".into()),
                symbol: "BTC-USDT".into(),
                strategy: "momentum".into(),
                source_profile_id: Some("profile-source".into()),
                source_profile_version: Some(4),
                horizon_seconds: Some(300),
                structure_attribution: None,
                structure_policy_reference: None,
                structure_evidence_disposition: None,
                structure_observation: None,
                structure_observation_disposition: None,
                executable_arm_evidence: None,
                profile_id: "candidate-profile".into(),
                parameters: BTreeMap::new(),
                baseline_parameters: BTreeMap::new(),
                comparison: strategies::ScoutComparisonMetadata::Independent,
                specs: Vec::new(),
                net_return_percent: 0.25,
            };
            let mut value = serde_json::to_value(ScoutOutboxItem::Learning(event)).unwrap();
            value["payload"]["historical_quotes"] = serde_json::json!([
                {"timestamp": 100, "price": 1.0},
                {"timestamp": 200, "price": 2.0}
            ]);
            serde_json::to_string(&value).unwrap()
        };
        {
            let connection = rusqlite::Connection::open(&path).unwrap();
            connection
                .execute(
                    "INSERT INTO scout_records(collection,record_key,payload) VALUES('outbox',?1,?2),('outbox',?3,?4)",
                    rusqlite::params![
                        "00000000000000000010",
                        make_legacy_item("event-second"),
                        "00000000000000000020",
                        make_legacy_item("event-third"),
                    ],
                )
                .unwrap();
        }

        let loaded = load_scout_state(&path).expect("load and migrate legacy outbox");
        let event_ids = loaded
            .outbox
            .iter()
            .map(|item| match item {
                ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome { event_id, .. }) => {
                    event_id.clone()
                }
                other => panic!("unexpected event in test outbox: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(event_ids, ["event-second", "event-third"]);

        let connection = rusqlite::Connection::open(&path).unwrap();
        let payloads = connection
            .prepare("SELECT payload FROM scout_records WHERE collection='outbox' ORDER BY record_key")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(payloads.len(), 2);
        assert!(payloads.iter().all(|payload| !payload.contains("historical_quotes")));
        drop(connection);

        let restarted = load_scout_state(&path).expect("recover migrated outbox after restart");
        let restarted_ids = restarted
            .outbox
            .iter()
            .map(|item| match item {
                ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome { event_id, .. }) => {
                    event_id.clone()
                }
                other => panic!("unexpected restarted event: {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(restarted_ids, event_ids);

        for suffix in ["", "-wal", "-shm"] {
            let database_path = std::path::PathBuf::from(format!("{}{suffix}", path.display()));
            let _ = std::fs::remove_file(database_path);
        }
    }

    // The SQLite rebuild migration is covered by the offline Python tests.

}

const MAX_CACHED_SCOUT_OUTCOMES: usize = 4_096;
const MAX_CACHED_SCOUT_PLAN_RESULTS: usize = 32;
const MAX_CACHED_SCOUT_SEARCH_LEDGER: usize = 32;

fn load_recent_scout_outcomes(
    connection: &rusqlite::Connection,
) -> anyhow::Result<BTreeMap<String, ScoutOutcomeRequest>> {
    crate::worker_metrics::measure_scout_sql("scout.sql.287d4865a3bd5e1f11b8", || {
        let mut statement = connection.prepare(
            "SELECT record_key, payload FROM scout_records WHERE collection='outcomes' ORDER BY CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER) DESC, record_key DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([MAX_CACHED_SCOUT_OUTCOMES as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut values = BTreeMap::new();
        let mut count = 0;
        for row in rows {
            let (key, payload) = row?;
            values.insert(key, decode_scout_path_free(&payload)?);
            count += 1;
        }
        Ok((values, count))
    })
}

fn load_recent_scout_map<T>(
    connection: &rusqlite::Connection,
    collection: &str,
    limit: usize,
    mut decode: impl FnMut(&str) -> anyhow::Result<T>,
) -> anyhow::Result<BTreeMap<String, T>> {
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records WHERE collection=?1 ORDER BY record_key DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(rusqlite::params![collection, limit as i64], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut values = BTreeMap::new();
    for row in rows {
        let (key, payload) = row?;
        values.insert(key, decode(&payload)?);
    }
    Ok(values)
}

fn decode_scout_path_free<T: serde::de::DeserializeOwned>(payload: &str) -> anyhow::Result<T> {
    let mut value: serde_json::Value = serde_json::from_str(payload)?;
    strip_scout_historical_paths(&mut value);
    Ok(serde_json::from_value(value)?)
}

fn load_scout_outbox(
    connection: &rusqlite::Connection,
) -> anyhow::Result<(Vec<ScoutOutboxItem>, bool)> {
    let mut statement = connection.prepare(
        "SELECT payload FROM scout_records WHERE collection='outbox' ORDER BY record_key",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut outbox = Vec::new();
    let mut legacy_paths_found = false;
    for row in rows {
        let payload = row?;
        let mut value: serde_json::Value = serde_json::from_str(&payload)?;
        let original = value.clone();
        strip_scout_historical_paths(&mut value);
        legacy_paths_found |= value != original;
        outbox.push(serde_json::from_value(value)?);
    }
    Ok((outbox, legacy_paths_found))
}

fn load_recent_active_audits(
    connection: &rusqlite::Connection,
) -> anyhow::Result<BTreeMap<String, Vec<serde_json::Value>>> {
    crate::worker_metrics::measure_scout_sql("scout.sql.261427321291d333ed69", || {
        let mut statement = connection.prepare(
            "SELECT record_key, payload FROM scout_records WHERE collection='scout_active_audits' ORDER BY (SELECT MAX(CAST(json_extract(audit.value, '$.timestamp') AS INTEGER)) FROM json_each(scout_records.payload) AS audit) DESC, record_key DESC LIMIT ?1",
        )?;
        let rows = statement.query_map([MAX_ACTIVE_SCOUT_AUDIT_GROUPS as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut values = BTreeMap::new();
        let mut count = 0;
        for row in rows {
            let (key, payload) = row?;
            values.insert(key, decode_scout_path_free(&payload)?);
            count += 1;
        }
        Ok((values, count))
    })
}

fn load_scout_record<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    collection: &str,
    key: &str,
) -> anyhow::Result<Option<T>> {
    if !path.exists() {
        return Ok(None);
    }
    let connection = open_scout_read_connection(path)?;
    connection
        .query_row(
            "SELECT payload FROM scout_records WHERE collection=?1 AND record_key=?2",
            rusqlite::params![collection, key],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|payload| decode_scout_path_free(&payload))
        .transpose()
}

fn load_scout_outcomes_since(
    path: &std::path::Path,
    since_ms: u64,
) -> anyhow::Result<Vec<ScoutOutcomeRequest>> {
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT payload FROM scout_records WHERE collection='outcomes' AND CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER)>=?1 ORDER BY CAST(json_extract(payload, '$.evaluated_timestamp_ms') AS INTEGER), record_key",
    )?;
    let rows = statement.query_map([since_ms as i64], |row| row.get::<_, String>(0))?;
    rows.map(|row| decode_scout_path_free(&row?)).collect()
}

fn load_scout_collection<T>(
    connection: &rusqlite::Connection,
    collection: &str,
    mut decode: impl FnMut(&str, &str) -> anyhow::Result<T>,
) -> anyhow::Result<BTreeMap<String, T>> {
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records WHERE collection=?1 ORDER BY record_key",
    )?;
    let rows = statement.query_map([collection], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut values = BTreeMap::new();
    for row in rows {
        let (key, payload) = row?;
        values.insert(key.clone(), decode(&key, &payload)?);
    }
    Ok(values)
}

const MAX_CACHED_SCOUT_INSTANCES: usize = 4_096;

fn cache_scout_instance(state: &mut PersistedState, key: &str, instance: serde_json::Value) {
    let instance = compact_scout_instance(&instance);
    state
        .scout_instances
        .insert(key.to_owned(), instance.clone());
    remove_portfolio_instance_index_entry_by_id(state, key);
    add_portfolio_instance_index_entry(state, key, &instance);
    trim_scout_instance_cache(state);
}

// Cache eviction removes only the full JSON value. Compact portfolio evidence
// remains indexed separately and all history remains in SQLite.
fn trim_scout_instance_cache(state: &mut PersistedState) {
    while state.scout_instances.len() > MAX_CACHED_SCOUT_INSTANCES {
        let oldest = state
            .scout_instances
            .iter()
            .min_by_key(|(id, value)| {
                (
                    value["timestamp"].as_u64().unwrap_or_default(),
                    (*id).clone(),
                )
            })
            .map(|(id, _)| id.clone());
        let Some(oldest) = oldest else { break };
        state.scout_instances.remove(&oldest);
    }
}

fn load_scout_instance(
    path: &std::path::Path,
    decision_id: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    let connection = open_scout_read_connection(path)?;
    connection
        .query_row(
            "SELECT payload FROM scout_records WHERE collection='scout_instances' AND record_key=?1",
            [decision_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|payload| serde_json::from_str(&payload).map_err(Into::into))
        .transpose()
}

fn ensure_scout_instance_loaded(
    state: &mut PersistedState,
    path: &std::path::Path,
    decision_id: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    if let Some(instance) = state.scout_instances.get(decision_id) {
        return Ok(Some(instance.clone()));
    }
    let Some(instance) = load_scout_instance(path, decision_id)? else {
        return Ok(None);
    };
    cache_scout_instance(state, decision_id, instance.clone());
    Ok(Some(instance))
}

fn load_scout_instances_since(
    path: &std::path::Path,
    since_ms: u64,
) -> anyhow::Result<BTreeMap<String, serde_json::Value>> {
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records WHERE collection='scout_instances' AND CAST(json_extract(payload, '$.timestamp') AS INTEGER)>=?1 ORDER BY CAST(json_extract(payload, '$.timestamp') AS INTEGER), record_key",
    )?;
    let rows = statement.query_map([since_ms as i64], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut instances = BTreeMap::new();
    for row in rows {
        let (key, payload) = row?;
        let instance: serde_json::Value = serde_json::from_str(&payload)?;
        instances.insert(key, instance);
    }
    Ok(instances)
}

fn rebuild_portfolio_instance_index_from_db(
    path: &std::path::Path,
    state: &mut PersistedState,
) -> anyhow::Result<()> {
    let connection = open_scout_read_connection(path)?;
    let mut statement = connection.prepare(
        "SELECT record_key, payload FROM scout_records WHERE collection='scout_instances' ORDER BY CAST(json_extract(payload, '$.timestamp') AS INTEGER) DESC, record_key DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([MAX_CACHED_SCOUT_INSTANCES as i64], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut rebuilt = BTreeMap::<String, Vec<PortfolioInstanceEvidence>>::new();
    for row in rows {
        let (decision_id, payload) = row?;
        let instance: serde_json::Value = serde_json::from_str(&payload)?;
        if let Some((group, evidence)) = portfolio_instance_entry(&decision_id, &instance) {
            rebuilt.entry(group).or_default().push(evidence);
        }
    }
    for instances in rebuilt.values_mut() {
        instances.sort_by(|left, right| {
            left.timestamp_ms
                .cmp(&right.timestamp_ms)
                .then_with(|| left.decision_id.cmp(&right.decision_id))
        });
    }
    *state
        .portfolio_instances_by_group
        .write()
        .unwrap_or_else(|error| error.into_inner()) = rebuilt;
    Ok(())
}

fn scout_record_exists(
    path: &std::path::Path,
    collection: &str,
    key: &str,
) -> Result<bool, (StatusCode, String)> {
    let connection = rusqlite::Connection::open(path)
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?;
    connection
        .query_row(
            "SELECT 1 FROM scout_records WHERE collection=?1 AND record_key=?2",
            rusqlite::params![collection, key],
            |_| Ok(()),
        )
        .optional()
        .map(|value| value.is_some())
        .map_err(|error| (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn load_scout_state_value(path: &std::path::Path) -> anyhow::Result<serde_json::Value> {
    let connection = rusqlite::Connection::open(path)?;
    let mut state = serde_json::Map::new();
    let configuration = connection.query_row(
        "SELECT strategies, max_active_samples, max_active_positions, max_sample_notional, stop_loss_percent, take_profit_percent FROM scout_configuration WHERE id=1", [],
        |row| Ok(serde_json::json!({"strategies": serde_json::from_str::<Vec<String>>(&row.get::<_, String>(0)?).unwrap_or_default(), "max_active_samples": row.get::<_, i64>(1)?, "max_active_positions": row.get::<_, i64>(2)?, "max_sample_notional": row.get::<_, f64>(3)?, "stop_loss_percent": row.get::<_, f64>(4)?, "take_profit_percent": row.get::<_, f64>(5)?})),
    )?;
    state.insert("scout_configuration".into(), configuration);
    let (cursor, lifecycle): (i64, i64) = connection.query_row(
        "SELECT variant_rotation_cursor, lifecycle_updated_at_ms FROM scout_metadata WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    state.insert(
        "scout_variant_rotation_cursor".into(),
        serde_json::json!(cursor),
    );
    state.insert(
        "scout_lifecycle_updated_at_ms".into(),
        serde_json::json!(lifecycle),
    );
    for collection in [
        "seen",
        "outcomes",
        "scout_instances",
        "pairs",
        "outbox",
        "scout_sample_at_ms",
        "scout_sample_active_scenarios",
        "scout_plan_profiles",
        "scout_plan_results",
        "scout_pending_samples",
        "scout_observation_results",
        "scout_active_audits",
        "scout_learning_profiles",
    ] {
        let mut statement = connection.prepare(
            "SELECT record_key, payload FROM scout_records WHERE collection=?1 ORDER BY record_key",
        )?;
        let rows = statement.query_map([collection], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        if collection == "seen" || collection == "outbox" {
            let mut values = Vec::new();
            for row in rows {
                let (key, payload) = row?;
                values.push(if collection == "seen" {
                    serde_json::Value::String(key)
                } else {
                    let mut value: serde_json::Value = serde_json::from_str(&payload)?;
                    strip_scout_historical_paths(&mut value);
                    value
                });
            }
            state.insert(collection.into(), serde_json::Value::Array(values));
        } else {
            let mut values = serde_json::Map::new();
            for row in rows {
                let (key, payload) = row?;
                let mut value: serde_json::Value = serde_json::from_str(&payload)?;
                strip_scout_historical_paths(&mut value);
                values.insert(key, value);
            }
            state.insert(collection.into(), serde_json::Value::Object(values));
        }
    }
    Ok(serde_json::Value::Object(state))
}

#[cfg(test)]
fn active_scout_registrations(state: &PersistedState) -> Vec<serde_json::Value> {
    state
        .scout_active_audits
        .values()
        .flatten()
        .filter_map(scout_registration)
        .collect()
}

const SCOUT_OUTBOX_ACK_BATCH_SIZE: usize = 64;
const SCOUT_OUTBOX_LOG_EVENT_ID_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScoutOutboxDisposition {
    Pending,
    Acknowledged,
    PermanentReject,
    Retryable,
}

impl ScoutOutboxDisposition {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Acknowledged => "acknowledged",
            Self::PermanentReject => "permanent_reject",
            Self::Retryable => "retryable",
        }
    }
}

#[derive(Clone, Debug)]
struct ScoutOutboxDispositionRecord {
    event_id: String,
    observed_at_ms: Option<u64>,
    disposition: ScoutOutboxDisposition,
    result_category: &'static str,
    status: Option<u16>,
}

// This describes Strategy's durable outbox decision only. An HTTP/RSocket 2xx
// is not reported as Learning acceptance or evidence gain.
fn scout_outbox_http_disposition(status: u16) -> ScoutOutboxDisposition {
    if status < 400 {
        ScoutOutboxDisposition::Acknowledged
    } else if (400..500).contains(&status)
        && status != StatusCode::REQUEST_TIMEOUT.as_u16()
        && status != StatusCode::TOO_MANY_REQUESTS.as_u16()
    {
        ScoutOutboxDisposition::PermanentReject
    } else {
        ScoutOutboxDisposition::Retryable
    }
}

fn scout_outbox_result_category(status: u16) -> &'static str {
    match status / 100 {
        2 => "rsocket_response_http_2xx",
        3 => "rsocket_response_http_3xx",
        4 if status == StatusCode::REQUEST_TIMEOUT.as_u16() => "rsocket_response_http_408",
        4 if status == StatusCode::TOO_MANY_REQUESTS.as_u16() => "rsocket_response_http_429",
        4 => "rsocket_response_http_4xx",
        5 => "rsocket_response_http_5xx",
        _ => "rsocket_response_http_other",
    }
}

fn scout_outbox_log_event_id(event_id: &str) -> String {
    event_id
        .chars()
        .filter(|character| !character.is_control())
        .take(SCOUT_OUTBOX_LOG_EVENT_ID_CHARS)
        .collect()
}

fn scout_outbox_disposition_record(
    item: &ScoutOutboxItem,
    disposition: ScoutOutboxDisposition,
    result_category: &'static str,
    status: Option<u16>,
) -> Option<ScoutOutboxDispositionRecord> {
    let (event_id, observed_at_ms) = match item {
        ScoutOutboxItem::Learning(event) => {
            let observed_at_ms = match event {
                FeedbackEvent::ScoutOutcome { observed_at_ms, .. }
                | FeedbackEvent::TradeOutcome { observed_at_ms, .. }
                | FeedbackEvent::MissedOpportunityCandidate { observed_at_ms, .. } => {
                    Some(*observed_at_ms)
                }
            };
            (feedback_event_id(event).to_owned(), observed_at_ms)
        }
        ScoutOutboxItem::Registration(registration) => (
            registration["decision_id"]
                .as_str()
                .or_else(|| registration["id"].as_str())
                .unwrap_or("unknown")
                .to_owned(),
            registration["timestamp"].as_u64(),
        ),
        ScoutOutboxItem::Audit(_) => return None,
    };
    Some(ScoutOutboxDispositionRecord {
        event_id: scout_outbox_log_event_id(&event_id),
        observed_at_ms,
        disposition,
        result_category,
        status,
    })
}

fn log_scout_outbox_disposition(
    record: &ScoutOutboxDispositionRecord,
    queue_depth: usize,
    now_ms: u64,
    persistence_result: &'static str,
) {
    let age_ms = record
        .observed_at_ms
        .map(|observed_at_ms| now_ms.saturating_sub(observed_at_ms).to_string())
        .unwrap_or_else(|| "unknown".into());
    let status = record
        .status
        .map(|status| status.to_string())
        .unwrap_or_else(|| "none".into());
    eprintln!(
        "INFO Scout outbox disposition: event_id={} disposition={} result_category={} status={} age_ms={} queue_depth={queue_depth} persistence_result={persistence_result}",
        record.event_id,
        record.disposition.as_str(),
        record.result_category,
        status,
        age_ms,
    );
}

async fn acknowledge_scout_outbox_with_dispositions(
    scout: &ScoutState,
    acknowledged: usize,
    dispositions: &mut Vec<Option<ScoutOutboxDispositionRecord>>,
) -> Result<(), (StatusCode, String)> {
    let result = acknowledge_scout_outbox(scout, acknowledged).await;
    let queue_depth = scout.data.lock().await.outbox.len();
    let now_ms = scout_now_ms();
    for record in dispositions.drain(..) {
        let Some(mut record) = record else {
            continue;
        };
        if result.is_err() {
            record.disposition = ScoutOutboxDisposition::Retryable;
        }
        log_scout_outbox_disposition(
            &record,
            queue_depth,
            now_ms,
            if result.is_err() {
                "failed"
            } else {
                "persisted"
            },
        );
    }
    result
}

#[cfg(test)]
mod scout_outbox_disposition_tests {
    use super::*;

    #[test]
    fn http_status_classification_matches_outbox_retention_policy() {
        assert_eq!(
            scout_outbox_http_disposition(200),
            ScoutOutboxDisposition::Acknowledged
        );
        assert_eq!(
            scout_outbox_http_disposition(399),
            ScoutOutboxDisposition::Acknowledged
        );
        assert_eq!(
            scout_outbox_http_disposition(400),
            ScoutOutboxDisposition::PermanentReject
        );
        assert_eq!(
            scout_outbox_http_disposition(408),
            ScoutOutboxDisposition::Retryable
        );
        assert_eq!(
            scout_outbox_http_disposition(429),
            ScoutOutboxDisposition::Retryable
        );
        assert_eq!(
            scout_outbox_http_disposition(500),
            ScoutOutboxDisposition::Retryable
        );
    }

    #[test]
    fn disposition_event_ids_are_bounded_and_single_line() {
        let event_id = format!("before\n{}after", "x".repeat(200));
        let logged = scout_outbox_log_event_id(&event_id);
        assert!(!logged.chars().any(char::is_control));
        assert_eq!(logged.chars().count(), SCOUT_OUTBOX_LOG_EVENT_ID_CHARS);
    }
}

#[cfg(test)]
mod rev_sfp_assignment_delivery_tests {
    // The local responder verifies Strategy's production RSocket route
    // envelope and receipt persistence only. It always returns no_order;
    // Paper/PM execution is exercised by the composed AutoTrader lifecycle.
    use super::*;
    use axum::{body::to_bytes, http::Request};
    use rsocket_rust_transport_websocket::WebsocketServerTransport;
    use serde_json::json;
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    static AUTO_TRADER_ENDPOINT_ENV_LOCK: Mutex<()> = Mutex::new(());
    static LEARNING_ENDPOINT_ENV_LOCK: Mutex<()> = Mutex::new(());

    struct AutoTraderEndpointOverride(Option<std::ffi::OsString>);

    impl AutoTraderEndpointOverride {
        fn set(url: &str) -> Self {
            let previous = std::env::var_os("AUTO_TRADER_RSOCKET_URL");
            // Environment mutation is isolated to this integration test and
            // guarded because the production route reads this variable.
            unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", url) };
            Self(previous)
        }
    }

    impl Drop for AutoTraderEndpointOverride {
        fn drop(&mut self) {
            match self.0.take() {
                Some(previous) => unsafe { std::env::set_var("AUTO_TRADER_RSOCKET_URL", previous) },
                None => unsafe { std::env::remove_var("AUTO_TRADER_RSOCKET_URL") },
            }
        }
    }

    struct LearningEndpointOverride(Option<std::ffi::OsString>);

    impl LearningEndpointOverride {
        fn set(url: &str) -> Self {
            let previous = std::env::var_os("LEARNING_RSOCKET_URL");
            unsafe { std::env::set_var("LEARNING_RSOCKET_URL", url) };
            Self(previous)
        }
    }

    impl Drop for LearningEndpointOverride {
        fn drop(&mut self) {
            match self.0.take() {
                Some(previous) => unsafe { std::env::set_var("LEARNING_RSOCKET_URL", previous) },
                None => unsafe { std::env::remove_var("LEARNING_RSOCKET_URL") },
            }
        }
    }

    #[derive(Clone)]
    struct AutoTraderAssignmentResponder {
        assignments: Arc<Mutex<Vec<strategies::ScoutCoordinatorRouteCommand>>>,
    }

    #[rsocket_rust::async_trait]
    impl RSocket for AutoTraderAssignmentResponder {
        async fn metadata_push(&self, _request: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("test AutoTrader endpoint requires request-response")
        }

        async fn fire_and_forget(&self, _request: Payload) -> rsocket_rust::Result<()> {
            anyhow::bail!("test AutoTrader endpoint requires request-response")
        }

        async fn request_response(
            &self,
            request: Payload,
        ) -> rsocket_rust::Result<Option<Payload>> {
            let envelope: strategies::ScoutCoordinatorRequest =
                serde_json::from_slice(request.data().expect("Strategy route sends request data"))
                    .expect("Strategy route sends the typed Scout coordinator envelope");
            let strategies::ScoutCoordinatorRequest::WorkerRoute(command) = envelope else {
                anyhow::bail!("expected Strategy service worker-route command")
            };
            if command.path == "/internal/scout-execution-assignment"
                && command.payload["sourceInsightEventId"] == "insights:event-revsfp-integration"
            {
                self.assignments
                    .lock()
                    .expect("test assignment sink mutex")
                    .push(command.clone());
            }
            let receipt_body = if command.path == "/internal/scout-execution-assignment" {
                json!({
                    "request_id": command.request_id.clone(),
                    "disposition": "no_order",
                    "reason": "local delivery endpoint records assignments without Paper execution",
                    "source_insight_event_id": command.payload["sourceInsightEventId"],
                    "opportunity_cluster_id": command.payload["opportunityClusterId"],
                    "family_id": command.payload["familyId"],
                    "comparison_id": command.payload["comparisonId"],
                    "paired_action_sha256": command.payload["pairedActionSha256"],
                    "arm_id": command.payload["armId"],
                    "arm_role": command.payload["armRole"],
                    "profile_id": command.payload["profileId"],
                    "profile_version": command.payload["profileVersion"],
                    "decision_time_ms": command.payload["decisionTimeMs"],
                    "action": command.payload["action"],
                    "reserved_notional_usd": 0.0,
                    "reserved_stop_risk_usd": 0.0
                })
            } else {
                json!({})
            };
            let response = strategies::ScoutCoordinatorResponse::WorkerRoute(
                strategies::ScoutCoordinatorRouteResult {
                    request_id: command.request_id,
                    status: 200,
                    body: receipt_body,
                },
            );
            Ok(Some(
                Payload::builder()
                    .set_data(serde_json::to_vec(&response).expect("serialize route response"))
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

    fn source_rev_sfp_audit(now_ms: u64) -> serde_json::Value {
        let parameters = BTreeMap::from([("lookback_bars".to_owned(), 20.0)]);
        let parameters_hash = strategies::StructureAttribution::parameters_sha256_for(&parameters);
        let parameters_hash = parameters_hash.strip_prefix("sha256:").unwrap().to_owned();
        let projection = strategies::StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "match".into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "continuous".into(),
            volume_status: "complete".into(),
            observed_at_ms: Some(now_ms),
            level: Some(100.0),
            sweep_extreme: Some(99.0),
            target_level: Some(102.0),
            atr_at_sweep: Some(2.0),
            penetration_atr: Some(0.2),
            occurred_at_ms: Some(now_ms.saturating_sub(3_000)),
            detected_at_ms: Some(now_ms.saturating_sub(2_000)),
            confirmed_at_ms: Some(now_ms.saturating_sub(1_000)),
            expiry_at_ms: Some(now_ms.saturating_add(60_000)),
            confirmation_bars: Some(2),
            opportunity_cluster_id: Some("op1-0123456789abcdef0123456789abcdef".into()),
            catalogue_id: Some("REV-SFP".into()),
            opportunity_identity_version: Some(1),
            detector_version: Some("REV-SFP:v1".into()),
            variant_id: Some("reclaim-close".into()),
            parameters_sha256: Some(parameters_hash),
            parameters: Some(parameters),
            ..strategies::StructureReversalProjection::default()
        };
        let mut source_signal = strategies::Signal {
            symbol: "BTC-USDT".into(),
            direction: "bullish".into(),
            timestamp: now_ms,
            strategy_candidate: true,
            strategy: Some("live-momentum".into()),
            candle_reversals: vec![projection],
            ..strategies::Signal::default()
        };
        source_signal.strategy_decision = Some(json!({
            "source_insight_event_id":"insights:event-revsfp-integration",
            "learning_profile_id":"profile-btc-live-v4",
            "learning_profile_version":4,
            "strategy_parameters":{"minimum_momentum":0.5}
        }));
        let mut audit = serde_json::to_value(source_signal).expect("serialize source signal");
        audit["decision_id"] = json!("decision-revsfp-integration");
        audit["source_insight_event_id"] = json!("insights:event-revsfp-integration");
        audit["source_learning_profile_id"] = json!("profile-btc-live-v4");
        audit["source_learning_profile_version"] = json!(4);
        audit["scout_exit_scenario"] = json!("strategy");
        audit["scout_entry_ask"] = json!(100.0);
        audit["scout_notional_usd"] = json!(100.0);
        audit["stop_loss_percent"] = json!(2.0);
        audit["take_profit_percent"] = json!(5.0);
        audit
    }

    fn plan(
        request_id: &str,
        group_id: &str,
        now_ms: u64,
        audit: serde_json::Value,
    ) -> ScoutPlanRequest {
        ScoutPlanRequest {
            request_id: request_id.into(),
            now_ms,
            max_active_batches: 5,
            max_active_variants_per_profile: 2,
            legacy_cooldowns: BTreeMap::new(),
            legacy_comparisons: Vec::new(),
            candidates: vec![ScoutPlanCandidate {
                generate_group_id: false,
                sample_group_id: group_id.into(),
                cooldown_key: format!("daily|{group_id}"),
                profile_key: "profile-btc-live-v4".into(),
                eligible: true,
                parameter_variant: false,
                cooldown_ms: 300_000,
                audit_plans: vec![audit],
                audit_templates: Vec::new(),
                sample_payload: None,
                daily_policy: None,
                live_policy: None,
            }],
        }
    }

    async fn post_scout_plan(
        router: &axum::Router,
        request: &ScoutPlanRequest,
    ) -> ScoutPlanResponse {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/scout-plan")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::to_vec(request).expect("serialize Scout plan request"),
                    ))
                    .expect("build production Scout route request"),
            )
            .await
            .expect("production Scout route responds");
        let status = response.status();
        let body = to_bytes(response.into_body(), 2_000_000)
            .await
            .expect("read Scout plan response body");
        assert_eq!(
            status,
            StatusCode::OK,
            "production Scout plan failed: {}",
            String::from_utf8_lossy(&body)
        );
        serde_json::from_slice(&body).expect("deserialize Scout plan response")
    }

    #[tokio::test]
    async fn production_scout_plan_delivers_exact_rev_sfp_assignments_without_learning() {
        let _environment_lock = AUTO_TRADER_ENDPOINT_ENV_LOCK
            .lock()
            .expect("AutoTrader endpoint environment lock");
        let _learning_environment_lock = LEARNING_ENDPOINT_ENV_LOCK
            .lock()
            .expect("Learning endpoint environment lock");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local AutoTrader route endpoint");
        let address = listener.local_addr().expect("local endpoint address");
        drop(listener);

        let assignments = Arc::new(Mutex::new(Vec::new()));
        let responder = AutoTraderAssignmentResponder {
            assignments: Arc::clone(&assignments),
        };
        let server = RSocketFactory::receive()
            .transport(WebsocketServerTransport::from(address.to_string()))
            .acceptor(Box::new(move |_setup, _socket| {
                Ok(Box::new(responder.clone()))
            }))
            .serve();
        let server_task = tokio::spawn(async move { server.await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        let endpoint = format!("ws://{address}");
        let _endpoint_override = AutoTraderEndpointOverride::set(&endpoint);
        // Learning is intentionally unreachable here: the production request
        // must use only the current stream-delivered snapshot cache.
        let _learning_endpoint_override =
            LearningEndpointOverride::set("ws://127.0.0.1:1");
        let state_path = std::env::temp_dir().join(format!(
            "strategy-revsfp-delivery-{}-{}.sqlite",
            std::process::id(),
            scout_now_ms()
        ));
        let _ = std::fs::remove_file(&state_path);
        let router = strategy_worker_router(strategies::Strategy::LiveMomentum, state_path.clone());
        let now_ms = scout_now_ms();
        let audit = source_rev_sfp_audit(now_ms);
        let first_plan = plan(
            "rev-sfp-plan-1",
            "rev-sfp-integration-group-1",
            now_ms,
            audit.clone(),
        );
        let first_response = post_scout_plan(&router, &first_plan).await;
        assert_eq!(first_response.audits.len(), 1);
        assert_eq!(
            first_response.audits[0]["source_insight_event_id"],
            "insights:event-revsfp-integration"
        );

        let first_assignments = assignments
            .lock()
            .expect("test assignment sink mutex")
            .iter()
            .filter(|command| command.path == "/internal/scout-execution-assignment")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(first_assignments.len(), 9);
        assert!(first_assignments.iter().all(|command| {
            matches!(command.method, strategies::ScoutWorkerHttpMethod::Post)
                && command.strategy.is_none()
                && command.payload["requestId"] == command.request_id
        }));
        let payloads = first_assignments
            .iter()
            .map(|command| command.payload.clone())
            .collect::<Vec<_>>();
        let request_ids = first_assignments
            .iter()
            .map(|command| command.request_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(request_ids.len(), first_assignments.len());

        let exact_plan_retry = post_scout_plan(&router, &first_plan).await;
        assert_eq!(
            exact_plan_retry.selected_groups,
            first_response.selected_groups
        );
        assert_eq!(
            assignments
                .lock()
                .expect("test assignment sink mutex")
                .iter()
                .filter(|command| command.path == "/internal/scout-execution-assignment")
                .count(),
            first_assignments.len(),
            "durable plan retry must not duplicate assignment delivery"
        );
        let roles = payloads
            .iter()
            .fold(BTreeMap::<String, usize>::new(), |mut roles, payload| {
                *roles
                    .entry(payload["armRole"].as_str().unwrap().to_owned())
                    .or_default() += 1;
                roles
            });
        assert_eq!(roles.get("baseline"), Some(&2));
        assert_eq!(roles.get("candidate"), Some(&2));
        assert_eq!(roles.get("abstention"), Some(&2));
        assert_eq!(roles.get("untested"), Some(&3));
        let mut candidate_stop_buffers = payloads
            .iter()
            .filter(|payload| payload["armRole"] == "candidate")
            .map(|payload| payload["action"]["stop_buffer_atr"].as_f64().unwrap())
            .collect::<Vec<_>>();
        candidate_stop_buffers.sort_by(f64::total_cmp);
        assert_eq!(candidate_stop_buffers, vec![0.05, 0.10]);

        let family_ids = payloads
            .iter()
            .map(|payload| payload["familyId"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(family_ids.len(), 1);
        let comparisons = payloads
            .iter()
            .filter(|payload| matches!(payload["armRole"].as_str(), Some("candidate")))
            .map(|payload| payload["comparisonId"].as_str().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(comparisons.len(), 2);
        for payload in &payloads {
            assert_eq!(
                payload["sourceInsightEventId"],
                "insights:event-revsfp-integration"
            );
            assert_eq!(
                payload["opportunityClusterId"],
                "op1-0123456789abcdef0123456789abcdef"
            );
            assert_eq!(payload["profileId"], "profile-btc-live-v4");
            assert_eq!(payload["profileVersion"], 4);
            assert_eq!(payload["decisionTimeMs"], now_ms);
            assert_eq!(
                payload["sourceSignal"]["strategy_decision"]["source_insight_event_id"],
                "insights:event-revsfp-integration"
            );
        }
        for comparison_id in comparisons {
            let pair = payloads
                .iter()
                .filter(|payload| payload["comparisonId"] == comparison_id)
                .collect::<Vec<_>>();
            assert_eq!(pair.len(), 3);
            let baseline = pair
                .iter()
                .find(|payload| payload["armRole"] == "baseline")
                .unwrap();
            let candidate = pair
                .iter()
                .find(|payload| payload["armRole"] == "candidate")
                .unwrap();
            let abstention = pair
                .iter()
                .find(|payload| payload["armRole"] == "abstention")
                .unwrap();
            assert_eq!(baseline["action"]["kind"], "baseline");
            assert_eq!(candidate["action"]["kind"], "structural");
            assert_eq!(abstention["action"]["kind"], "abstention");
            assert_eq!(
                candidate["pairedActionSha256"],
                candidate["action"]["action_sha256"]
            );
            assert_eq!(
                baseline["pairedActionSha256"],
                candidate["pairedActionSha256"]
            );
            assert_eq!(
                abstention["pairedActionSha256"],
                candidate["pairedActionSha256"]
            );
            assert_eq!(abstention["comparisonId"], candidate["comparisonId"]);
            assert_ne!(abstention["armId"], candidate["armId"]);
            assert_eq!(abstention["armNotionalCapUsd"], 0.0);
            assert_eq!(abstention["armStopRiskCapUsd"], 0.0);
        }

        let _retry_response = post_scout_plan(
            &router,
            &plan(
                "rev-sfp-plan-2",
                "rev-sfp-integration-group-2",
                now_ms,
                audit,
            ),
        )
        .await;
        let repeated_assignments = assignments
            .lock()
            .expect("test assignment sink mutex")
            .iter()
            .filter(|command| command.path == "/internal/scout-execution-assignment")
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(repeated_assignments.len(), first_assignments.len() * 2);
        assert_eq!(
            repeated_assignments[first_assignments.len()..]
                .iter()
                .map(|command| (&command.request_id, &command.payload))
                .collect::<Vec<_>>(),
            first_assignments
                .iter()
                .map(|command| (&command.request_id, &command.payload))
                .collect::<Vec<_>>()
        );

        let persisted = load_scout_record::<serde_json::Value>(
            &state_path,
            "scout_instances",
            "decision-revsfp-integration",
        )
        .expect("load persisted Scout instance")
        .expect("Scout instance is durable");
        let receipts = persisted["scout_execution_assignment_receipts"]
            .as_array()
            .expect("Strategy persisted assignment receipts");
        assert_eq!(receipts.len(), 9);
        assert!(receipts.iter().all(|record| {
            record["receipt"]["disposition"] == "no_order"
                && record["receipt"]["reserved_notional_usd"] == 0.0
                && record["receipt"]["reserved_stop_risk_usd"] == 0.0
                && record["receipt"]["source_insight_event_id"]
                    == "insights:event-revsfp-integration"
        }));
        for record in receipts {
            let matching = payloads
                .iter()
                .find(|payload| payload["requestId"] == record["receipt"]["request_id"])
                .expect("persisted receipt belongs to one delivered assignment");
            assert_eq!(&record["assignment"], matching);
        }

        server_task.abort();
        let _ = std::fs::remove_file(&state_path);
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-wal"));
        let _ = std::fs::remove_file(state_path.with_extension("sqlite-shm"));
    }
}

async fn flush_scout_outbox(
    scout: &ScoutState,
    learning_rsocket_url: &str,
) -> Result<(), (StatusCode, String)> {
    let _flush = scout.flush_lock.lock().await;
    prioritize_learning_outbox(scout).await?;
    let mut acknowledged = 0usize;
    let mut dispositions = Vec::new();
    loop {
        let (item, queue_depth) = {
            let state = scout.data.lock().await;
            (state.outbox.get(acknowledged).cloned(), state.outbox.len())
        };
        let Some(item) = item else {
            acknowledge_scout_outbox_with_dispositions(scout, acknowledged, &mut dispositions)
                .await?;
            return Ok(());
        };
        let delivery_context = match &item {
            ScoutOutboxItem::Learning(event) => format!(
                "Learning event {} ({} bytes)",
                feedback_event_id(event),
                serde_json::to_vec(event).map_or(0, |payload| payload.len()),
            ),
            ScoutOutboxItem::Registration(registration) => format!(
                "registration {}",
                registration["decision_id"]
                    .as_str()
                    .or_else(|| registration["id"].as_str())
                    .unwrap_or("unknown")
            ),
            ScoutOutboxItem::Audit(_) => "audit".into(),
        };
        if matches!(item, ScoutOutboxItem::Audit(_)) {
            acknowledged += 1;
            dispositions.push(None);
            if acknowledged >= SCOUT_OUTBOX_ACK_BATCH_SIZE {
                acknowledge_scout_outbox_with_dispositions(scout, acknowledged, &mut dispositions)
                    .await?;
                acknowledged = 0;
            }
            continue;
        }
        if matches!(&item, ScoutOutboxItem::Learning(FeedbackEvent::ScoutOutcome { symbol, .. }) if !is_liquid_scout_symbol(symbol))
        {
            eprintln!("WARN Discarding off-list Scout outcome from the persistent outbox");
            let record = scout_outbox_disposition_record(
                &item,
                ScoutOutboxDisposition::PermanentReject,
                "local_symbol_policy_reject",
                None,
            );
            if let Some(record) = &record {
                let mut pending = record.clone();
                pending.disposition = ScoutOutboxDisposition::Pending;
                pending.result_category = "not_attempted";
                pending.status = None;
                log_scout_outbox_disposition(
                    &pending,
                    queue_depth,
                    scout_now_ms(),
                    "not_attempted",
                );
            }
            acknowledged += 1;
            dispositions.push(record);
            if acknowledged >= SCOUT_OUTBOX_ACK_BATCH_SIZE {
                acknowledge_scout_outbox_with_dispositions(scout, acknowledged, &mut dispositions)
                    .await?;
                acknowledged = 0;
            }
            continue;
        }
        if let Some(record) = scout_outbox_disposition_record(
            &item,
            ScoutOutboxDisposition::Pending,
            "not_attempted",
            None,
        ) {
            log_scout_outbox_disposition(&record, queue_depth, scout_now_ms(), "not_attempted");
        }
        let delivery = match &item {
            ScoutOutboxItem::Learning(event) => {
                strategies::request_scout_feedback(learning_rsocket_url, event)
                    .await
                    .map(|ack| (ack.status, ack.detail.unwrap_or_default()))
            }
            ScoutOutboxItem::Registration(registration) => {
                let _ = registration;
                // Legacy durable registrations are acknowledged and retired.
                // New registrations are evaluated by the owning Scout worker.
                Ok((204, "Scout-local observer owns registration".to_owned()))
            }
            ScoutOutboxItem::Audit(_) => {
                unreachable!("audit items are removed without Insights delivery")
            }
        };
        let (status, detail) = match delivery {
            Ok(response) => response,
            Err(error) => {
                let commit_result = acknowledge_scout_outbox_with_dispositions(
                    scout,
                    acknowledged,
                    &mut dispositions,
                )
                .await;
                let queue_depth = scout.data.lock().await.outbox.len();
                if let Some(record) = scout_outbox_disposition_record(
                    &item,
                    ScoutOutboxDisposition::Retryable,
                    "rsocket_transport_error",
                    None,
                ) {
                    log_scout_outbox_disposition(&record, queue_depth, scout_now_ms(), "retained");
                }
                commit_result?;
                return Err((
                    StatusCode::BAD_GATEWAY,
                    format!("Scout outbox {delivery_context} delivery failed: {error:#}"),
                ));
            }
        };
        let disposition = scout_outbox_http_disposition(status);
        let result_category = scout_outbox_result_category(status);
        if disposition == ScoutOutboxDisposition::PermanentReject {
            eprintln!(
                "ERROR Discarding permanently rejected Scout outbox item: status={status} kind={} detail={}",
                match item {
                    ScoutOutboxItem::Learning(_) => "learning",
                    ScoutOutboxItem::Registration(_) => "registration",
                    ScoutOutboxItem::Audit(_) => "audit",
                },
                detail.chars().take(512).collect::<String>(),
            );
        } else if disposition == ScoutOutboxDisposition::Retryable {
            let commit_result =
                acknowledge_scout_outbox_with_dispositions(scout, acknowledged, &mut dispositions)
                    .await;
            let queue_depth = scout.data.lock().await.outbox.len();
            if let Some(record) = scout_outbox_disposition_record(
                &item,
                ScoutOutboxDisposition::Retryable,
                result_category,
                Some(status),
            ) {
                log_scout_outbox_disposition(&record, queue_depth, scout_now_ms(), "retained");
            }
            commit_result?;
            return Err((
                StatusCode::BAD_GATEWAY,
                format!("Scout outbox RSocket delivery failed with {status}: {detail}"),
            ));
        }
        dispositions.push(scout_outbox_disposition_record(
            &item,
            disposition,
            result_category,
            Some(status),
        ));
        acknowledged += 1;
        if acknowledged >= SCOUT_OUTBOX_ACK_BATCH_SIZE {
            acknowledge_scout_outbox_with_dispositions(scout, acknowledged, &mut dispositions)
                .await?;
            acknowledged = 0;
        }
    }
}

async fn prioritize_learning_outbox(scout: &ScoutState) -> Result<(), (StatusCode, String)> {
    let mut state = scout.data.lock().await;
    let previous = state.outbox.clone();
    let has_lower_priority_before_learning = state
        .outbox
        .windows(2)
        .any(|pair| outbox_delivery_priority(&pair[0]) > outbox_delivery_priority(&pair[1]));
    if !has_lower_priority_before_learning {
        return Ok(());
    }
    state.outbox.sort_by_key(|item| match item {
        ScoutOutboxItem::Learning(_) => 0,
        ScoutOutboxItem::Audit(_) => 1,
        ScoutOutboxItem::Registration(_) => 2,
    });
    if let Err(error) = persist_scout_outbox_order(&scout.path, &state.outbox) {
        state.outbox = previous;
        return Err(error);
    }
    Ok(())
}

fn outbox_delivery_priority(item: &ScoutOutboxItem) -> u8 {
    match item {
        ScoutOutboxItem::Learning(_) => 0,
        ScoutOutboxItem::Audit(_) => 1,
        ScoutOutboxItem::Registration(_) => 2,
    }
}

async fn acknowledge_scout_outbox(
    scout: &ScoutState,
    acknowledged: usize,
) -> Result<(), (StatusCode, String)> {
    if acknowledged == 0 {
        return Ok(());
    }
    let mut state = scout.data.lock().await;
    let acknowledged = acknowledged.min(state.outbox.len());
    let delivered = state.outbox.drain(..acknowledged).collect::<Vec<_>>();
    if let Err(error) = persist_scout_state(&scout.path, &state, &["outbox"]) {
        state.outbox.splice(0..0, delivered);
        return Err(error);
    }
    if state.outbox.is_empty() {
        state.outbox.shrink_to_fit();
    }
    Ok(())
}

fn feedback_event_id(event: &FeedbackEvent) -> &str {
    match event {
        FeedbackEvent::ScoutOutcome { event_id, .. }
        | FeedbackEvent::TradeOutcome { event_id, .. }
        | FeedbackEvent::MissedOpportunityCandidate { event_id, .. } => event_id,
    }
}

fn outbox_has_learning(state: &PersistedState, event: &FeedbackEvent) -> bool {
    state.outbox.iter().any(|item| matches!(item,
        ScoutOutboxItem::Learning(pending) if feedback_event_id(pending) == feedback_event_id(event)))
}
