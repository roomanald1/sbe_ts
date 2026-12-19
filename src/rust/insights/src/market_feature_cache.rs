//! Bounded, process-local canonical feature cache owned by Insights.
//!
//! Limits are mandatory constructor inputs: this module deliberately does not
//! invent production capacities. Subscribers receive latest snapshots through
//! a watch channel and must validate generation/sequence before consumption.

use crate::market_feature_contract::{
    ContractError, FeatureDelta, FeatureKey, FeatureSnapshot, SnapshotCompleteness,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::watch;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "mode", content = "id", rename_all = "snake_case")]
pub enum CacheNamespace {
    Live(String),
    Replay(String),
}

impl CacheNamespace {
    fn validate(&self) -> Result<(), CacheError> {
        let id = match self {
            Self::Live(id) | Self::Replay(id) => id,
        };
        if id.trim().is_empty() || id.len() > 128 {
            return Err(CacheError::InvalidNamespace);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CanonicalFeatureKey {
    pub namespace: CacheNamespace,
    pub feature: FeatureKey,
    /// Stable identity of the input/source set as-of which this computation
    /// was produced; prevents cross-lineage cache sharing.
    pub as_of_source_identity: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheLimits {
    pub max_entries: usize,
    pub max_bytes: usize,
    pub max_consumers_per_entry: usize,
}

impl CacheLimits {
    fn validate(self) -> Result<Self, CacheError> {
        if self.max_entries == 0 || self.max_bytes == 0 || self.max_consumers_per_entry == 0 {
            return Err(CacheError::InvalidLimits);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeatureCacheMetrics {
    pub hits: u64,
    pub misses: u64,
    pub duplicate_computes: u64,
    pub consumers: u64,
    pub queue_depth: u64,
    pub warmup_count: u64,
    pub evictions: u64,
    pub overflow_rejections: u64,
    pub update_latency_micros_total: u64,
    pub update_latency_micros_max: u64,
    pub entries: usize,
    pub bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CacheError {
    InvalidNamespace,
    InvalidLimits,
    InvalidKey,
    SnapshotKeyMismatch,
    EntryMissing,
    DuplicateComputation,
    ConsumerLimit,
    CapacityExceeded,
    Contract(ContractError),
}

impl From<ContractError> for CacheError {
    fn from(value: ContractError) -> Self {
        Self::Contract(value)
    }
}

struct Entry {
    snapshot: Arc<FeatureSnapshot>,
    sender: watch::Sender<Arc<FeatureSnapshot>>,
    consumers: BTreeSet<String>,
    bytes: usize,
    touched: u64,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<CanonicalFeatureKey, Entry>,
    metrics: FeatureCacheMetrics,
    clock: u64,
}

/// A consumer gets the initial authoritative snapshot and a latest-value
/// channel. A lagging receiver detects skipped sequence numbers and must ask
/// the owner to resnapshot; it must not interpret the latest value as a delta.
pub struct FeatureSubscription {
    pub initial: Arc<FeatureSnapshot>,
    pub updates: watch::Receiver<Arc<FeatureSnapshot>>,
    pub consumer_id: String,
}

pub struct MarketFeatureCache {
    limits: CacheLimits,
    state: Mutex<State>,
}

impl MarketFeatureCache {
    pub fn new(limits: CacheLimits) -> Result<Self, CacheError> {
        Ok(Self {
            limits: limits.validate()?,
            state: Mutex::new(State::default()),
        })
    }

    /// Installs the first snapshot for this full canonical key. A replay key
    /// cannot collide with live state because namespace participates in map
    /// ordering and equality.
    pub fn install(
        &self,
        namespace: CacheNamespace,
        as_of_source_identity: String,
        snapshot: FeatureSnapshot,
    ) -> Result<(), CacheError> {
        namespace.validate()?;
        if as_of_source_identity.trim().is_empty() || as_of_source_identity.len() > 256 {
            return Err(CacheError::InvalidKey);
        }
        snapshot.validate()?;
        if snapshot.completeness != SnapshotCompleteness::Complete {
            return Err(CacheError::Contract(ContractError::InvalidResnapshot));
        }
        let key = CanonicalFeatureKey {
            namespace,
            feature: snapshot.key.clone(),
            as_of_source_identity,
        };
        let bytes = encoded_size(&snapshot)?;
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        if let Some(identical) = state
            .entries
            .get(&key)
            .map(|existing| existing.snapshot.as_ref() == &snapshot)
        {
            return if identical {
                Ok(())
            } else {
                Err(CacheError::DuplicateComputation)
            };
        }
        self.make_room(&mut state, bytes)?;
        let snapshot = Arc::new(snapshot);
        let (sender, _) = watch::channel(Arc::clone(&snapshot));
        state.clock = state.clock.saturating_add(1);
        let touched = state.clock;
        state.entries.insert(
            key,
            Entry {
                snapshot,
                sender,
                consumers: BTreeSet::new(),
                bytes,
                touched,
            },
        );
        state.metrics.entries = state.entries.len();
        state.metrics.bytes = state.metrics.bytes.saturating_add(bytes);
        state.metrics.warmup_count = state.metrics.warmup_count.saturating_add(1);
        Ok(())
    }

    pub fn acquire(
        &self,
        key: &CanonicalFeatureKey,
        consumer_id: impl Into<String>,
    ) -> Result<FeatureSubscription, CacheError> {
        let consumer_id = consumer_id.into();
        if consumer_id.trim().is_empty() || consumer_id.len() > 128 {
            return Err(CacheError::InvalidKey);
        }
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        state.clock = state.clock.saturating_add(1);
        let touched = state.clock;
        if !state.entries.contains_key(key) {
            state.metrics.misses = state.metrics.misses.saturating_add(1);
            return Err(CacheError::EntryMissing);
        }
        state.metrics.hits = state.metrics.hits.saturating_add(1);
        let entry = state.entries.get_mut(key).expect("entry checked above");
        if !entry.consumers.contains(&consumer_id)
            && entry.consumers.len() >= self.limits.max_consumers_per_entry
        {
            state.metrics.overflow_rejections = state.metrics.overflow_rejections.saturating_add(1);
            return Err(CacheError::ConsumerLimit);
        }
        entry.consumers.insert(consumer_id.clone());
        entry.touched = touched;
        let initial = Arc::clone(&entry.snapshot);
        let updates = entry.sender.subscribe();
        state.metrics.consumers = state
            .entries
            .values()
            .map(|e| e.consumers.len() as u64)
            .sum();
        Ok(FeatureSubscription {
            initial,
            updates,
            consumer_id,
        })
    }

    /// Release is idempotent. Consumer identifiers denote independent
    /// instances; callers should use a distinct identifier per acquisition.
    pub fn release(&self, key: &CanonicalFeatureKey, consumer_id: &str) -> bool {
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        let Some(entry) = state.entries.get_mut(key) else {
            return false;
        };
        let removed = entry.consumers.remove(consumer_id);
        state.metrics.consumers = state
            .entries
            .values()
            .map(|e| e.consumers.len() as u64)
            .sum();
        removed
    }

    pub fn apply_delta(
        &self,
        key: &CanonicalFeatureKey,
        delta: FeatureDelta,
    ) -> Result<(), CacheError> {
        let started = Instant::now();
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        let old_bytes = state
            .entries
            .get(key)
            .ok_or(CacheError::EntryMissing)?
            .bytes;
        let mut next = (*state
            .entries
            .get(key)
            .expect("entry checked above")
            .snapshot)
            .clone();
        if let Err(error) = next.apply_delta(delta) {
            let next = Arc::new(next);
            let entry = state.entries.get_mut(key).expect("entry checked above");
            entry.bytes = encoded_size(&next)?;
            entry.snapshot = Arc::clone(&next);
            entry.sender.send_replace(next);
            state.metrics.bytes = state.entries.values().map(|e| e.bytes).sum();
            return Err(CacheError::Contract(error));
        }
        let next_bytes = encoded_size(&next)?;
        let total_without_current = state.metrics.bytes.saturating_sub(old_bytes);
        if total_without_current.saturating_add(next_bytes) > self.limits.max_bytes {
            state.metrics.overflow_rejections = state.metrics.overflow_rejections.saturating_add(1);
            let mut incomplete = (*state
                .entries
                .get(key)
                .expect("entry checked above")
                .snapshot)
                .clone();
            incomplete.completeness = SnapshotCompleteness::ResnapshotRequired;
            let incomplete = Arc::new(incomplete);
            let entry = state.entries.get_mut(key).expect("entry checked above");
            entry.bytes = encoded_size(&incomplete)?;
            entry.snapshot = Arc::clone(&incomplete);
            entry.sender.send_replace(incomplete);
            state.metrics.bytes = state.entries.values().map(|e| e.bytes).sum();
            return Err(CacheError::CapacityExceeded);
        }
        let next = Arc::new(next);
        let entry = state.entries.get_mut(key).expect("entry checked above");
        entry.bytes = next_bytes;
        entry.snapshot = Arc::clone(&next);
        entry.sender.send_replace(next);
        state.metrics.bytes = total_without_current.saturating_add(next_bytes);
        let elapsed = started.elapsed().as_micros().min(u64::MAX as u128) as u64;
        state.metrics.update_latency_micros_total = state
            .metrics
            .update_latency_micros_total
            .saturating_add(elapsed);
        state.metrics.update_latency_micros_max =
            state.metrics.update_latency_micros_max.max(elapsed);
        state.metrics.queue_depth = state
            .entries
            .values()
            .map(|e| e.sender.receiver_count() as u64)
            .sum();
        Ok(())
    }

    /// Replaces an incomplete or expired current snapshot with an authoritative
    /// complete snapshot while retaining all independent consumer channels.
    pub fn resnapshot(
        &self,
        key: &CanonicalFeatureKey,
        replacement: FeatureSnapshot,
    ) -> Result<(), CacheError> {
        replacement.validate()?;
        if replacement.key != key.feature
            || replacement.completeness != SnapshotCompleteness::Complete
        {
            return Err(CacheError::SnapshotKeyMismatch);
        }
        let next_bytes = encoded_size(&replacement)?;
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        let old_bytes = state
            .entries
            .get(key)
            .ok_or(CacheError::EntryMissing)?
            .bytes;
        let total = state
            .metrics
            .bytes
            .saturating_sub(old_bytes)
            .saturating_add(next_bytes);
        if total > self.limits.max_bytes {
            state.metrics.overflow_rejections = state.metrics.overflow_rejections.saturating_add(1);
            return Err(CacheError::CapacityExceeded);
        }
        let replacement = Arc::new(replacement);
        let entry = state.entries.get_mut(key).expect("entry checked above");
        let mut validated = (*entry.snapshot).clone();
        validated.install_resnapshot((*replacement).clone())?;
        let replacement = Arc::new(validated);
        entry.bytes = encoded_size(&replacement)?;
        entry.snapshot = Arc::clone(&replacement);
        entry.sender.send_replace(replacement);
        state.metrics.bytes = state.entries.values().map(|e| e.bytes).sum();
        Ok(())
    }

    pub fn metrics(&self) -> FeatureCacheMetrics {
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        state.metrics.entries = state.entries.len();
        state.metrics.bytes = state.entries.values().map(|e| e.bytes).sum();
        state.metrics.queue_depth = state
            .entries
            .values()
            .map(|e| e.sender.receiver_count() as u64)
            .sum();
        state.metrics
    }

    /// Called by the canonical calculator when it detects a concurrent or
    /// repeated calculation for the same full key. The cache itself cannot
    /// infer CPU work from repeated publication attempts.
    pub fn record_duplicate_compute(&self) {
        let mut state = self.state.lock().expect("feature cache lock poisoned");
        state.metrics.duplicate_computes = state.metrics.duplicate_computes.saturating_add(1);
    }

    fn make_room(&self, state: &mut State, incoming_bytes: usize) -> Result<(), CacheError> {
        if incoming_bytes > self.limits.max_bytes {
            state.metrics.overflow_rejections = state.metrics.overflow_rejections.saturating_add(1);
            return Err(CacheError::CapacityExceeded);
        }
        while state.entries.len() >= self.limits.max_entries
            || state.metrics.bytes.saturating_add(incoming_bytes) > self.limits.max_bytes
        {
            let candidate = state
                .entries
                .iter()
                .filter(|(_, entry)| entry.consumers.is_empty())
                .min_by_key(|(_, entry)| entry.touched)
                .map(|(key, _)| key.clone());
            let Some(candidate) = candidate else {
                state.metrics.overflow_rejections =
                    state.metrics.overflow_rejections.saturating_add(1);
                return Err(CacheError::CapacityExceeded);
            };
            if let Some(removed) = state.entries.remove(&candidate) {
                state.metrics.bytes = state.metrics.bytes.saturating_sub(removed.bytes);
                state.metrics.evictions = state.metrics.evictions.saturating_add(1);
            }
        }
        Ok(())
    }
}

fn encoded_size(snapshot: &FeatureSnapshot) -> Result<usize, CacheError> {
    serde_json::to_vec(snapshot)
        .map(|bytes| bytes.len())
        .map_err(|_| CacheError::CapacityExceeded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market_feature_contract::{
        FEATURE_CONTRACT_VERSION, FeatureAvailability, FeatureChange, FeatureFreshness,
        FeatureQuality, FeatureScope, TimestampEvidence,
    };
    use crate::signals::SourceRecordIdentity;

    fn key(symbol: &str) -> FeatureKey {
        FeatureKey {
            feature_id: "test-feature".into(),
            feature_version: "1".into(),
            calculation_version: "1".into(),
            scope: FeatureScope::Symbol,
            symbol: Some(symbol.into()),
            group_id: None,
            venue: None,
            horizon: None,
            universe_id: None,
        }
    }

    fn snapshot(symbol: &str) -> FeatureSnapshot {
        FeatureSnapshot {
            schema_version: FEATURE_CONTRACT_VERSION,
            key: key(symbol),
            generation: 1,
            sequence: 0,
            as_of: TimestampEvidence::observed(1),
            completeness: SnapshotCompleteness::Complete,
            observations: BTreeMap::new(),
        }
    }

    fn observation(
        symbol: &str,
        id: &str,
        revision_of: Option<&str>,
    ) -> crate::market_feature_contract::FeatureObservation {
        crate::market_feature_contract::FeatureObservation {
            schema_version: FEATURE_CONTRACT_VERSION,
            payload_version: "json.v1".into(),
            observation_id: id.into(),
            key: key(symbol),
            source_id: "fixture".into(),
            source_version: "1".into(),
            source_record_identity: SourceRecordIdentity::new("fixture", "epoch", id),
            revision_of: revision_of.map(str::to_owned),
            revision_sequence: revision_of.map(|_| 2),
            observed_at: TimestampEvidence::observed(1),
            first_observed_at: TimestampEvidence::observed(1),
            ingested_at: TimestampEvidence::observed(2),
            available_at: TimestampEvidence::observed(2),
            as_of: TimestampEvidence::observed(2),
            freshness: FeatureFreshness::Fresh,
            quality: FeatureQuality::Valid,
            availability: FeatureAvailability::Available,
            payload: serde_json::json!({"value": id}),
        }
    }

    fn cache(max_entries: usize, max_bytes: usize) -> MarketFeatureCache {
        MarketFeatureCache::new(CacheLimits {
            max_entries,
            max_bytes,
            max_consumers_per_entry: 4,
        })
        .unwrap()
    }

    fn canonical(namespace: CacheNamespace, symbol: &str) -> CanonicalFeatureKey {
        CanonicalFeatureKey {
            namespace,
            feature: key(symbol),
            as_of_source_identity: "fixture-source-set-v1".into(),
        }
    }

    #[test]
    fn independent_consumers_release_idempotently_and_keep_shared_entry() {
        let cache = cache(2, 64 * 1024);
        let namespace = CacheNamespace::Live("process-a".into());
        let key = canonical(namespace.clone(), "BTC-USD");
        cache
            .install(
                namespace,
                "fixture-source-set-v1".into(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        let a = cache.acquire(&key, "widget-1").unwrap();
        let b = cache.acquire(&key, "strategy-1").unwrap();
        assert_eq!(a.initial.sequence, 0);
        assert_eq!(b.initial.sequence, 0);
        assert_eq!(cache.metrics().queue_depth, 2);
        assert!(cache.release(&key, "widget-1"));
        assert!(!cache.release(&key, "widget-1"));
        assert_eq!(cache.metrics().consumers, 1);
        drop(b);
        assert!(cache.release(&key, "strategy-1"));
    }

    #[test]
    fn replay_and_live_namespaces_do_not_share_entries() {
        let cache = cache(2, 64 * 1024);
        let live = canonical(CacheNamespace::Live("process-a".into()), "BTC-USD");
        let replay = canonical(CacheNamespace::Replay("run-1".into()), "BTC-USD");
        cache
            .install(
                live.namespace.clone(),
                live.as_of_source_identity.clone(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        assert_eq!(cache.acquire(&live, "live").unwrap().initial.sequence, 0);
        assert!(matches!(
            cache.acquire(&replay, "replay"),
            Err(CacheError::EntryMissing)
        ));
    }

    #[test]
    fn restart_namespace_requires_a_new_live_snapshot() {
        let cache = cache(2, 64 * 1024);
        let old = canonical(
            CacheNamespace::Live("process-before-restart".into()),
            "BTC-USD",
        );
        let restarted = canonical(
            CacheNamespace::Live("process-after-restart".into()),
            "BTC-USD",
        );
        cache
            .install(
                old.namespace.clone(),
                old.as_of_source_identity.clone(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        assert!(matches!(
            cache.acquire(&restarted, "consumer"),
            Err(CacheError::EntryMissing)
        ));
        cache
            .install(
                restarted.namespace.clone(),
                restarted.as_of_source_identity.clone(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        assert_eq!(
            cache
                .acquire(&restarted, "consumer")
                .unwrap()
                .initial
                .completeness,
            SnapshotCompleteness::Complete
        );
    }

    #[test]
    fn gap_marks_snapshot_incomplete_and_requires_bounded_resnapshot() {
        let cache = cache(1, 64 * 1024);
        let namespace = CacheNamespace::Live("process-a".into());
        let key = canonical(namespace.clone(), "BTC-USD");
        cache
            .install(
                namespace,
                "fixture-source-set-v1".into(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        let error = cache.apply_delta(
            &key,
            FeatureDelta {
                schema_version: FEATURE_CONTRACT_VERSION,
                key: key.feature.clone(),
                generation: 1,
                sequence: 2,
                as_of: TimestampEvidence::observed(3),
                change: FeatureChange::Upsert(observation("BTC-USD", "o1", None)),
            },
        );
        assert_eq!(error, Err(CacheError::Contract(ContractError::SequenceGap)));
        let subscription = cache.acquire(&key, "consumer").unwrap();
        assert_eq!(subscription.initial.completeness, SnapshotCompleteness::Gap);
        let mut repaired = snapshot("BTC-USD");
        repaired.generation = 2;
        repaired.sequence = 1;
        repaired
            .observations
            .insert("o1".into(), observation("BTC-USD", "o1", None));
        cache.resnapshot(&key, repaired).unwrap();
        let repaired = cache.acquire(&key, "consumer-2").unwrap();
        assert_eq!(repaired.initial.generation, 2);
        assert_eq!(
            repaired.initial.completeness,
            SnapshotCompleteness::Complete
        );
    }

    #[test]
    fn revisions_are_appended_and_byte_or_entry_caps_are_enforced() {
        let cache = cache(1, 64 * 1024);
        let namespace = CacheNamespace::Live("process-a".into());
        let key = canonical(namespace.clone(), "BTC-USD");
        cache
            .install(
                namespace,
                "fixture-source-set-v1".into(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        cache
            .apply_delta(
                &key,
                FeatureDelta {
                    schema_version: FEATURE_CONTRACT_VERSION,
                    key: key.feature.clone(),
                    generation: 1,
                    sequence: 1,
                    as_of: TimestampEvidence::observed(2),
                    change: FeatureChange::Upsert(observation("BTC-USD", "v1", None)),
                },
            )
            .unwrap();
        cache
            .apply_delta(
                &key,
                FeatureDelta {
                    schema_version: FEATURE_CONTRACT_VERSION,
                    key: key.feature.clone(),
                    generation: 1,
                    sequence: 2,
                    as_of: TimestampEvidence::observed(3),
                    change: FeatureChange::Upsert(observation("BTC-USD", "v2", Some("v1"))),
                },
            )
            .unwrap();
        let current = cache.acquire(&key, "consumer").unwrap().initial;
        assert!(current.observations.contains_key("v1"));
        assert!(current.observations.contains_key("v2"));
        let other = canonical(key.namespace.clone(), "ETH-USD");
        assert_eq!(
            cache.install(
                other.namespace.clone(),
                other.as_of_source_identity.clone(),
                snapshot("ETH-USD")
            ),
            Err(CacheError::CapacityExceeded)
        );
        assert_eq!(cache.metrics().overflow_rejections, 1);
    }

    #[test]
    fn canonical_source_identity_separates_results_and_duplicate_work_is_visible() {
        let cache = cache(3, 64 * 1024);
        let namespace = CacheNamespace::Live("process-a".into());
        let snapshot = snapshot("BTC-USD");
        cache
            .install(namespace.clone(), "source-set-a".into(), snapshot.clone())
            .unwrap();
        cache
            .install(namespace.clone(), "source-set-a".into(), snapshot.clone())
            .unwrap();
        cache
            .install(namespace.clone(), "source-set-b".into(), snapshot)
            .unwrap();
        assert_eq!(cache.metrics().entries, 2);
        assert_eq!(cache.metrics().duplicate_computes, 0);
        cache.record_duplicate_compute();
        assert_eq!(cache.metrics().duplicate_computes, 1);
    }

    #[test]
    fn unreferenced_lru_entry_is_evicted_but_referenced_entry_is_not() {
        let cache = cache(1, 64 * 1024);
        let first = canonical(CacheNamespace::Live("p".into()), "BTC-USD");
        cache
            .install(
                first.namespace.clone(),
                first.as_of_source_identity.clone(),
                snapshot("BTC-USD"),
            )
            .unwrap();
        let _subscription = cache.acquire(&first, "held").unwrap();
        let second = canonical(CacheNamespace::Live("p".into()), "ETH-USD");
        assert_eq!(
            cache.install(
                second.namespace.clone(),
                second.as_of_source_identity.clone(),
                snapshot("ETH-USD")
            ),
            Err(CacheError::CapacityExceeded)
        );
        assert!(cache.release(&first, "held"));
        cache
            .install(
                second.namespace.clone(),
                second.as_of_source_identity.clone(),
                snapshot("ETH-USD"),
            )
            .unwrap();
        assert_eq!(cache.metrics().evictions, 1);
    }

    #[test]
    fn serialized_byte_cap_rejects_oversized_initial_snapshot() {
        let cache = cache(2, 1);
        let namespace = CacheNamespace::Live("p".into());
        assert_eq!(
            cache.install(namespace, "source-set".into(), snapshot("BTC-USD")),
            Err(CacheError::CapacityExceeded)
        );
        assert_eq!(cache.metrics().overflow_rejections, 1);
    }
}
