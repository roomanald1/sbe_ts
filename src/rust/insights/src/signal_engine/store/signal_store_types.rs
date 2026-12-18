#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoTraderDashboard {
    pub best: Vec<SignalSnapshot>,
}

#[derive(Deserialize)]
struct EvaluationQuery {
    since: Option<u64>,
    limit: Option<usize>,
}

#[derive(Clone)]
pub struct SignalStore {
    path: PathBuf,
    writer: mpsc::Sender<WriteRequest>,
    writer_memory: Arc<SignalWriterMemoryStats>,
    best_cache: Arc<Mutex<Option<(Instant, Vec<SignalSnapshot>)>>>,
    calibration_records_cache: Arc<Mutex<Option<(Instant, Arc<Vec<StoredSignalRecord>>)>>>,
    ui_snapshot_cache: Arc<tokio::sync::Mutex<Option<(Instant, serde_json::Value)>>>,
}

#[derive(Default)]
struct SignalWriterMemoryStats {
    batches: std::sync::atomic::AtomicU64,
    requests: std::sync::atomic::AtomicU64,
    records: std::sync::atomic::AtomicU64,
    serialized_bytes: std::sync::atomic::AtomicU64,
    compressed_bytes: std::sync::atomic::AtomicU64,
    write_latency_total_ns: std::sync::atomic::AtomicU64,
    write_latency_max_ns: std::sync::atomic::AtomicU64,
    failures: std::sync::atomic::AtomicU64,
    max_batch_requests: std::sync::atomic::AtomicU64,
    max_batch_records: std::sync::atomic::AtomicU64,
    max_batch_serialized_bytes: std::sync::atomic::AtomicU64,
    max_batch_compressed_bytes: std::sync::atomic::AtomicU64,
    queue_high_water: std::sync::atomic::AtomicU64,
    calibration_records: std::sync::atomic::AtomicU64,
    calibration_approx_bytes: std::sync::atomic::AtomicU64,
    ui_snapshot_approx_bytes: std::sync::atomic::AtomicU64,
    ui_snapshot_cache_hits: std::sync::atomic::AtomicU64,
}

impl SignalWriterMemoryStats {
    fn record_batch(
        &self,
        requests: usize,
        records: usize,
        serialized: u64,
        compressed: u64,
        elapsed: std::time::Duration,
        failed: bool,
    ) {
        use std::sync::atomic::Ordering::Relaxed;
        let elapsed_ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        self.batches.fetch_add(1, Relaxed);
        self.requests.fetch_add(requests as u64, Relaxed);
        self.records.fetch_add(records as u64, Relaxed);
        self.serialized_bytes.fetch_add(serialized, Relaxed);
        self.compressed_bytes.fetch_add(compressed, Relaxed);
        self.write_latency_total_ns.fetch_add(elapsed_ns, Relaxed);
        self.write_latency_max_ns.fetch_max(elapsed_ns, Relaxed);
        self.failures.fetch_add(u64::from(failed), Relaxed);
        self.max_batch_requests.fetch_max(requests as u64, Relaxed);
        self.max_batch_records.fetch_max(records as u64, Relaxed);
        self.max_batch_serialized_bytes.fetch_max(serialized, Relaxed);
        self.max_batch_compressed_bytes.fetch_max(compressed, Relaxed);
    }

    fn record_queue_depth(&self, depth: usize) {
        self.queue_high_water
            .fetch_max(depth as u64, std::sync::atomic::Ordering::Relaxed);
    }

    fn snapshot(&self, writer: &mpsc::Sender<WriteRequest>) -> serde_json::Value {
        use std::sync::atomic::Ordering::Relaxed;
        let max_capacity = writer.max_capacity();
        let batches = self.batches.load(Relaxed);
        let requests = self.requests.load(Relaxed);
        let records = self.records.load(Relaxed);
        let serialized_bytes = self.serialized_bytes.load(Relaxed);
        let compressed_bytes = self.compressed_bytes.load(Relaxed);
        let write_latency_total_ns = self.write_latency_total_ns.load(Relaxed);
        serde_json::json!({
            "schemaVersion": 1,
            "signalWriterQueue": {
                "depth": max_capacity.saturating_sub(writer.capacity()),
                "capacity": max_capacity,
                "highWaterDepth": self.queue_high_water.load(Relaxed),
            },
            "signalWriter": {
                "batches": batches,
                "requests": requests,
                "records": records,
                "serializedBytes": serialized_bytes,
                "compressedBytes": compressed_bytes,
                "averageRequestsPerBatch": if batches == 0 { 0.0 } else { requests as f64 / batches as f64 },
                "averageRecordsPerBatch": if batches == 0 { 0.0 } else { records as f64 / batches as f64 },
                "averageSerializedBytesPerBatch": if batches == 0 { 0.0 } else { serialized_bytes as f64 / batches as f64 },
                "averageCompressedBytesPerBatch": if batches == 0 { 0.0 } else { compressed_bytes as f64 / batches as f64 },
                "writeLatencyTotalNs": write_latency_total_ns,
                "averageWriteLatencyNs": if batches == 0 { 0.0 } else { write_latency_total_ns as f64 / batches as f64 },
                "maxWriteLatencyNs": self.write_latency_max_ns.load(Relaxed),
                "failures": self.failures.load(Relaxed),
                "maxBatchRequests": self.max_batch_requests.load(Relaxed),
                "maxBatchRecords": self.max_batch_records.load(Relaxed),
                "maxBatchSerializedBytes": self.max_batch_serialized_bytes.load(Relaxed),
                "maxBatchCompressedBytes": self.max_batch_compressed_bytes.load(Relaxed),
            },
            "calibrationCache": {
                "records": self.calibration_records.load(Relaxed),
                "approxBytes": self.calibration_approx_bytes.load(Relaxed),
            },
            "uiSnapshotCache": {
                "approxBytes": self.ui_snapshot_approx_bytes.load(Relaxed),
                "hits": self.ui_snapshot_cache_hits.load(Relaxed),
            },
        })
    }

    fn record_calibration_cache(&self, records: &[StoredSignalRecord]) {
        let mut bytes = 0_u64;
        for record in records {
            bytes = bytes.saturating_add(
                bincode::serialized_size(record).unwrap_or_default(),
            );
        }
        use std::sync::atomic::Ordering::Relaxed;
        self.calibration_records
            .store(records.len() as u64, Relaxed);
        self.calibration_approx_bytes.store(bytes, Relaxed);
    }

    fn record_ui_snapshot(&self, value: &serde_json::Value) {
        fn visit(value: &serde_json::Value) -> u64 {
            let base = std::mem::size_of::<serde_json::Value>() as u64;
            match value {
                serde_json::Value::String(value) => base.saturating_add(value.len() as u64),
                serde_json::Value::Array(values) => values.iter().fold(base, |sum, item| {
                    sum.saturating_add(visit(item))
                }),
                serde_json::Value::Object(values) => values.iter().fold(base, |sum, (key, item)| {
                    sum.saturating_add(key.len() as u64).saturating_add(visit(item))
                }),
                _ => base.saturating_add(16),
            }
        }
        self.ui_snapshot_approx_bytes.store(
            visit(value),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

impl SignalStore {
    pub fn memory_diagnostics(&self) -> serde_json::Value {
        self.writer_memory.snapshot(&self.writer)
    }

    pub(super) fn record_write_queue_depth(&self) {
        self.writer_memory.record_queue_depth(
            self.writer
                .max_capacity()
                .saturating_sub(self.writer.capacity()),
        );
    }
}

struct WriteRequest {
    operation: WriteOperation,
    ack: oneshot::Sender<std::result::Result<(), String>>,
}


enum WriteOperation {
    Records(Vec<StoredSignalRecord>),
    StructureIdentityCheckpoint(StructureIdentityCheckpoint),
    StructureCheckpoint {
        identity: StructureIdentityCheckpoint,
        candle: Option<StructureClosedCandleCheckpoint>,
        model: Option<StructureModelCheckpoint>,
    },

}

#[derive(Serialize, Deserialize)]
pub enum StoredSignalRecord {
    Snapshot(SignalSnapshot),
    Outcome(SignalOutcome),
    Evaluation(SignalEvaluation),
    BookSnapshot(SignalBookSnapshot),
    ResearchFeatures(SignalResearchFeatures),
    ExternalMarket(ExternalMarketFeatures),
}

// A short-lived development build added this trailing component before it was
// removed for bincode compatibility. Accept those rows too so the dashboard
// can read data written during that build.
#[derive(Deserialize, Serialize)]
struct ExtendedSignalComponents {
    trend_1m_percent: Option<f64>,
    momentum_10s_percent: Option<f64>,
    trade_flow_imbalance: Option<f64>,
    book_imbalance: Option<f64>,
    volatility_1m_percent: Option<f64>,
    trend_5m_percent: Option<f64>,
    trend_5m_volatility_units: Option<f64>,
    mispricing_vs_vwap_bps: Option<f64>,
    pressure_without_price_move: Option<f64>,
    aggressor_cost_bps: Option<f64>,
    absorption_imbalance: Option<f64>,
}
#[derive(Deserialize, Serialize)]
struct ExtendedSignalSnapshot {
    symbol: String,
    timestamp: u64,
    direction: String,
    score: f64,
    strength: f64,
    components: ExtendedSignalComponents,
    reasons: Vec<String>,
    stale: bool,
    ranging_probability: Option<f64>,
    range_lower_bound: Option<f64>,
    range_upper_bound: Option<f64>,
}
#[derive(Deserialize, Serialize)]
enum ExtendedSnapshotRecord {
    Snapshot(ExtendedSignalSnapshot),
}

#[cfg(test)]
mod writer_memory_diagnostics_tests {
    use super::*;

    #[test]
    fn writer_memory_diagnostics_are_fixed_shape_and_report_batch_and_queue_metrics() {
        let stats = SignalWriterMemoryStats::default();
        stats.record_batch(3, 9, 4_096, 1_024, std::time::Duration::from_millis(5), false);
        stats.record_batch(1, 2, 512, 256, std::time::Duration::from_millis(15), true);
        stats.record_queue_depth(7);
        let (writer, _receiver) = mpsc::channel::<WriteRequest>(16);
        let metrics = stats.snapshot(&writer);
        assert_eq!(metrics["schemaVersion"], 1);
        assert_eq!(metrics["signalWriterQueue"]["capacity"], 16);
        assert_eq!(metrics["signalWriterQueue"]["highWaterDepth"], 7);
        assert_eq!(metrics["signalWriter"]["batches"], 2);
        assert_eq!(metrics["signalWriter"]["records"], 11);
        assert_eq!(metrics["signalWriter"]["serializedBytes"], 4_608);
        assert_eq!(metrics["signalWriter"]["compressedBytes"], 1_280);
        assert_eq!(metrics["signalWriter"]["writeLatencyTotalNs"], 20_000_000);
        assert_eq!(metrics["signalWriter"]["maxWriteLatencyNs"], 15_000_000);
        assert_eq!(metrics["signalWriter"]["failures"], 1);
        assert_eq!(metrics["signalWriter"]["maxBatchRecords"], 9);
    }

    #[test]
    fn ui_snapshot_size_estimate_is_allocation_free_and_tracks_cache_hits() {
        let stats = SignalWriterMemoryStats::default();
        let value = serde_json::json!({"snapshot": ["payload", 1]});
        stats.record_ui_snapshot(&value);
        stats
            .ui_snapshot_cache_hits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (writer, _receiver) = mpsc::channel::<WriteRequest>(2);
        let metrics = stats.snapshot(&writer);
        assert!(metrics["uiSnapshotCache"]["approxBytes"].as_u64().unwrap() > 0);
        assert_eq!(metrics["uiSnapshotCache"]["hits"], 1);
    }
}
