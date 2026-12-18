fn update_live_bar_series(
    bars: &mut VecDeque<SignalBar>,
    trade_ids: &mut HashSet<String>,
    timestamp: u64,
    price: f64,
    trade: Option<(f64, bool, Option<&str>)>,
    source_record: Option<&SourceRecordIdentity>,
    interval_ms: u64,
    retention: usize,
) {
    let bucket_start = timestamp / interval_ms * interval_ms;
    if bars
        .back()
        .is_some_and(|bar| bucket_start < bar.start_timestamp_ms)
    {
        // Closed bars are immutable. Late feed events remain available to
        // existing signal logic but cannot rewrite chart/setup history.
        return;
    }
    if bars
        .back()
        .is_none_or(|bar| bucket_start > bar.start_timestamp_ms)
    {
        let gap_before_bars = bars.back_mut().map_or(0, |previous| {
            previous.closed = true;
            bucket_start
                .saturating_sub(previous.start_timestamp_ms)
                .saturating_div(interval_ms)
                .saturating_sub(1)
        });
        trade_ids.clear();
        bars.push_back(SignalBar {
            start_timestamp_ms: bucket_start,
            open: price,
            high: price,
            low: price,
            close: price,
            base_volume: 0.0,
            quote_volume: 0.0,
            taker_buy_volume: 0.0,
            taker_sell_volume: 0.0,
            trade_volume_observed: false,
            closed: false,
            gap_before_bars,
            volume_idempotent: true,
            source_lineage_complete: source_record.is_some_and(SourceRecordIdentity::is_valid),
            source_records: Vec::new(),
            open_timestamp_ms: timestamp,
            close_timestamp_ms: timestamp,
        });
        while bars.len() > retention {
            bars.pop_front();
        }
    }
    if trade
        .and_then(|(_, _, trade_id)| trade_id)
        .is_some_and(|trade_id| trade_ids.contains(trade_id))
    {
        return;
    }
    let Some(bar) = bars.back_mut() else {
        return;
    };
    match source_record.filter(|source| source.is_valid()) {
        Some(source) => {
            if !bar.source_records.contains(source) {
                if bar.source_records.len() < LIVE_BAR_SOURCE_RECORD_LIMIT {
                    bar.source_records.push(source.clone());
                } else {
                    bar.source_lineage_complete = false;
                }
            }
        }
        None => bar.source_lineage_complete = false,
    }
    bar.high = bar.high.max(price);
    bar.low = bar.low.min(price);
    if timestamp < bar.open_timestamp_ms {
        bar.open_timestamp_ms = timestamp;
        bar.open = price;
    }
    if timestamp >= bar.close_timestamp_ms {
        bar.close_timestamp_ms = timestamp;
        bar.close = price;
    }
    if let Some((size, is_buy, trade_id)) = trade {
        bar.trade_volume_observed = true;
        let Some(trade_id) = trade_id.filter(|id| !id.is_empty()) else {
            bar.volume_idempotent = false;
            bar.base_volume += size;
            bar.quote_volume += price * size;
            if is_buy {
                bar.taker_buy_volume += size;
            } else {
                bar.taker_sell_volume += size;
            }
            return;
        };
        if trade_ids.len() >= LIVE_BAR_TRADE_ID_LIMIT {
            bar.volume_idempotent = false;
            return;
        }
        trade_ids.insert(trade_id.to_owned());
        bar.base_volume += size;
        bar.quote_volume += price * size;
        if is_buy {
            bar.taker_buy_volume += size;
        } else {
            bar.taker_sell_volume += size;
        }
    }
}

fn occurrence_parameters(detector: &str) -> BTreeMap<String, f64> {
    let mut parameters = BTreeMap::new();
    let mut add = |key: &str, value: f64| {
        parameters.insert(key.to_owned(), value);
    };
    if detector == "REV-SFP:v1" {
        add("minimum_penetration_atr", 0.10);
        add("maximum_penetration_atr", 0.50);
        add("reclaim_bars", 3.0);
        add("post_confirmation_bars", 10.0);
        add("terminal_close_beyond_sweep_extreme", 1.0);
        add("terminal_expiry_inclusive", 1.0);
        add("pivot_left", 2.0);
        add("pivot_right", 2.0);
    } else {
        match detector {
            "REV-123:v1" => {
                add("confirmed_pivots", 3.0);
                add("point1_class_requires_trend_extreme", 1.0);
                add("point3_class_requires_failed_continuation", 1.0);
                add("confirmation_close_strictly_beyond_point2", 1.0);
                add("invalidation_close_beyond_point1", 1.0);
                add("expiry_bars_after_point3_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "REV-3DRIVE:v1" => {
                add("confirmed_pivots", 5.0);
                add("strictly_progressive_drive_extremes", 1.0);
                add("strictly_progressive_reaction_pivots", 1.0);
                add("confirmation_close_beyond_final_reaction", 1.0);
                add("expiry_bars_after_final_pivot_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "REV-QM:v1" => {
                add("confirmed_pivots", 5.0);
                add("trend_extreme_then_break_of_reaction", 1.0);
                add("retracement_rejects_before_prior_extreme", 1.0);
                add("confirmation_close_strictly_beyond_break_pivot", 1.0);
                add("invalidation_beyond_retest_pivot", 1.0);
                add("expiry_bars_after_retest_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-CUP:v1" => {
                add("confirmed_pivots", 9.0);
                add("left_right_rim_tolerance_depth", 0.15);
                add("minimum_cup_depth_fraction", 0.05);
                add("maximum_cup_depth_fraction", 0.35);
                add("minimum_cup_duration_bars", 6.0);
                add("maximum_cup_duration_bars", 200.0);
                add("maximum_inner_pivot_asymmetry_depth", 0.75);
                add("maximum_handle_retrace_depth", 0.50);
                add("minimum_prior_advance_depth", 0.50);
                add("maximum_cup_midpoint_offset_fraction", 0.30);
                add("expiry_bars_after_handle_confirmation", 30.0);
                add("confirmation_close_strictly_above_rim", 1.0);
                add("invalidation_low_strictly_below_handle", 1.0);
                add("target_rim_height_projection", 1.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-DOUBLE:v1" => {
                add("confirmed_pivots", 4.0);
                add("maximum_equal_extreme_difference_atr", 0.25);
                add("minimum_reaction_depth_atr", 0.75);
                add("minimum_prior_extension_atr", 0.75);
                add("minimum_pivot_separation_bars", 2.0);
                add("maximum_formation_bars", 100.0);
                add("confirmation_close_strictly_beyond_reaction", 1.0);
                add("invalidation_strictly_beyond_outer_extreme", 1.0);
                add("expiry_bars_after_second_extreme_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-HS:v1" => {
                add("confirmed_pivots", 5.0);
                add("maximum_shoulder_difference_atr", 0.50);
                add("minimum_head_prominence_atr", 0.50);
                add("maximum_neckline_difference_atr", 0.75);
                add("confirmation_close_strictly_beyond_projected_neckline", 1.0);
                add("invalidation_strictly_beyond_head", 1.0);
                add("expiry_bars_after_right_shoulder_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-TRIPLE:v1" => {
                add("confirmed_pivots", 6.0);
                add("maximum_extreme_difference_atr", 0.25);
                add("minimum_reaction_depth_atr", 0.75);
                add("minimum_prior_extension_atr", 0.75);
                add("minimum_reaction_separation_bars", 2.0);
                add("maximum_formation_bars", 100.0);
                add("confirmation_close_strictly_beyond_projected_neckline", 1.0);
                add("invalidation_strictly_beyond_outer_extreme", 1.0);
                add("expiry_bars_after_third_extreme_confirmation", 20.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-CHANNEL:v1" => {
                add("shared_confirmed_channel_lines", 1.0);
                add("maximum_parallel_slope_difference_atr", 0.25);
                add("minimum_channel_width_atr", 0.5);
                add("maximum_channel_width_atr", 8.0);
                add("invalidation_close_strictly_outside_channel", 1.0);
                add("expiry_bars_after_channel_confirmation", 20.0);
            }
            "CLASS-RECTANGLE:v1" => {
                add("shared_confirmed_channel_lines", 1.0);
                add("confirmed_alternating_boundary_interactions", 4.0);
                add("minimum_formation_bars", 10.0);
                add("maximum_formation_bars", 100.0);
                add("maximum_boundary_drift_atr", 0.25);
                add("minimum_width_atr", 0.5);
                add("maximum_width_atr", 8.0);
                add("strict_closed_bar_breakout", 1.0);
                add("invalidation_close_reclaims_rectangle", 1.0);
                add("expiry_bars_after_line_confirmation", 20.0);
            }
            "CLASS-ASCENDING-TRIANGLE:v1"
            | "CLASS-DESCENDING-TRIANGLE:v1"
            | "CLASS-SYMMETRIC-TRIANGLE:v1" => {
                add("confirmed_shared_high_low_trendlines", 1.0);
                add("confirmed_pivots", 4.0);
                add(
                    "triangle_shape",
                    match detector {
                        "CLASS-ASCENDING-TRIANGLE:v1" => 1.0,
                        "CLASS-DESCENDING-TRIANGLE:v1" => 2.0,
                        _ => 3.0,
                    },
                );
                add("maximum_flat_boundary_slope_atr", 0.25);
                add("minimum_converging_boundary_slope_atr", 0.25);
                add("minimum_initial_width_atr", 0.5);
                add("maximum_initial_width_atr", 8.0);
                add("minimum_width_reduction_fraction", 0.10);
                add("strict_closed_bar_breakout", 1.0);
                add("expiry_bars_after_line_confirmation", 10.0);
                add("expiry_bars_after_breakout", 10.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "CLASS-RISING-WEDGE:v1" | "CLASS-FALLING-WEDGE:v1" => {
                add("confirmed_pivots", 4.0);
                add(
                    "wedge_shape",
                    if detector == "CLASS-RISING-WEDGE:v1" {
                        1.0
                    } else {
                        2.0
                    },
                );
                add("minimum_converging_boundary_slope_atr", 0.25);
                add("minimum_initial_width_atr", 0.5);
                add("maximum_initial_width_atr", 8.0);
                add("minimum_width_reduction_fraction", 0.10);
                add("expiry_bars_after_line_confirmation", 10.0);
                add("expiry_bars_after_breakout", 10.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "HARM-ABCD:v1" => {
                add("confirmed_pivots", 4.0);
                add("bc_ab_min", 0.382);
                add("bc_ab_max", 0.886);
                add("cd_ab_target", 1.0);
                add("cd_ab_tolerance", 0.10);
                add("completion_zone_width_atr", 0.50);
                add("expiry_bars_after_completion", 10.0);
                add("pivot_left", 2.0);
                add("pivot_right", 2.0);
            }
            "REV-2BAR:v1" | "REV-OUTSIDE:v1" => add("bars_required", 2.0),
            "REV-3BAR:v1" => {
                add("bars_required", 3.0);
                add("middle_body_max_range_fraction", 0.35);
            }
            "REV-PIN:v1" => {
                add("bars_required", 2.0);
                add("wick_body_minimum_multiple", 2.0);
                add("opposite_wick_maximum_body_multiple", 1.0);
                add("bullish_close_minimum_range_fraction", 0.65);
                add("bearish_close_maximum_range_fraction", 0.35);
            }
            "REV-TWEEZER:v1" => {
                add("bars_required", 2.0);
                add("prior_range_tolerance_fraction", 0.05);
                add("relative_tolerance_floor", 1e-8);
            }
            "CONT-IB:v1" => add("bars_required", 3.0),
            "CONT-FAKEY:v1" => {
                add("bars_required", 3.0);
                add("inside_bar_containment_inclusive", 1.0);
                add("single_boundary_break_only", 1.0);
                add("breakout_close_strictly_beyond_boundary", 1.0);
                add("reentry_close_inclusive_inside_range", 1.0);
                add("maximum_reentry_bars", 5.0);
                add("invalidation_close_beyond_failed_break_extreme", 1.0);
                add("expiry_bars_after_breakout", 5.0);
            }
            "CONT-BP:v1" => {
                add("lookback_bars", 20.0);
                add("bars_required", 22.0);
                add("minimum_breakout_clearance_atr", 0.05);
                add("maximum_retest_tolerance_atr", 0.25);
                add("maximum_retest_bars", 10.0);
                add("atr_ranges", 14.0);
            }
            "CONT-H1H2-L1L2:v1" => {
                add("confirmed_trend_swings", 4.0);
                add("maximum_attempts", 2.0);
                add("recent_window_bars", 12.0);
                add("strict_close_beyond_prior_extreme", 1.0);
            }
            "CONT-NR4:v1" | "NR7:v1" => {
                add("bars_required", 16.0);
                add(
                    "preceding_ranges",
                    if detector == "CONT-NR4:v1" { 4.0 } else { 7.0 },
                );
                add("atr_ranges", 14.0);
                add("maximum_range_to_atr_ratio", 0.8);
            }
            "CONT-SQUEEZE:v1" => {
                add("bars_required", 21.0);
                add("contraction_ranges", 5.0);
                add("maximum_contraction_to_atr_ratio", 0.70);
                add("breakout_lookback_bars", 20.0);
                add("minimum_expansion_to_atr_ratio", 1.50);
                add("minimum_volume_to_median_ratio", 2.0);
                add("minimum_signed_flow", 0.30);
                add("atr_ranges", 14.0);
                add("median_volume_lookback_bars", 20.0);
            }
            _ => return BTreeMap::new(),
        }
    }
    parameters
}

fn catalogue_id_for_detector(detector: &str) -> Option<&'static str> {
    match detector {
        "REV-2BAR:v1" => Some("REV-2BAR"),
        "REV-3BAR:v1" => Some("REV-3BAR"),
        "REV-PIN:v1" => Some("REV-PIN"),
        "REV-OUTSIDE:v1" => Some("REV-OUTSIDE"),
        "REV-TWEEZER:v1" => Some("REV-TWEEZER"),
        "REV-123:v1" => Some("REV-123"),
        "REV-3DRIVE:v1" => Some("REV-3DRIVE"),
        "REV-QM:v1" => Some("REV-QM"),
        "CLASS-CUP:v1" => Some("CLASS-CUP"),
        "CLASS-DOUBLE:v1" => Some("CLASS-DOUBLE"),
        "CLASS-HS:v1" => Some("CLASS-HS"),
        "CLASS-TRIPLE:v1" => Some("CLASS-TRIPLE"),
        "CLASS-CHANNEL:v1" => Some("CLASS-CHANNEL"),
        "CLASS-RECTANGLE:v1" => Some("CLASS-RECTANGLE"),
        "CLASS-ASCENDING-TRIANGLE:v1" => Some("CLASS-ASCENDING-TRIANGLE"),
        "CLASS-DESCENDING-TRIANGLE:v1" => Some("CLASS-DESCENDING-TRIANGLE"),
        "CLASS-SYMMETRIC-TRIANGLE:v1" => Some("CLASS-SYMMETRIC-TRIANGLE"),
        "CLASS-RISING-WEDGE:v1" => Some("CLASS-RISING-WEDGE"),
        "CLASS-FALLING-WEDGE:v1" => Some("CLASS-FALLING-WEDGE"),
        "HARM-ABCD:v1" => Some("HARM-ABCD"),
        "REV-SFP:v1" => Some("REV-SFP"),
        "CONT-IB:v1" => Some("CONT-IB"),
        "CONT-FAKEY:v1" => Some("CONT-FAKEY"),
        "CONT-BP:v1" => Some("CONT-BP"),
        "CONT-H1H2-L1L2:v1" => Some("CONT-H1H2-L1L2"),
        "CONT-NR4:v1" => Some("CONT-NR4"),
        "NR7:v1" => Some("NR7"),
        "CONT-SQUEEZE:v1" => Some("CONT-SQUEEZE"),
        _ => None,
    }
}

fn parameters_sha256(parameters: &BTreeMap<String, f64>) -> Option<String> {
    let bytes = serde_json::to_vec(parameters).ok()?;
    let digest = Sha256::digest(bytes);
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn mint_structure_occurrence_identity(detector: &str) -> Option<StructureOccurrenceIdentity> {
    mint_structure_occurrence_identity_with_direction(detector, None)
}

fn mint_structure_occurrence_identity_with_direction(
    detector: &str,
    structure_direction: Option<&str>,
) -> Option<StructureOccurrenceIdentity> {
    let parameters = occurrence_parameters(detector);
    let catalogue_id = catalogue_id_for_detector(detector)?;
    if parameters.is_empty() {
        return None;
    }
    // OS entropy only; the ID is independent of event identity, timestamps and market data.
    let mut bytes = [0u8; 16];
    File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let opportunity_cluster_id = format!(
        "op1-{}",
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    Some(StructureOccurrenceIdentity {
        catalogue_id: catalogue_id.to_owned(),
        detector_version: detector.to_owned(),
        variant_id: "default".to_owned(),
        parameters_sha256: parameters_sha256(&parameters)?,
        parameters,
        detector_occurrence_id: opportunity_cluster_id.clone(),
        opportunity_cluster_id,
        producer_opportunity: None,
        opportunity_association_schema: String::new(),
        opportunity_family: String::new(),
        opportunity_created_at_ms: None,
        opportunity_schema_version: None,
        canonical_opportunity_disposition:
            CanonicalOpportunityDisposition::MissingProducerAssociation,
        source_records: None,
        source_event_ids: None,
        structure_direction: structure_direction
            .filter(|direction| matches!(*direction, "bullish" | "bearish"))
            .map(str::to_owned),
        sfp_direction: None,
        sfp_sweep_extreme: None,
        sfp_expiry_at_ms: None,
    })
}

fn valid_structure_identity_checkpoint(checkpoint: &StructureIdentityCheckpoint) -> bool {
    let invalidation_sentinel = is_structure_checkpoint_invalidation_sentinel(checkpoint);
    let valid_cursor = match (checkpoint.closed_bar_epoch, checkpoint.closed_bar_cursor) {
        (Some(epoch), Some(cursor)) => invalidation_sentinel || (epoch > 0 && cursor > 0),
        _ => false,
    };
    if checkpoint.version != 1
        || checkpoint.symbol.trim().is_empty()
        || checkpoint.symbol.len() > 32
        || checkpoint.watermark > i64::MAX as u64
        || !valid_cursor
        || checkpoint
            .closed_bar_epoch
            .is_some_and(|value| value > i64::MAX as u64)
        || checkpoint
            .closed_bar_cursor
            .is_some_and(|value| value > i64::MAX as u64)
        || checkpoint.occurrences.len() > 64
    {
        return false;
    }
    let mut detectors = BTreeSet::new();
    let mut occurrence_ids = BTreeSet::new();
    let mut ids = BTreeMap::<
        &str,
        Option<(
            &ProducerOpportunityIdentity,
            &str,
            &str,
            Option<u64>,
            Option<u16>,
            Option<&Vec<SourceRecordIdentity>>,
        )>,
    >::new();
    checkpoint.occurrences.iter().all(|identity| {
        !identity.detector_version.is_empty()
            && identity.detector_version.len() <= 64
            && catalogue_id_for_detector(&identity.detector_version)
                == Some(identity.catalogue_id.as_str())
            && identity.catalogue_id.len() <= 64
            && !identity.variant_id.is_empty()
            && identity.variant_id.len() <= 48
            && identity.opportunity_cluster_id.len() <= 512
            && if let Some(producer_opportunity) = &identity.producer_opportunity {
                producer_opportunity.is_valid()
                    && identity.canonical_opportunity_disposition
                        == CanonicalOpportunityDisposition::Associated
                    && identity.opportunity_association_schema == "producer_episode:v1"
                    && !identity.opportunity_family.is_empty()
                    && identity.opportunity_family.len() <= 64
                    && identity.opportunity_family.is_ascii()
                    && identity
                        .opportunity_created_at_ms
                        .is_some_and(|time| time > 0)
                    && identity
                        .opportunity_schema_version
                        .is_some_and(|version| version > 0)
                    && producer_opportunity.canonical_root_id().as_deref()
                        == Some(identity.opportunity_cluster_id.as_str())
                    && identity.detector_occurrence_id.len() == 36
                    && identity.detector_occurrence_id.starts_with("op1-")
                    && identity.detector_occurrence_id != identity.opportunity_cluster_id
                    && identity.source_records.as_ref().is_some_and(|records| {
                        let mut unique = BTreeSet::new();
                        (1..=LIVE_BAR_SOURCE_RECORD_LIMIT).contains(&records.len())
                            && records
                                .iter()
                                .all(|record| record.is_valid() && unique.insert(record))
                    })
            } else {
                identity.opportunity_cluster_id.len() == 36
                    && identity.opportunity_cluster_id.starts_with("op1-")
                    && identity.canonical_opportunity_disposition
                        != CanonicalOpportunityDisposition::Associated
                    && identity.opportunity_association_schema.is_empty()
                    && identity.opportunity_family.is_empty()
                    && identity.opportunity_created_at_ms.is_none()
                    && identity.opportunity_schema_version.is_none()
                    && identity.source_records.is_none()
            }
            && identity.parameters_sha256.len() == 64
            && identity
                .parameters_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            && identity.parameters.len() <= 16
            && identity.parameters.values().all(|value| value.is_finite())
            && identity
                .structure_direction
                .as_deref()
                .map_or(true, |direction| matches!(direction, "bullish" | "bearish"))
            && parameters_sha256(&identity.parameters).as_deref()
                == Some(identity.parameters_sha256.as_str())
            && detectors.insert(identity.detector_version.as_str())
            && (identity.detector_occurrence_id.is_empty()
                || (identity.detector_occurrence_id.len() == 36
                    && identity.detector_occurrence_id.starts_with("op1-")
                    && occurrence_ids.insert(identity.detector_occurrence_id.as_str())))
            && if let Some(producer_opportunity) = identity.producer_opportunity.as_ref() {
                if let Some(existing) = ids.get(identity.opportunity_cluster_id.as_str()) {
                    *existing
                        == Some((
                            producer_opportunity,
                            identity.opportunity_association_schema.as_str(),
                            identity.opportunity_family.as_str(),
                            identity.opportunity_created_at_ms,
                            identity.opportunity_schema_version,
                            identity.source_records.as_ref(),
                        ))
                } else {
                    ids.insert(
                        identity.opportunity_cluster_id.as_str(),
                        Some((
                            producer_opportunity,
                            identity.opportunity_association_schema.as_str(),
                            identity.opportunity_family.as_str(),
                            identity.opportunity_created_at_ms,
                            identity.opportunity_schema_version,
                            identity.source_records.as_ref(),
                        )),
                    );
                    true
                }
            } else if ids.contains_key(identity.opportunity_cluster_id.as_str()) {
                false
            } else {
                ids.insert(identity.opportunity_cluster_id.as_str(), None);
                true
            }
    })
}

fn is_structure_checkpoint_invalidation_sentinel(checkpoint: &StructureIdentityCheckpoint) -> bool {
    checkpoint.closed_bar_epoch == Some(0)
        && checkpoint.closed_bar_cursor == Some(0)
        && checkpoint.occurrences.is_empty()
}

fn set_projection_identity(
    fields: (
        &mut Option<String>,
        &mut Option<String>,
        &mut Option<u16>,
        &mut Option<String>,
        &mut Option<String>,
        &mut Option<String>,
        &mut Option<BTreeMap<String, f64>>,
    ),
    identity: &StructureOccurrenceIdentity,
) {
    let associated =
        identity.canonical_opportunity_disposition == CanonicalOpportunityDisposition::Associated;
    *fields.0 = associated.then(|| identity.opportunity_cluster_id.clone());
    *fields.1 = Some(identity.catalogue_id.clone());
    *fields.2 = associated.then_some(1);
    *fields.3 = Some(identity.detector_version.clone());
    *fields.4 = Some(identity.variant_id.clone());
    *fields.5 = Some(identity.parameters_sha256.clone());
    *fields.6 = Some(identity.parameters.clone());
}

impl SignalEngine {
    /// Apply an upstream causal association to currently active detector
    /// occurrences. The resulting root is persisted by the existing identity
    /// checkpoint; unknown or conflicting references leave state unchanged.
    pub fn apply_structure_opportunity_association(
        &mut self,
        association: &StructureOpportunityAssociation,
    ) -> CanonicalOpportunityDisposition {
        let active = self
            .structure_occurrence_identities
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let projected = match association.apply_to_occurrences(&active) {
            Ok(projected) => projected,
            Err(disposition) => {
                for reference in &association.occurrences {
                    if let Some(identity) = self
                        .structure_occurrence_identities
                        .get_mut(&reference.detector_version)
                        .filter(|identity| {
                            identity.detector_occurrence_id == reference.detector_occurrence_id
                                && identity.producer_opportunity.is_none()
                        })
                    {
                        identity.canonical_opportunity_disposition = disposition.clone();
                    }
                }
                return disposition;
            }
        };
        for identity in projected {
            self.structure_occurrence_identities
                .insert(identity.detector_version.clone(), identity);
        }
        CanonicalOpportunityDisposition::Associated
    }

    fn advance_structure_bar_event(&mut self, close_time_ms: u64, close: f64) {
        if self.structure_closed_bar_cursor.is_some() {
            self.structure_closed_bar_cursor = self
                .structure_closed_bar_cursor
                .map(|value| value.saturating_add(1));
            self.structure_closed_bar_epoch = self
                .structure_closed_bar_epoch
                .map(|value| value.saturating_add(1));
        } else if self.structure_identity_checkpoint_ready {
            self.structure_closed_bar_cursor = Some(1);
            self.structure_closed_bar_epoch = Some(1);
        }
        self.structure_last_closed_close = Some(close);
        self.structure_last_completed_at = Some(close_time_ms);
    }

    fn invalidate_structure_checkpoint_continuity(
        &mut self,
        availability: crate::market_structure::Availability,
    ) {
        self.structure_input_availability = Some(availability);
        self.structure_model = crate::market_structure::MarketStructureModel::new(
            crate::market_structure::Config::default(),
        );
        self.structure_closed_bar_epoch = None;
        self.structure_closed_bar_cursor = None;
        self.structure_last_terminal_sfp = None;
        self.structure_occurrence_identities.clear();
        self.structure_occurrence_armed.clear();
        self.structure_checkpoint_candle = None;
        self.structure_checkpoint_source_records.clear();
        self.structure_checkpoint_lineage_complete = false;
        self.structure_last_completed_at = None;
        self.structure_last_closed_close = None;
        self.structure_last_volume_complete = None;
        self.structure_clean_bars_since_reset = 0;
        self.structure_reset_generation = self.structure_reset_generation.saturating_add(1);
    }

    /// Start a fresh derived checkpoint generation from the exact retained head
    /// candle after a durable invalidation marker has been acknowledged.
    pub fn reseed_structure_checkpoint_from_candle(
        &mut self,
        checkpoint: &StructureClosedCandleCheckpoint,
    ) -> bool {
        if !checkpoint.is_valid() {
            return false;
        }
        self.invalidate_structure_checkpoint_continuity(
            crate::market_structure::Availability::OutOfOrder,
        );
        self.structure_identity_checkpoint_ready = true;
        let availability = self.structure_model.update_with_source_lineage(
            checkpoint.candle,
            checkpoint.source_records.clone(),
            checkpoint.source_lineage_complete,
        );
        if matches!(
            availability,
            crate::market_structure::Availability::InvalidInput
                | crate::market_structure::Availability::OutOfOrder
        ) {
            return false;
        }
        self.structure_input_availability = Some(crate::market_structure::Availability::OutOfOrder);
        self.structure_checkpoint_candle = Some(checkpoint.candle);
        self.structure_checkpoint_source_records = checkpoint.source_records.clone();
        self.structure_checkpoint_lineage_complete = checkpoint.source_lineage_complete;
        self.advance_structure_bar_event(checkpoint.candle.close_time_ms, checkpoint.candle.close);
        // The retained candle's volume completeness is not separately encoded;
        // require 16 subsequent complete live bars before identities recover.
        self.structure_last_volume_complete = None;
        self.structure_clean_bars_since_reset = 0;
        true
    }

    /// Restore source-issued detector identities before this engine ingests new events.
    /// Passing `None` deliberately leaves all in-flight occurrences unknown; a fresh
    /// identity can be minted only after that detector first returns `no_match`.
    pub fn restore_structure_identity_checkpoint(
        &mut self,
        symbol: impl AsRef<str>,
        checkpoint: Option<StructureIdentityCheckpoint>,
    ) {
        let symbol = symbol.as_ref();
        self.structure_identity_checkpoint_ready = true;
        self.structure_occurrence_identities.clear();
        self.structure_occurrence_armed.clear();
        self.structure_identity_watermark = 0;
        self.structure_closed_bar_epoch = None;
        self.structure_closed_bar_cursor = None;
        self.structure_last_terminal_sfp = None;
        let Some(checkpoint) = checkpoint.filter(|checkpoint| {
            checkpoint.symbol == symbol && valid_structure_identity_checkpoint(checkpoint)
        }) else {
            return;
        };
        self.structure_identity_watermark = checkpoint.watermark;
        self.structure_closed_bar_epoch = checkpoint.closed_bar_epoch;
        self.structure_closed_bar_cursor = checkpoint.closed_bar_cursor;
        for mut occurrence in checkpoint.occurrences {
            // Checkpoints written before detector-local IDs were separated
            // stored that ID in opportunity_cluster_id. Preserve that exact
            // detector occurrence on restore; do not invent a replacement.
            if occurrence.detector_occurrence_id.is_empty()
                && occurrence.producer_opportunity.is_none()
            {
                occurrence.detector_occurrence_id = occurrence.opportunity_cluster_id.clone();
            }
            self.structure_occurrence_identities
                .insert(occurrence.detector_version.clone(), occurrence);
        }
    }

    /// Copy the bounded current identity state for the acknowledged SQLite writer.
    pub fn structure_identity_checkpoint(&self, symbol: &str) -> StructureIdentityCheckpoint {
        StructureIdentityCheckpoint {
            version: 1,
            symbol: symbol.to_owned(),
            watermark: self.structure_identity_watermark,
            closed_bar_epoch: self.structure_closed_bar_epoch,
            closed_bar_cursor: self.structure_closed_bar_cursor,
            occurrences: self
                .structure_occurrence_identities
                .values()
                .cloned()
                .collect(),
        }
    }

    fn apply_structure_identities(
        &mut self,
        reversals: &mut [StructureReversalProjection],
        continuations: &mut [StructureContinuationProjection],
    ) {
        self.apply_structure_identities_with_episode(reversals, continuations, None);
    }

    fn apply_structure_identities_with_episode(
        &mut self,
        reversals: &mut [StructureReversalProjection],
        continuations: &mut [StructureContinuationProjection],
        episode: Option<&crate::market_structure::FakeyOpportunityEpisode>,
    ) {
        let fakey_developing = continuations.iter().any(|projection| {
            projection.detector_id == "CONT-FAKEY:v1"
                && projection.lifecycle_state.as_deref() == Some("developing")
        });
        if self.structure_identity_checkpoint_ready && fakey_developing {
            if let Some(episode) = episode {
                for (detector, occurrence_id) in &episode.projection_occurrences {
                    if !matches!(detector.as_str(), "CONT-IB:v1" | "CONT-FAKEY:v1") {
                        continue;
                    }
                    if let Some(existing) = self.structure_occurrence_identities.get(detector) {
                        if existing.detector_occurrence_id != *occurrence_id {
                            continue;
                        }
                        continue;
                    }
                    let Some(projection) = continuations
                        .iter()
                        .find(|projection| projection.detector_id == *detector)
                    else {
                        continue;
                    };
                    let occurrence_is_current = match detector.as_str() {
                        "CONT-IB:v1" => {
                            projection.result == "match"
                                && projection.breakout_at_ms == Some(episode.created_at_ms)
                        }
                        "CONT-FAKEY:v1" => {
                            projection.lifecycle_state.as_deref() == Some("developing")
                        }
                        _ => false,
                    };
                    if !occurrence_is_current {
                        continue;
                    }
                    let Some(mut identity) = mint_structure_occurrence_identity_with_direction(
                        detector,
                        projection.direction.as_deref(),
                    ) else {
                        return;
                    };
                    identity.detector_occurrence_id = occurrence_id.clone();
                    identity.opportunity_cluster_id = occurrence_id.clone();
                    self.structure_occurrence_armed.remove(detector);
                    self.structure_identity_watermark =
                        self.structure_identity_watermark.saturating_add(1);
                    self.structure_occurrence_identities
                        .insert(detector.clone(), identity);
                }
            }
        }
        for projection in reversals
            .iter_mut()
            .filter(|p| p.detector_id == "REV-SFP:v1")
        {
            projection.terminal_disposition = None;
            if projection.result != "no_match"
                || projection.availability != "available"
                || matches!(
                    projection.market_stream_status.as_str(),
                    "gap" | "out_of_order" | "restarted" | "stale"
                )
                || projection.gap_count != 0
                || projection.rejected_out_of_order != 0
            {
                continue;
            }
            let (Some(cursor), Some(epoch), Some(source_time)) = (
                self.structure_closed_bar_cursor,
                self.structure_closed_bar_epoch,
                projection.observed_at_ms,
            ) else {
                continue;
            };
            let Some(identity) = self.structure_occurrence_identities.get_mut("REV-SFP:v1") else {
                continue;
            };
            let reason = match (
                identity.sfp_direction.as_deref(),
                identity.sfp_sweep_extreme,
            ) {
                (Some("bearish"), Some(extreme))
                    if self
                        .structure_last_closed_close
                        .is_some_and(|close| close > extreme) =>
                {
                    Some(TerminalStructureReason::Invalidated)
                }
                (Some("bullish"), Some(extreme))
                    if self
                        .structure_last_closed_close
                        .is_some_and(|close| close < extreme) =>
                {
                    Some(TerminalStructureReason::Invalidated)
                }
                _ => None,
            }
            .or_else(|| {
                identity
                    .sfp_expiry_at_ms
                    .filter(|expiry| source_time >= *expiry)
                    .map(|_| TerminalStructureReason::Expired)
            });
            if let Some(reason) = reason {
                projection.result = match reason {
                    TerminalStructureReason::Invalidated => "terminal_invalidated",
                    TerminalStructureReason::Expired => "terminal_expired",
                }
                .to_owned();
                projection.terminal_disposition = Some(TerminalStructureDisposition {
                    reason,
                    detector_id: "REV-SFP:v1".to_owned(),
                    opportunity_cluster_id: if identity.canonical_opportunity_disposition
                        == CanonicalOpportunityDisposition::Associated
                    {
                        identity.opportunity_cluster_id.clone()
                    } else {
                        String::new()
                    },
                    source_time_ms: source_time,
                    event_epoch: epoch,
                    cursor,
                });
            }
        }
        // Classical pattern detectors intentionally publish direction=None
        // after a lifecycle ends. Reuse only the direction captured with this
        // exact occurrence when it first matched; do not derive it from the
        // invalidation geometry or current market state.
        for projection in reversals.iter_mut().filter(|projection| {
            matches!(
                projection.detector_id.as_str(),
                "CLASS-RECTANGLE:v1"
                    | "CLASS-ASCENDING-TRIANGLE:v1"
                    | "CLASS-DESCENDING-TRIANGLE:v1"
                    | "CLASS-SYMMETRIC-TRIANGLE:v1"
                    | "CLASS-RISING-WEDGE:v1"
                    | "CLASS-FALLING-WEDGE:v1"
            )
        }) {
            projection.terminal_disposition = None;
            if projection.result != "no_match"
                || projection.availability != "available"
                || matches!(
                    projection.market_stream_status.as_str(),
                    "gap" | "out_of_order" | "restarted" | "stale"
                )
                || projection.gap_count != 0
                || projection.rejected_out_of_order != 0
            {
                continue;
            }
            let (Some(source_time), Some(observed_time), Some(epoch), Some(cursor)) = (
                projection.invalidated_at_ms,
                projection.observed_at_ms,
                self.structure_closed_bar_epoch,
                self.structure_closed_bar_cursor,
            ) else {
                continue;
            };
            if source_time != observed_time
                || self.structure_last_completed_at != Some(observed_time)
            {
                continue;
            }
            let Some(identity) = self
                .structure_occurrence_identities
                .get(&projection.detector_id)
                .filter(|identity| identity.structure_direction.is_some())
            else {
                continue;
            };
            projection.result = "terminal_invalidated".to_owned();
            projection.direction = identity.structure_direction.clone();
            projection.terminal_disposition = Some(TerminalStructureDisposition {
                reason: TerminalStructureReason::Invalidated,
                detector_id: projection.detector_id.clone(),
                opportunity_cluster_id: if identity.canonical_opportunity_disposition
                    == CanonicalOpportunityDisposition::Associated
                {
                    identity.opportunity_cluster_id.clone()
                } else {
                    String::new()
                },
                source_time_ms: source_time,
                event_epoch: epoch,
                cursor,
            });
        }
        for (detector, result, direction, _bars_required, identity_fields) in reversals
            .iter_mut()
            .map(|p| {
                (
                    &p.detector_id,
                    &p.result,
                    &mut p.direction,
                    0usize,
                    (
                        &mut p.opportunity_cluster_id,
                        &mut p.catalogue_id,
                        &mut p.opportunity_identity_version,
                        &mut p.detector_version,
                        &mut p.variant_id,
                        &mut p.parameters_sha256,
                        &mut p.parameters,
                    ),
                )
            })
            .chain(continuations.iter_mut().map(|p| {
                (
                    &p.detector_id,
                    &p.result,
                    &mut p.direction,
                    0usize,
                    (
                        &mut p.opportunity_cluster_id,
                        &mut p.catalogue_id,
                        &mut p.opportunity_identity_version,
                        &mut p.detector_version,
                        &mut p.variant_id,
                        &mut p.parameters_sha256,
                        &mut p.parameters,
                    ),
                )
            }))
        {
            *identity_fields.0 = None;
            *identity_fields.1 = None;
            *identity_fields.2 = None;
            *identity_fields.3 = None;
            *identity_fields.4 = None;
            *identity_fields.5 = None;
            *identity_fields.6 = None;
            if result == "no_match" && detector == "REV-SFP:v1" {
                if let Some(identity) = self.structure_occurrence_identities.get(detector) {
                    set_projection_identity(identity_fields, identity);
                } else {
                    self.structure_occurrence_armed.insert(detector.clone());
                }
            } else if result == "no_match"
                && detector == "CONT-FAKEY:v1"
                && fakey_developing
                && episode.is_some()
            {
                // Keep producer membership durably, but do not publish an
                // actionable canonical ID on a no-match Developing projection.
            } else if result == "no_match" {
                self.structure_occurrence_identities.remove(detector);
                self.structure_occurrence_armed.insert(detector.clone());
            } else if result == "unavailable" {
                // A detector gap/reset makes continuity unknowable. Do not
                // carry an old ID through unavailable state or arm a new ID
                // until a clean no-match transition is observed.
                self.structure_occurrence_identities.remove(detector);
                self.structure_occurrence_armed.remove(detector);
            } else if result == "match" {
                if !self.structure_occurrence_identities.contains_key(detector)
                    && self.structure_identity_checkpoint_ready
                    && self.structure_occurrence_armed.remove(detector)
                {
                    if let Some(identity) = mint_structure_occurrence_identity_with_direction(
                        detector,
                        direction.as_deref(),
                    ) {
                        self.structure_identity_watermark =
                            self.structure_identity_watermark.saturating_add(1);
                        self.structure_occurrence_identities
                            .insert(detector.clone(), identity);
                    }
                }
                if let Some(identity) = self.structure_occurrence_identities.get(detector) {
                    set_projection_identity(identity_fields, identity);
                }
            } else if result.starts_with("terminal_") {
                if let Some(identity) = self.structure_occurrence_identities.get(detector) {
                    set_projection_identity(identity_fields, identity);
                }
            }
        }
        for projection in reversals
            .iter()
            .filter(|p| p.detector_id == "REV-SFP:v1" && p.result == "match")
        {
            if let Some(identity) = self.structure_occurrence_identities.get_mut("REV-SFP:v1") {
                identity.sfp_direction = projection.direction.clone();
                identity.sfp_sweep_extreme = projection.sweep_extreme;
                identity.sfp_expiry_at_ms = projection.expiry_at_ms;
            }
        }
        for projection in reversals
            .iter()
            .filter(|p| p.terminal_disposition.is_some())
        {
            self.structure_occurrence_identities
                .remove(&projection.detector_id);
        }
        if fakey_developing {
            if let Some(episode) = episode {
                let association = StructureOpportunityAssociation {
                    version: 1,
                    association_schema: "producer_episode:v1".to_owned(),
                    opportunity_family: episode.lifecycle_family.clone(),
                    created_at_ms: episode.created_at_ms,
                    episode_schema_version: episode.schema_version,
                    producer_opportunity: ProducerOpportunityIdentity {
                        producer_namespace: episode.producer_namespace.clone(),
                        source_epoch: episode.source_epoch.clone(),
                        causal_episode_id: episode.causal_episode_id.clone(),
                    },
                    source_records: episode.source_records.clone(),
                    occurrences: episode
                        .projection_occurrences
                        .iter()
                        .map(|(detector_version, detector_occurrence_id)| {
                            StructureOpportunityOccurrenceRef {
                                detector_version: detector_version.clone(),
                                detector_occurrence_id: detector_occurrence_id.clone(),
                            }
                        })
                        .collect(),
                };
                if self.apply_structure_opportunity_association(&association)
                    == CanonicalOpportunityDisposition::Associated
                {
                    for projection in continuations.iter_mut().filter(|projection| {
                        projection.result == "match"
                            && episode
                                .projection_occurrences
                                .iter()
                                .any(|(detector, _)| detector == &projection.detector_id)
                    }) {
                        if let Some(identity) = self
                            .structure_occurrence_identities
                            .get(&projection.detector_id)
                        {
                            projection.opportunity_cluster_id =
                                Some(identity.opportunity_cluster_id.clone());
                            projection.catalogue_id = Some(identity.catalogue_id.clone());
                            projection.opportunity_identity_version = Some(1);
                            projection.detector_version = Some(identity.detector_version.clone());
                            projection.variant_id = Some(identity.variant_id.clone());
                            projection.parameters_sha256 = Some(identity.parameters_sha256.clone());
                            projection.parameters = Some(identity.parameters.clone());
                        }
                    }
                }
            }
        }
        // Never let a malformed checkpoint or future detector expansion grow state unbounded.
        while self.structure_occurrence_identities.len() > 64 {
            if let Some(key) = self.structure_occurrence_identities.keys().next().cloned() {
                self.structure_occurrence_identities.remove(&key);
            }
        }
        while self.structure_occurrence_armed.len() > 64 {
            if let Some(key) = self.structure_occurrence_armed.iter().next().cloned() {
                self.structure_occurrence_armed.remove(&key);
            }
        }
    }

    fn ingest_structure_trade(
        &mut self,
        timestamp: u64,
        price: f64,
        size: f64,
        is_buy: bool,
        trade_id: Option<&str>,
    ) {
        self.ingest_structure_trade_with_source(timestamp, price, size, is_buy, trade_id, None);
    }

    fn ingest_structure_trade_with_source(
        &mut self,
        timestamp: u64,
        price: f64,
        size: f64,
        is_buy: bool,
        trade_id: Option<&str>,
        source_record: Option<&SourceRecordIdentity>,
    ) {
        const INTERVAL_MS: u64 = 60_000;
        const MAX_TRADE_IDS_PER_BAR: usize = 65_536;
        const CLEAN_RECOVERY_BARS: u8 = 16;
        let bucket = timestamp / INTERVAL_MS * INTERVAL_MS;
        if self
            .structure_suppressed_bucket
            .is_some_and(|suppressed| bucket <= suppressed)
        {
            if self
                .structure_last_trade_at
                .is_none_or(|last| timestamp >= last)
            {
                self.structure_last_trade_at = Some(timestamp);
            }
            return;
        }
        if self.structure_suppressed_bucket.is_some() {
            self.structure_suppressed_bucket = None;
        }
        if self
            .structure_last_trade_at
            .is_some_and(|last| timestamp < last)
        {
            self.structure_input_availability =
                Some(crate::market_structure::Availability::OutOfOrder);
            self.structure_model = crate::market_structure::MarketStructureModel::new(
                crate::market_structure::Config::default(),
            );
            self.structure_clean_bars_since_reset = 0;
            self.structure_reset_generation = self.structure_reset_generation.saturating_add(1);
            self.structure_last_completed_at = None;
            self.structure_last_volume_complete = None;
            if self
                .structure_current_bar
                .as_ref()
                .is_some_and(|bar| bucket == bar.start_ms)
            {
                self.structure_current_bar = None;
                self.structure_trade_ids.clear();
                self.structure_suppressed_bucket = Some(bucket);
            }
            return;
        }
        let mut completed = None;
        if self
            .structure_current_bar
            .as_ref()
            .is_some_and(|bar| bucket < bar.start_ms)
        {
            self.structure_input_availability =
                Some(crate::market_structure::Availability::OutOfOrder);
            return;
        }
        if self
            .structure_current_bar
            .as_ref()
            .is_some_and(|bar| bucket > bar.start_ms)
        {
            completed = self.structure_current_bar.take();
            self.structure_trade_ids.clear();
        }

        let identified_id = trade_id.filter(|id| !id.is_empty());
        let volume_event_complete = if let Some(id) = identified_id {
            if self.structure_trade_ids.contains(id) {
                return;
            }
            if self.structure_trade_ids.len() < MAX_TRADE_IDS_PER_BAR {
                self.structure_trade_ids.insert(id.to_owned());
                true
            } else {
                false
            }
        } else {
            false
        };
        self.structure_last_trade_at = Some(timestamp);

        match self.structure_current_bar.as_mut() {
            Some(bar) => {
                bar.high = bar.high.max(price);
                bar.low = bar.low.min(price);
                bar.close = price;
                if bar.volume_complete && volume_event_complete {
                    bar.volume += size;
                    bar.signed_volume += if is_buy { size } else { -size };
                } else {
                    // Incomplete IDs make the entire candle's volume and flow unprovable.
                    bar.volume_complete = false;
                }
            }
            None => {
                self.structure_current_bar = Some(StructureTradeBar {
                    start_ms: bucket,
                    open: price,
                    high: price,
                    low: price,
                    close: price,
                    volume: if volume_event_complete { size } else { 0.0 },
                    signed_volume: if volume_event_complete && is_buy {
                        size
                    } else if volume_event_complete {
                        -size
                    } else {
                        0.0
                    },
                    volume_complete: volume_event_complete,
                    source_records: source_record
                        .filter(|source| source.is_valid())
                        .cloned()
                        .into_iter()
                        .collect(),
                    lineage_complete: source_record.is_some_and(SourceRecordIdentity::is_valid),
                });
            }
        }
        if let Some(bar) = self.structure_current_bar.as_mut() {
            match source_record.filter(|source| source.is_valid()) {
                Some(source) => {
                    if !bar.source_records.contains(source) {
                        if bar.source_records.len() < LIVE_BAR_SOURCE_RECORD_LIMIT {
                            bar.source_records.push(source.clone());
                        } else {
                            bar.lineage_complete = false;
                        }
                    }
                }
                None => bar.lineage_complete = false,
            }
        }
        if let Some(bar) = completed {
            // Keep the source candle's actual one-minute bounds in the model so
            // gap detection remains correct. Track the later knowledge time
            // separately for causal projection.
            let close_time_ms = bar.start_ms.saturating_add(INTERVAL_MS - 1);
            let candle = crate::market_structure::Candle {
                open_time_ms: bar.start_ms,
                close_time_ms,
                open: bar.open,
                high: bar.high,
                low: bar.low,
                close: bar.close,
                volume: if bar.volume_complete { bar.volume } else { 0.0 },
                signed_flow: (bar.volume_complete && bar.volume > 0.0)
                    .then_some(bar.signed_volume / bar.volume),
                closed: true,
            };
            let availability = self.structure_model.update_with_source_lineage(
                candle,
                bar.source_records.clone(),
                bar.lineage_complete,
            );
            if matches!(
                availability,
                crate::market_structure::Availability::InvalidInput
                    | crate::market_structure::Availability::OutOfOrder
            ) {
                // A rejected candle cannot advance the durable event cursor. Start
                // a new, unknown-identity checkpoint generation so the next valid
                // candle is written as cursor 1 and the writer drops stale model
                // tail state atomically with that first checkpoint.
                self.invalidate_structure_checkpoint_continuity(availability);
                return;
            }
            self.structure_checkpoint_candle = Some(candle);
            self.structure_checkpoint_source_records = bar.source_records;
            self.structure_checkpoint_lineage_complete = bar.lineage_complete;
            // This cursor is Insights-owned event order, not an exchange/feed
            // cursor. Source time is the completed candle's inclusive close.
            self.advance_structure_bar_event(close_time_ms, bar.close);
            self.structure_last_volume_complete = Some(bar.volume_complete);
            if bar.volume_complete {
                self.structure_clean_bars_since_reset =
                    self.structure_clean_bars_since_reset.saturating_add(1);
            } else {
                self.structure_clean_bars_since_reset = 0;
            }
            if matches!(
                self.structure_input_availability,
                Some(
                    crate::market_structure::Availability::OutOfOrder
                        | crate::market_structure::Availability::InvalidInput
                )
            ) && self.structure_clean_bars_since_reset >= CLEAN_RECOVERY_BARS
            {
                self.structure_input_availability = None;
            }
        }
    }

    fn structure_projection(
        &mut self,
        now: u64,
    ) -> (
        Vec<StructureReversalProjection>,
        Vec<StructureContinuationProjection>,
    ) {
        use crate::market_structure::{ContinuationResult, ReversalResult};
        let snapshot = self.structure_model.snapshot_at(now);
        let producer_episode = snapshot
            .continuations
            .iter()
            .find_map(|assessment| assessment.producer_episode.clone());
        let availability = self
            .structure_input_availability
            .unwrap_or(snapshot.status.availability);
        let not_yet_known = self
            .structure_last_completed_at
            .is_some_and(|known_at| now < known_at);
        let force_unavailable = not_yet_known || self.structure_input_availability.is_some();
        let market_stream_status = structure_market_stream_label(
            self.structure_input_availability,
            self.structure_last_trade_at
                .is_some_and(|last| now.saturating_sub(last) > 120_000),
            self.structure_current_bar.is_some(),
        )
        .to_owned();
        let volume_status = match self.structure_last_volume_complete {
            Some(true) => "complete",
            Some(false) | None => "unknown",
        }
        .to_owned();
        let mut reversals: Vec<StructureReversalProjection> = snapshot
            .candle_reversals
            .into_iter()
            .map(|a| {
                let (result, direction, own_availability) = if force_unavailable {
                    (
                        "unavailable",
                        None,
                        self.structure_input_availability
                            .unwrap_or(crate::market_structure::Availability::WarmingUp),
                    )
                } else {
                    match a.result {
                        ReversalResult::Unavailable(status) => ("unavailable", None, status),
                        ReversalResult::NoMatch => ("no_match", None, availability),
                        ReversalResult::Match => (
                            "match",
                            a.direction.map(|d| match d {
                                crate::market_structure::ReversalDirection::Bullish => {
                                    "bullish".to_owned()
                                }
                                crate::market_structure::ReversalDirection::Bearish => {
                                    "bearish".to_owned()
                                }
                            }),
                            availability,
                        ),
                    }
                };
                StructureReversalProjection {
                    detector_id: a.detector_id.to_owned(),
                    result: result.to_owned(),
                    direction,
                    timeframe_ms: 60_000,
                    availability: structure_availability_label(own_availability).to_owned(),
                    observed_at_ms: snapshot.status.last_closed_at_ms,
                    market_stream_status: market_stream_status.clone(),
                    volume_status: volume_status.clone(),
                    gap_count: snapshot.status.gap_count,
                    rejected_out_of_order: snapshot.status.rejected_out_of_order,
                    restart_generation: snapshot
                        .status
                        .restart_generation
                        .saturating_add(self.structure_reset_generation),
                    level: None,
                    sweep_extreme: None,
                    target_level: None,
                    atr_at_sweep: None,
                    penetration_atr: None,
                    occurred_at_ms: None,
                    detected_at_ms: None,
                    confirmed_at_ms: None,
                    invalidated_at_ms: None,
                    expired_at_ms: None,
                    expiry_at_ms: None,
                    confirmation_bars: None,
                    geometry: None,
                    pattern_geometry: None,
                    opportunity_cluster_id: None,
                    catalogue_id: None,
                    opportunity_identity_version: None,
                    detector_version: None,
                    variant_id: None,
                    parameters_sha256: None,
                    parameters: None,
                    terminal_disposition: None,
                }
            })
            .collect();
        let mut reversals = reversals;
        reversals.extend(snapshot.swing_failures.into_iter().map(|a| {
            let (result, direction, own_availability) = if force_unavailable {
                (
                    "unavailable",
                    None,
                    self.structure_input_availability
                        .unwrap_or(crate::market_structure::Availability::WarmingUp),
                )
            } else {
                match a.result {
                    ReversalResult::Unavailable(status) => ("unavailable", None, status),
                    ReversalResult::NoMatch => ("no_match", None, availability),
                    ReversalResult::Match => (
                        "match",
                        a.direction.map(|d| match d {
                            crate::market_structure::ReversalDirection::Bullish => {
                                "bullish".to_owned()
                            }
                            crate::market_structure::ReversalDirection::Bearish => {
                                "bearish".to_owned()
                            }
                        }),
                        availability,
                    ),
                }
            };
            let expose_geometry = !force_unavailable;
            StructureReversalProjection {
                detector_id: a.detector_id.to_owned(),
                result: result.to_owned(),
                direction,
                timeframe_ms: 60_000,
                availability: structure_availability_label(own_availability).to_owned(),
                observed_at_ms: snapshot.status.last_closed_at_ms,
                market_stream_status: market_stream_status.clone(),
                volume_status: volume_status.clone(),
                gap_count: snapshot.status.gap_count,
                rejected_out_of_order: snapshot.status.rejected_out_of_order,
                restart_generation: snapshot
                    .status
                    .restart_generation
                    .saturating_add(self.structure_reset_generation),
                level: expose_geometry.then_some(a.level).flatten(),
                sweep_extreme: expose_geometry.then_some(a.sweep_extreme).flatten(),
                target_level: expose_geometry.then_some(a.target_level).flatten(),
                atr_at_sweep: expose_geometry.then_some(a.atr_at_sweep).flatten(),
                penetration_atr: expose_geometry.then_some(a.penetration_atr).flatten(),
                occurred_at_ms: expose_geometry.then_some(a.occurred_at_ms).flatten(),
                detected_at_ms: expose_geometry.then_some(a.detected_at_ms).flatten(),
                confirmed_at_ms: expose_geometry.then_some(a.confirmed_at_ms).flatten(),
                invalidated_at_ms: None,
                expired_at_ms: None,
                expiry_at_ms: expose_geometry.then_some(a.expiry_at_ms).flatten(),
                confirmation_bars: expose_geometry.then_some(a.confirmation_bars).flatten(),
                geometry: None,
                pattern_geometry: None,
                opportunity_cluster_id: None,
                catalogue_id: None,
                opportunity_identity_version: None,
                detector_version: None,
                variant_id: None,
                parameters_sha256: None,
                parameters: None,
                terminal_disposition: None,
            }
        }));
        reversals.extend(snapshot.classical_reversals.into_iter().map(|assessment| {
            let (result, direction, own_availability) = if force_unavailable {
                (
                    "unavailable",
                    None,
                    self.structure_input_availability
                        .unwrap_or(crate::market_structure::Availability::WarmingUp),
                )
            } else {
                match assessment.result {
                    ReversalResult::Unavailable(status) => ("unavailable", None, status),
                    ReversalResult::NoMatch => ("no_match", None, availability),
                    ReversalResult::Match => (
                        "match",
                        assessment.direction.map(|direction| match direction {
                            crate::market_structure::ReversalDirection::Bullish => {
                                "bullish".to_owned()
                            }
                            crate::market_structure::ReversalDirection::Bearish => {
                                "bearish".to_owned()
                            }
                        }),
                        availability,
                    ),
                }
            };
            let expose_geometry = !force_unavailable && !assessment.pivots.is_empty();
            StructureReversalProjection {
                detector_id: assessment.detector_id.to_owned(),
                result: result.to_owned(),
                direction,
                timeframe_ms: 60_000,
                availability: structure_availability_label(own_availability).to_owned(),
                market_stream_status: market_stream_status.clone(),
                volume_status: volume_status.clone(),
                gap_count: snapshot.status.gap_count,
                rejected_out_of_order: snapshot.status.rejected_out_of_order,
                restart_generation: snapshot
                    .status
                    .restart_generation
                    .saturating_add(self.structure_reset_generation),
                observed_at_ms: assessment.observed_at_ms,
                level: None,
                sweep_extreme: None,
                // Pattern target/invalidation geometry belongs to the additive
                // typed pattern contract; do not overload legacy level fields.
                target_level: None,
                atr_at_sweep: None,
                penetration_atr: None,
                occurred_at_ms: expose_geometry
                    .then_some(assessment.occurred_at_ms)
                    .flatten(),
                detected_at_ms: expose_geometry
                    .then_some(assessment.detected_at_ms)
                    .flatten(),
                confirmed_at_ms: expose_geometry
                    .then_some(assessment.confirmed_at_ms)
                    .flatten(),
                invalidated_at_ms: expose_geometry
                    .then_some(assessment.invalidated_at_ms)
                    .flatten(),
                expired_at_ms: expose_geometry
                    .then_some(assessment.expired_at_ms)
                    .flatten(),
                expiry_at_ms: expose_geometry.then_some(assessment.expiry_at_ms).flatten(),
                confirmation_bars: None,
                geometry: None,
                pattern_geometry: expose_geometry.then(|| {
                    crate::signals::StructurePatternGeometry {
                        detector_id: assessment.detector_id.to_owned(),
                        observed_at_ms: assessment.observed_at_ms,
                        pivots: Some(assessment.pivots.clone()),
                        pivot_detection_at_ms: Some(assessment.pivot_detection_at_ms.clone()),
                        pivot_confirmation_at_ms: Some(assessment.pivot_confirmation_at_ms.clone()),
                        invalidation_anchor_index: assessment.invalidation_anchor_index,
                        invalidation_level: assessment.invalidation_level,
                        target_level: assessment.target_level,
                        occurred_at_ms: assessment.occurred_at_ms,
                        detected_at_ms: assessment.detected_at_ms,
                        confirmed_at_ms: assessment.confirmed_at_ms,
                        invalidated_at_ms: assessment.invalidated_at_ms,
                        expired_at_ms: assessment.expired_at_ms,
                        expiry_at_ms: assessment.expiry_at_ms,
                        harmonic_geometry: assessment.harmonic_geometry.as_ref().map(|geometry| {
                            crate::signals::StructureHarmonicGeometry {
                                measured_ratios: geometry.measured_ratios.clone(),
                                ratio_residuals: geometry.ratio_residuals.clone(),
                                completion_zone_lower: geometry.completion_zone_lower,
                                completion_zone_upper: geometry.completion_zone_upper,
                                completion_zone_atr: geometry.completion_zone_atr,
                            }
                        }),
                    }
                }),
                opportunity_cluster_id: None,
                catalogue_id: None,
                opportunity_identity_version: None,
                detector_version: None,
                variant_id: None,
                parameters_sha256: None,
                parameters: None,
                terminal_disposition: None,
            }
        }));
        let mut continuations: Vec<StructureContinuationProjection> = snapshot
            .continuations
            .into_iter()
            .map(|a| {
                let (result, direction, own_availability) = if force_unavailable {
                    (
                        "unavailable",
                        None,
                        self.structure_input_availability
                            .unwrap_or(crate::market_structure::Availability::WarmingUp),
                    )
                } else {
                    match a.result {
                        ContinuationResult::Unavailable(status) => ("unavailable", None, status),
                        ContinuationResult::NoMatch => ("no_match", None, availability),
                        ContinuationResult::Match => (
                            "match",
                            a.direction.map(|d| match d {
                                crate::market_structure::ContinuationDirection::Bullish => {
                                    "bullish".to_owned()
                                }
                                crate::market_structure::ContinuationDirection::Bearish => {
                                    "bearish".to_owned()
                                }
                            }),
                            availability,
                        ),
                    }
                };
                let fakey_lifecycle = if a.detector_id == "CONT-FAKEY:v1"
                    && result != "unavailable"
                    && !force_unavailable
                {
                    a.lifecycle_state.map(|lifecycle| match lifecycle {
                        crate::market_structure::FakeyLifecycle::NoMatch => "no_match",
                        crate::market_structure::FakeyLifecycle::Developing => "developing",
                        crate::market_structure::FakeyLifecycle::Confirmed => "confirmed",
                        crate::market_structure::FakeyLifecycle::Invalidated => "invalidated",
                        crate::market_structure::FakeyLifecycle::Expired => "expired",
                    })
                } else {
                    None
                };
                let expose_geometry = !force_unavailable
                    && (result == "match"
                        || (a.detector_id == "CONT-FAKEY:v1"
                            && fakey_lifecycle.is_some_and(|lifecycle| lifecycle != "no_match")));
                StructureContinuationProjection {
                    detector_id: a.detector_id.to_owned(),
                    result: result.to_owned(),
                    direction,
                    timeframe_ms: 60_000,
                    availability: structure_availability_label(own_availability).to_owned(),
                    observed_at_ms: self.structure_last_completed_at,
                    market_stream_status: market_stream_status.clone(),
                    volume_status: volume_status.clone(),
                    gap_count: snapshot.status.gap_count,
                    rejected_out_of_order: snapshot.status.rejected_out_of_order,
                    restart_generation: snapshot
                        .status
                        .restart_generation
                        .saturating_add(self.structure_reset_generation),
                    boundary_level: expose_geometry.then_some(a.boundary_level).flatten(),
                    breakout_at_ms: expose_geometry.then_some(a.breakout_at_ms).flatten(),
                    retest_at_ms: expose_geometry.then_some(a.retest_at_ms).flatten(),
                    atr_at_breakout: expose_geometry.then_some(a.atr_at_breakout).flatten(),
                    retest_tolerance_atr: expose_geometry
                        .then_some(a.retest_tolerance_atr)
                        .flatten(),
                    expiry_at_ms: expose_geometry.then_some(a.expiry_at_ms).flatten(),
                    attempt_number: expose_geometry.then_some(a.attempt_number).flatten(),
                    trend_swing_occurrence_at_ms: expose_geometry
                        .then_some(a.trend_swing_occurrence_at_ms)
                        .flatten(),
                    trend_swing_confirmation_at_ms: expose_geometry
                        .then_some(a.trend_swing_confirmation_at_ms)
                        .flatten(),
                    countertrend_close_at_ms: expose_geometry
                        .then_some(a.countertrend_close_at_ms)
                        .flatten(),
                    lifecycle_state: fakey_lifecycle.map(str::to_owned),
                    cup_geometry: None,
                    opportunity_cluster_id: None,
                    catalogue_id: None,
                    opportunity_identity_version: None,
                    detector_version: None,
                    variant_id: None,
                    parameters_sha256: None,
                    parameters: None,
                }
            })
            .collect();
        let cup = &snapshot.class_cup;
        let (cup_result, cup_lifecycle, cup_availability, cup_direction) = if force_unavailable {
            (
                "unavailable",
                "unavailable",
                self.structure_input_availability
                    .unwrap_or(crate::market_structure::Availability::WarmingUp),
                None,
            )
        } else {
            match cup.lifecycle {
                crate::market_structure::ClassCupLifecycle::Unavailable(status) => {
                    ("unavailable", "unavailable", status, None)
                }
                crate::market_structure::ClassCupLifecycle::NoMatch => {
                    ("no_match", "no_match", availability, None)
                }
                crate::market_structure::ClassCupLifecycle::Developing => {
                    ("no_match", "developing", availability, None)
                }
                crate::market_structure::ClassCupLifecycle::Confirmed => (
                    "match",
                    "confirmed",
                    availability,
                    Some("bullish".to_owned()),
                ),
                crate::market_structure::ClassCupLifecycle::Invalidated => {
                    ("no_match", "invalidated", availability, None)
                }
                crate::market_structure::ClassCupLifecycle::Expired => {
                    ("no_match", "expired", availability, None)
                }
            }
        };
        let cup_geometry_available = !force_unavailable && cup.pivots[0].is_some();
        continuations.push(StructureContinuationProjection {
            detector_id: cup.detector_id.to_owned(),
            result: cup_result.to_owned(),
            direction: cup_direction,
            timeframe_ms: 60_000,
            availability: structure_availability_label(cup_availability).to_owned(),
            market_stream_status: market_stream_status.clone(),
            volume_status: volume_status.clone(),
            gap_count: snapshot.status.gap_count,
            rejected_out_of_order: snapshot.status.rejected_out_of_order,
            restart_generation: snapshot
                .status
                .restart_generation
                .saturating_add(self.structure_reset_generation),
            observed_at_ms: cup.observed_at_ms,
            boundary_level: cup_geometry_available.then_some(cup.rim_level).flatten(),
            breakout_at_ms: cup_geometry_available
                .then_some(cup.confirmed_at_ms)
                .flatten(),
            retest_at_ms: None,
            atr_at_breakout: None,
            retest_tolerance_atr: None,
            expiry_at_ms: cup_geometry_available.then_some(cup.expiry_at_ms).flatten(),
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            lifecycle_state: Some(cup_lifecycle.to_owned()),
            cup_geometry: cup_geometry_available.then(|| StructureCupGeometry {
                pivots: Some(cup.pivots.iter().flatten().copied().collect()),
                pivot_detection_at_ms: Some(
                    cup.pivot_detection_at_ms
                        .iter()
                        .flatten()
                        .copied()
                        .collect(),
                ),
                pivot_confirmation_at_ms: Some(
                    cup.pivot_confirmation_at_ms
                        .iter()
                        .flatten()
                        .copied()
                        .collect(),
                ),
                rim_level: cup.rim_level,
                base_level: cup.base_level,
                invalidation_level: cup.invalidation_level,
                target_level: cup.target_level,
                occurred_at_ms: cup.occurred_at_ms,
                detected_at_ms: cup.detected_at_ms,
                confirmed_at_ms: cup.confirmed_at_ms,
                invalidated_at_ms: cup.invalidated_at_ms,
                expired_at_ms: cup.expired_at_ms,
                expiry_at_ms: cup.expiry_at_ms,
            }),
            opportunity_cluster_id: None,
            catalogue_id: None,
            opportunity_identity_version: None,
            detector_version: None,
            variant_id: None,
            parameters_sha256: None,
            parameters: None,
        });
        let a = &snapshot.reversal_123;
        let (result, direction, own_availability) = if force_unavailable {
            (
                "unavailable",
                None,
                self.structure_input_availability
                    .unwrap_or(crate::market_structure::Availability::WarmingUp),
            )
        } else {
            match a.result {
                ReversalResult::Unavailable(status) => ("unavailable", None, status),
                ReversalResult::NoMatch => ("no_match", None, availability),
                ReversalResult::Match => (
                    "match",
                    a.direction.map(|d| match d {
                        crate::market_structure::ReversalDirection::Bullish => "bullish".to_owned(),
                        crate::market_structure::ReversalDirection::Bearish => "bearish".to_owned(),
                    }),
                    availability,
                ),
            }
        };
        reversals.push(StructureReversalProjection {
            detector_id: a.detector_id.to_owned(),
            result: result.to_owned(),
            direction,
            timeframe_ms: 60_000,
            availability: structure_availability_label(own_availability).to_owned(),
            market_stream_status: market_stream_status.clone(),
            volume_status: volume_status.clone(),
            gap_count: snapshot.status.gap_count,
            rejected_out_of_order: snapshot.status.rejected_out_of_order,
            restart_generation: snapshot
                .status
                .restart_generation
                .saturating_add(self.structure_reset_generation),
            observed_at_ms: a.observed_at_ms,
            level: (!force_unavailable)
                .then_some(a.point2)
                .flatten()
                .map(|(_, price)| price),
            sweep_extreme: None,
            target_level: (!force_unavailable).then_some(a.target_level).flatten(),
            atr_at_sweep: None,
            penetration_atr: None,
            occurred_at_ms: (!force_unavailable).then_some(a.occurred_at_ms).flatten(),
            detected_at_ms: (!force_unavailable).then_some(a.detected_at_ms).flatten(),
            confirmed_at_ms: (!force_unavailable).then_some(a.confirmed_at_ms).flatten(),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: (!force_unavailable).then_some(a.expiry_at_ms).flatten(),
            confirmation_bars: None,
            geometry: (!force_unavailable).then(|| StructureReversalGeometry {
                point1: a.point1,
                point2: a.point2,
                point3: a.point3,
                invalidation_level: a.invalidation_level,
                pivots: None,
            }),
            pattern_geometry: None,
            opportunity_cluster_id: None,
            catalogue_id: None,
            opportunity_identity_version: None,
            detector_version: None,
            variant_id: None,
            parameters_sha256: None,
            parameters: None,
            terminal_disposition: None,
        });
        let drive = &snapshot.reversal_3drive;
        let (result, direction, own_availability) = if force_unavailable {
            (
                "unavailable",
                None,
                self.structure_input_availability
                    .unwrap_or(crate::market_structure::Availability::WarmingUp),
            )
        } else {
            match drive.result {
                ReversalResult::Unavailable(status) => ("unavailable", None, status),
                ReversalResult::NoMatch => ("no_match", None, availability),
                ReversalResult::Match => (
                    "match",
                    drive.direction.map(|d| match d {
                        crate::market_structure::ReversalDirection::Bullish => "bullish".to_owned(),
                        crate::market_structure::ReversalDirection::Bearish => "bearish".to_owned(),
                    }),
                    availability,
                ),
            }
        };
        reversals.push(StructureReversalProjection {
            detector_id: drive.detector_id.to_owned(),
            result: result.to_owned(),
            direction,
            timeframe_ms: 60_000,
            availability: structure_availability_label(own_availability).to_owned(),
            market_stream_status: market_stream_status.clone(),
            volume_status: volume_status.clone(),
            gap_count: snapshot.status.gap_count,
            rejected_out_of_order: snapshot.status.rejected_out_of_order,
            restart_generation: snapshot
                .status
                .restart_generation
                .saturating_add(self.structure_reset_generation),
            observed_at_ms: drive.observed_at_ms,
            level: (!force_unavailable)
                .then_some(drive.point2)
                .flatten()
                .map(|p| p.1),
            sweep_extreme: None,
            target_level: (!force_unavailable).then_some(drive.target_level).flatten(),
            atr_at_sweep: None,
            penetration_atr: None,
            occurred_at_ms: (!force_unavailable)
                .then_some(drive.occurred_at_ms)
                .flatten(),
            detected_at_ms: (!force_unavailable)
                .then_some(drive.detected_at_ms)
                .flatten(),
            confirmed_at_ms: (!force_unavailable)
                .then_some(drive.confirmed_at_ms)
                .flatten(),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: (!force_unavailable).then_some(drive.expiry_at_ms).flatten(),
            confirmation_bars: None,
            geometry: (!force_unavailable).then(|| StructureReversalGeometry {
                point1: drive.point1,
                point2: drive.point2,
                point3: drive.point3,
                invalidation_level: drive.invalidation_level,
                pivots: Some(drive.pivots.iter().flatten().copied().collect()),
            }),
            pattern_geometry: None,
            opportunity_cluster_id: None,
            catalogue_id: None,
            opportunity_identity_version: None,
            detector_version: None,
            variant_id: None,
            parameters_sha256: None,
            parameters: None,
            terminal_disposition: None,
        });
        let qm = &snapshot.reversal_qm;
        let (result, direction, own_availability) = if force_unavailable {
            (
                "unavailable",
                None,
                self.structure_input_availability
                    .unwrap_or(crate::market_structure::Availability::WarmingUp),
            )
        } else {
            match qm.result {
                ReversalResult::Unavailable(status) => ("unavailable", None, status),
                ReversalResult::NoMatch => ("no_match", None, availability),
                ReversalResult::Match => (
                    "match",
                    qm.direction.map(|d| match d {
                        crate::market_structure::ReversalDirection::Bullish => "bullish".to_owned(),
                        crate::market_structure::ReversalDirection::Bearish => "bearish".to_owned(),
                    }),
                    availability,
                ),
            }
        };
        reversals.push(StructureReversalProjection {
            detector_id: qm.detector_id.to_owned(),
            result: result.to_owned(),
            direction,
            timeframe_ms: 60_000,
            availability: structure_availability_label(own_availability).to_owned(),
            market_stream_status: market_stream_status.clone(),
            volume_status: volume_status.clone(),
            gap_count: snapshot.status.gap_count,
            rejected_out_of_order: snapshot.status.rejected_out_of_order,
            restart_generation: snapshot
                .status
                .restart_generation
                .saturating_add(self.structure_reset_generation),
            observed_at_ms: qm.observed_at_ms,
            level: (!force_unavailable).then_some(qm.target_level).flatten(),
            sweep_extreme: None,
            target_level: (!force_unavailable).then_some(qm.target_level).flatten(),
            atr_at_sweep: None,
            penetration_atr: None,
            occurred_at_ms: (!force_unavailable).then_some(qm.occurred_at_ms).flatten(),
            detected_at_ms: (!force_unavailable).then_some(qm.detected_at_ms).flatten(),
            confirmed_at_ms: (!force_unavailable).then_some(qm.confirmed_at_ms).flatten(),
            invalidated_at_ms: None,
            expired_at_ms: None,
            expiry_at_ms: (!force_unavailable).then_some(qm.expiry_at_ms).flatten(),
            confirmation_bars: None,
            geometry: (!force_unavailable).then(|| StructureReversalGeometry {
                point1: qm.point1,
                point2: qm.point2,
                point3: qm.point3,
                invalidation_level: qm.invalidation_level,
                pivots: Some(qm.pivots.iter().flatten().copied().collect()),
            }),
            pattern_geometry: None,
            opportunity_cluster_id: None,
            catalogue_id: None,
            opportunity_identity_version: None,
            detector_version: None,
            variant_id: None,
            parameters_sha256: None,
            parameters: None,
            terminal_disposition: None,
        });
        self.apply_structure_identities_with_episode(
            &mut reversals,
            &mut continuations,
            producer_episode.as_ref(),
        );
        (reversals, continuations)
    }

    fn record_bar_sample(
        &mut self,
        timestamp: u64,
        price: f64,
        trade: Option<(f64, bool, Option<&str>)>,
        source_record: Option<&SourceRecordIdentity>,
    ) {
        if !price.is_finite() || price <= 0.0 {
            return;
        }
        for &(interval_seconds, interval_ms, retention) in &LIVE_BAR_INTERVALS {
            let bars = self.live_bars.entry(interval_seconds).or_default();
            let trade_ids = self
                .current_bar_trade_ids
                .entry(interval_seconds)
                .or_default();
            update_live_bar_series(
                bars,
                trade_ids,
                timestamp,
                price,
                trade,
                source_record,
                interval_ms,
                retention,
            );
        }
    }

    pub fn live_bars(&self) -> Vec<SignalBar> {
        self.live_bars_for_interval(60).unwrap_or_default()
    }

    /// `None` means the interval is unsupported; an empty vector means the
    /// interval is supported but no live bars have arrived in this process.
    pub fn live_bars_for_interval(&self, interval_seconds: u16) -> Option<Vec<SignalBar>> {
        LIVE_BAR_INTERVALS
            .iter()
            .any(|(interval, _, _)| *interval == interval_seconds)
            .then(|| {
                self.live_bars
                    .get(&interval_seconds)
                    .map(|bars| bars.iter().cloned().collect())
                    .unwrap_or_default()
            })
    }

    /// Return the bounded set of currently detected research candidates. These
    /// retain detector IDs and metrics, but source-record IDs are unavailable
    /// from the in-memory SignalBar lineage today.
    pub fn research_setup_candidates(&self, symbol: &str) -> Vec<ResearchSetupCandidate> {
        let mut candidates = Vec::with_capacity(3);
        if let Some(candidate) = self.sweep_reclaim_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: candidate.setup_type.clone(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::SweepReclaim(candidate),
            });
        }
        if let Some(candidate) = self.compression_breakout_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: "compression_breakout".to_owned(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::CompressionBreakout(candidate),
            });
        }
        if let Some(candidate) = self.impulse_pullback_candidate(symbol) {
            candidates.push(ResearchSetupCandidate {
                setup_id: candidate.setup_id.clone(),
                setup_type: "impulse_pullback".to_owned(),
                version: candidate.version.clone(),
                symbol: candidate.symbol.clone(),
                direction: candidate.direction.clone(),
                interval_seconds: candidate.interval_seconds,
                decision_bar_timestamp_ms: candidate.decision_bar_timestamp_ms,
                stage: candidate.stage.clone(),
                source_record_ids: None,
                source_coverage: "unknown_incomplete".to_owned(),
                details: ResearchSetupDetails::ImpulsePullback(candidate),
            });
        }
        candidates
    }

    fn minute_bars(&self) -> Option<&VecDeque<SignalBar>> {
        self.live_bars.get(&60)
    }

    /// Detect a research-only sweep/reclaim candidate from the current
    /// developing minute against prior closed bars. This never produces a
    /// Strategy signal or an execution decision.
    pub fn sweep_reclaim_candidate(&self, symbol: &str) -> Option<SetupCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const VERSION: &str = "sweep-reclaim-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed || decision.gap_before_bars > 0 {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous
            .iter()
            .any(|bar| !bar.closed || bar.gap_before_bars > 0 || !valid_bar_prices(bar))
            || !valid_bar_prices(decision)
        {
            return None;
        }

        let prior_low = previous
            .iter()
            .map(|bar| bar.low)
            .fold(f64::INFINITY, f64::min);
        let prior_high = previous
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let atr_bars = &previous[atr_start + 1..];
        let mut true_ranges = Vec::with_capacity(ATR_PERIOD);
        for (index, bar) in atr_bars.iter().enumerate() {
            let prior_close = previous[atr_start + index].close;
            true_ranges.push(
                (bar.high - bar.low)
                    .max((bar.high - prior_close).abs())
                    .max((bar.low - prior_close).abs()),
            );
        }
        let atr14 = true_ranges.iter().sum::<f64>() / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }

        let total_range = decision.high - decision.low;
        if !total_range.is_finite() || total_range <= 0.0 {
            return None;
        }
        let lower_wick_fraction =
            (decision.open.min(decision.close) - decision.low).max(0.0) / total_range;
        let upper_wick_fraction =
            (decision.high - decision.open.max(decision.close)).max(0.0) / total_range;
        let long_penetration_atr = (prior_low - decision.low) / atr14;
        let short_penetration_atr = (decision.high - prior_high) / atr14;
        let epsilon = 1e-9;
        let long = long_penetration_atr + epsilon >= 0.10
            && decision.close > prior_low
            && lower_wick_fraction + epsilon >= 0.60;
        let short = short_penetration_atr + epsilon >= 0.10
            && decision.close < prior_high
            && upper_wick_fraction + epsilon >= 0.60;
        let (direction, reference_boundary, penetration_atr, rejection_wick_fraction) =
            match (long, short) {
                (true, false) => ("long", prior_low, long_penetration_atr, lower_wick_fraction),
                (false, true) => (
                    "short",
                    prior_high,
                    short_penetration_atr,
                    upper_wick_fraction,
                ),
                _ => return None,
            };
        Some(SetupCandidate {
            setup_id: format!(
                "{VERSION}:{symbol}:60s:{}:{direction}",
                decision.start_timestamp_ms
            ),
            version: VERSION.to_owned(),
            symbol: symbol.to_owned(),
            interval_seconds: 60,
            decision_bar_timestamp_ms: decision.start_timestamp_ms,
            direction: direction.to_owned(),
            reference_boundary,
            atr14,
            penetration_atr,
            rejection_wick_fraction,
            setup_type: "sweep_reclaim".to_owned(),
            stage: "confirmed_reclaim".to_owned(),
        })
    }

    /// Detect a research-only compression breakout using only observed,
    /// identity-complete trade volume. The decision bar is developing; every
    /// reference statistic comes from prior closed bars.
    pub fn compression_breakout_candidate(
        &self,
        symbol: &str,
    ) -> Option<CompressionBreakoutCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const COMPRESSION_BARS: usize = 5;
        const VERSION: &str = "compression-breakout-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed
            || decision.gap_before_bars > 0
            || !decision.trade_volume_observed
            || !decision.volume_idempotent
            || !valid_bar_prices(decision)
        {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous.iter().any(|bar| {
            !bar.closed
                || bar.gap_before_bars > 0
                || !valid_bar_prices(bar)
                || !bar.trade_volume_observed
                || !bar.volume_idempotent
                || !bar.base_volume.is_finite()
                || bar.base_volume <= 0.0
                || !bar.taker_buy_volume.is_finite()
                || !bar.taker_sell_volume.is_finite()
        }) {
            return None;
        }
        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let true_range = |bar: &SignalBar, prior_close: f64| {
            (bar.high - bar.low)
                .max((bar.high - prior_close).abs())
                .max((bar.low - prior_close).abs())
        };
        let atr14 = previous[atr_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| true_range(bar, previous[atr_start + offset].close))
            .sum::<f64>()
            / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }
        let compression_start = previous.len().checked_sub(COMPRESSION_BARS + 1)?;
        let compression_atr_ratio = previous[compression_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| true_range(bar, previous[compression_start + offset].close))
            .sum::<f64>()
            / COMPRESSION_BARS as f64
            / atr14;
        let mut prior_volumes = previous
            .iter()
            .map(|bar| bar.base_volume)
            .collect::<Vec<_>>();
        prior_volumes.sort_by(f64::total_cmp);
        let median_volume = (prior_volumes[9] + prior_volumes[10]) * 0.5;
        let volume_ratio = decision.base_volume / median_volume;
        let decision_true_range = true_range(decision, previous.last()?.close);
        let expansion_atr = decision_true_range / atr14;
        let total_flow = decision.taker_buy_volume + decision.taker_sell_volume;
        let signed_flow = (total_flow > 0.0)
            .then_some((decision.taker_buy_volume - decision.taker_sell_volume) / total_flow)?;
        let epsilon = 1e-9;
        if !compression_atr_ratio.is_finite()
            || !volume_ratio.is_finite()
            || !expansion_atr.is_finite()
            || !signed_flow.is_finite()
            || compression_atr_ratio > 0.70 + epsilon
            || expansion_atr + epsilon < 1.50
            || volume_ratio + epsilon < 2.0
        {
            return None;
        }

        let prior_high = previous
            .iter()
            .map(|bar| bar.high)
            .fold(f64::NEG_INFINITY, f64::max);
        let prior_low = previous
            .iter()
            .map(|bar| bar.low)
            .fold(f64::INFINITY, f64::min);
        let (direction, stage, reference_boundary) =
            if signed_flow + epsilon >= 0.30 && decision.high > prior_high {
                (
                    "long",
                    if decision.close > prior_high {
                        "close"
                    } else {
                        "breach"
                    },
                    prior_high,
                )
            } else if signed_flow - epsilon <= -0.30 && decision.low < prior_low {
                (
                    "short",
                    if decision.close < prior_low {
                        "close"
                    } else {
                        "breach"
                    },
                    prior_low,
                )
            } else {
                return None;
            };
        Some(CompressionBreakoutCandidate {
            setup_id: format!(
                "{VERSION}:{symbol}:60s:{}:{direction}",
                decision.start_timestamp_ms
            ),
            version: VERSION.to_owned(),
            symbol: symbol.to_owned(),
            interval_seconds: 60,
            decision_bar_timestamp_ms: decision.start_timestamp_ms,
            direction: direction.to_owned(),
            stage: stage.to_owned(),
            reference_boundary,
            atr14,
            compression_atr_ratio,
            expansion_atr,
            volume_ratio,
            signed_flow,
        })
    }

    /// Detect a later-bar pullback after a chronological impulse. A decision
    /// bar that also crosses the impulse extreme is withheld because OHLC
    /// cannot establish whether the retest or breakout happened first.
    pub fn impulse_pullback_candidate(&self, symbol: &str) -> Option<ImpulsePullbackCandidate> {
        const RANGE_LOOKBACK: usize = 20;
        const ATR_PERIOD: usize = 14;
        const IMPULSE_BARS: usize = 5;
        const VERSION: &str = "impulse-pullback-1m:v1";

        let bars = self.minute_bars()?;
        if symbol.trim().is_empty() || bars.len() < RANGE_LOOKBACK + 1 {
            return None;
        }
        let decision = bars.back()?;
        if decision.closed
            || decision.gap_before_bars > 0
            || !decision.trade_volume_observed
            || !decision.volume_idempotent
            || !valid_bar_prices(decision)
        {
            return None;
        }
        let previous = bars
            .iter()
            .skip(bars.len() - RANGE_LOOKBACK - 1)
            .take(RANGE_LOOKBACK)
            .collect::<Vec<_>>();
        if previous
            .iter()
            .any(|bar| !bar.closed || bar.gap_before_bars > 0 || !valid_bar_prices(bar))
        {
            return None;
        }

        let atr_start = previous.len().checked_sub(ATR_PERIOD + 1)?;
        let atr14 = previous[atr_start + 1..]
            .iter()
            .enumerate()
            .map(|(offset, bar)| {
                let prior_close = previous[atr_start + offset].close;
                (bar.high - bar.low)
                    .max((bar.high - prior_close).abs())
                    .max((bar.low - prior_close).abs())
            })
            .sum::<f64>()
            / ATR_PERIOD as f64;
        if !atr14.is_finite() || atr14 <= 0.0 {
            return None;
        }

        let impulse_bars = &previous[previous.len() - IMPULSE_BARS..];
        let (high_index, impulse_high) = impulse_bars
            .iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| left.high.total_cmp(&right.high))?;
        let (low_index, impulse_low) = impulse_bars
            .iter()
            .enumerate()
            .min_by(|(_, left), (_, right)| left.low.total_cmp(&right.low))?;
        let long_base = (high_index > 0)
            .then(|| {
                impulse_bars[..high_index]
                    .iter()
                    .enumerate()
                    .min_by(|(_, left), (_, right)| left.low.total_cmp(&right.low))
            })
            .flatten();
        let short_base = (low_index > 0)
            .then(|| {
                impulse_bars[..low_index]
                    .iter()
                    .enumerate()
                    .max_by(|(_, left), (_, right)| left.high.total_cmp(&right.high))
            })
            .flatten();
        let epsilon = 1e-9;
        let total_flow = decision.taker_buy_volume + decision.taker_sell_volume;
        let signed_flow = (total_flow.is_finite() && total_flow > 0.0)
            .then_some((decision.taker_buy_volume - decision.taker_sell_volume) / total_flow)?;
        if !signed_flow.is_finite() {
            return None;
        }

        if let Some((base_index, base_bar)) = long_base {
            let base_price = base_bar.low;
            let impulse_range = impulse_high.high - base_price;
            let impulse_atr = impulse_range / atr14;
            let retracement_fraction = (impulse_high.high - decision.close) / impulse_range;
            if impulse_range > 0.0
                && impulse_atr + epsilon >= 2.0
                && (0.20 - epsilon..=0.50 + epsilon).contains(&retracement_fraction)
                && signed_flow + epsilon >= 0.30
                && decision.high <= impulse_high.high
            {
                return Some(ImpulsePullbackCandidate {
                    setup_id: format!(
                        "{VERSION}:{symbol}:60s:{}:long",
                        decision.start_timestamp_ms
                    ),
                    version: VERSION.to_owned(),
                    symbol: symbol.to_owned(),
                    interval_seconds: 60,
                    decision_bar_timestamp_ms: decision.start_timestamp_ms,
                    direction: "long".to_owned(),
                    stage: "pullback".to_owned(),
                    impulse_start_timestamp_ms: impulse_bars[base_index].start_timestamp_ms,
                    impulse_extreme_timestamp_ms: impulse_high.start_timestamp_ms,
                    base_price,
                    extreme_price: impulse_high.high,
                    atr14,
                    impulse_atr,
                    retracement_fraction,
                    signed_flow,
                });
            }
        }

        if let Some((base_index, base_bar)) = short_base {
            let base_price = base_bar.high;
            let impulse_range = base_price - impulse_low.low;
            let impulse_atr = impulse_range / atr14;
            let retracement_fraction = (decision.close - impulse_low.low) / impulse_range;
            if impulse_range > 0.0
                && impulse_atr + epsilon >= 2.0
                && (0.20 - epsilon..=0.50 + epsilon).contains(&retracement_fraction)
                && signed_flow - epsilon <= -0.30
                && decision.low >= impulse_low.low
            {
                return Some(ImpulsePullbackCandidate {
                    setup_id: format!(
                        "{VERSION}:{symbol}:60s:{}:short",
                        decision.start_timestamp_ms
                    ),
                    version: VERSION.to_owned(),
                    symbol: symbol.to_owned(),
                    interval_seconds: 60,
                    decision_bar_timestamp_ms: decision.start_timestamp_ms,
                    direction: "short".to_owned(),
                    stage: "pullback".to_owned(),
                    impulse_start_timestamp_ms: impulse_bars[base_index].start_timestamp_ms,
                    impulse_extreme_timestamp_ms: impulse_low.start_timestamp_ms,
                    base_price,
                    extreme_price: impulse_low.low,
                    atr14,
                    impulse_atr,
                    retracement_fraction,
                    signed_flow,
                });
            }
        }
        None
    }

    /// Keep momentum history advancing from both ticker updates and trades.
    /// Ticker and trade streams can arrive out of timestamp order, so insert
    /// each one-second sample into the time-ordered history instead of
    /// discarding older trade marks.
    fn record_price_sample(&mut self, timestamp: u64, price: f64) -> bool {
        if !price.is_finite() || price <= 0.0 {
            return false;
        }
        self.record_bar_sample(timestamp, price, None, None);
        self.record_price_history_sample(timestamp, price)
    }

    fn record_price_history_sample(&mut self, timestamp: u64, price: f64) -> bool {
        if !price.is_finite() || price <= 0.0 {
            return false;
        }
        let bucket = timestamp / SIGNAL_PRICE_SAMPLE_INTERVAL_MS;
        let index = self
            .prices
            .partition_point(|sample| sample.0 / SIGNAL_PRICE_SAMPLE_INTERVAL_MS < bucket);
        if let Some(existing) = self
            .prices
            .get_mut(index)
            .filter(|sample| sample.0 / SIGNAL_PRICE_SAMPLE_INTERVAL_MS == bucket)
        {
            if timestamp >= existing.0 {
                *existing = (timestamp, price);
            }
        } else {
            self.prices.insert(index, (timestamp, price));
        }
        true
    }

    pub fn price_state(&self) -> (usize, Option<(u64, f64)>) {
        (self.prices.len(), self.prices.back().copied())
    }

    pub fn input_diagnostic(&self, timestamp: u64) -> String {
        let latest = self.prices.back().copied();
        let recent_trades = self
            .trades
            .iter()
            .filter(|(trade_time, ..)| {
                *trade_time >= timestamp.saturating_sub(TRADE_WINDOW_MS) && *trade_time <= timestamp
            })
            .count();
        let quote_age = self
            .best_quote
            .map(|(quote_time, _, _)| timestamp.saturating_sub(quote_time));
        let provenance = &self.book_input_provenance;
        let last_book_source_receive_delta_ms = provenance
            .last_received_at_ms
            .zip(provenance.last_source_timestamp_ms)
            .map(|(received_at, source_timestamp)| {
                i128::from(received_at) - i128::from(source_timestamp)
            });
        format!(
            "price_samples={} latest_price_timestamp={:?} trend_1m={} momentum_10s={} recent_trades_60s={} book_imbalance={:?} quote_age_ms={quote_age:?} book_events_received={} book_quotes_accepted={} book_older_rejected={} book_equal_rejected={} book_invalid_rejected={} book_last_source_timestamp_ms={:?} book_last_received_at_ms={:?} book_last_source_receive_delta_ms={:?} book_last_accepted_source_timestamp_ms={:?} book_last_accepted_at_ms={:?}",
            self.prices.len(),
            latest.map(|sample| sample.0),
            self.price_return(timestamp.saturating_sub(60_000))
                .is_some(),
            self.price_return(timestamp.saturating_sub(10_000))
                .is_some(),
            recent_trades,
            self.book_imbalance,
            provenance.received,
            provenance.accepted,
            provenance.older_timestamp_rejected,
            provenance.equal_timestamp_rejected,
            provenance.invalid_book_rejected,
            provenance.last_source_timestamp_ms,
            provenance.last_received_at_ms,
            last_book_source_receive_delta_ms,
            provenance.last_accepted_source_timestamp_ms,
            provenance.last_accepted_at_ms,
        )
    }

    fn realized_volatility(&self, cutoff: u64) -> Option<f64> {
        let mut previous: Option<f64> = None;
        let mut count = 0usize;
        let mut sum = 0.0f64;
        let start = self.prices.partition_point(|sample| sample.0 < cutoff);
        for &(_, price) in self.prices.range(start..) {
            count += 1;
            if let Some(previous_price) = previous {
                let change = (price / previous_price).ln();
                sum += change * change;
            }
            previous = Some(price);
        }
        (count >= 2).then_some(sum.sqrt() * 100.0)
    }

    fn price_return(&self, cutoff: u64) -> Option<f64> {
        let latest = self.prices.back()?.1;
        let index = self.prices.partition_point(|sample| sample.0 <= cutoff);
        if index == 0 {
            return None;
        }
        let (sample_time, first) = self.prices[index - 1];
        if cutoff.saturating_sub(sample_time) > MAX_PRICE_LOOKBACK_GAP_MS {
            return None;
        }
        Some((latest / first - 1.0) * 100.0)
    }

    fn prune(&mut self, now: u64) {
        while self
            .prices
            .front()
            .is_some_and(|sample| sample.0 < now.saturating_sub(PRICE_WINDOW_MS))
        {
            self.prices.pop_front();
        }
        while self
            .trades
            .front()
            .is_some_and(|sample| sample.0 < now.saturating_sub(TRADE_WINDOW_MS))
        {
            self.trades.pop_front();
        }
        while self
            .absorption_trades
            .front()
            .is_some_and(|sample| sample.timestamp < now.saturating_sub(ABSORPTION_WINDOW_MS))
        {
            self.absorption_trades.pop_front();
        }
    }
}

fn valid_bar_prices(bar: &SignalBar) -> bool {
    [bar.open, bar.high, bar.low, bar.close]
        .iter()
        .all(|value| value.is_finite() && *value > 0.0)
        && bar.high >= bar.open.max(bar.close)
        && bar.low <= bar.open.min(bar.close)
        && bar.high >= bar.low
}

fn structure_availability_label(status: crate::market_structure::Availability) -> &'static str {
    use crate::market_structure::Availability;
    match status {
        Availability::WarmingUp => "warming_up",
        Availability::Available => "available",
        Availability::DevelopingOnly => "developing_only",
        Availability::Stale => "stale",
        Availability::Gap => "gap",
        Availability::OutOfOrder => "out_of_order",
        Availability::Restarted => "restarted",
        Availability::InvalidInput => "invalid_input",
        Availability::MissingRequiredData => "missing_required_data",
    }
}

fn structure_market_stream_label(
    issue: Option<crate::market_structure::Availability>,
    stale: bool,
    developing: bool,
) -> &'static str {
    if let Some(issue) = issue {
        return structure_availability_label(issue);
    }
    if stale {
        "stale"
    } else if developing {
        "developing_only"
    } else {
        "no_trade_data"
    }
}

#[cfg(test)]
mod live_bar_tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::{
        CanonicalOpportunityDisposition, LIVE_BAR_SOURCE_RECORD_LIMIT, ResearchSetupDetails,
        SignalEngine, SourceRecordIdentity, StructureContinuationProjection, PRICE_WINDOW_MS,
        SIGNAL_PRICE_SAMPLE_INTERVAL_MS,
        StructureIdentityCheckpoint, StructureReversalProjection,
        mint_structure_occurrence_identity,
    };
    use crate::signals::StructureClosedCandleCheckpoint;

    #[test]
    fn source_identity_clones_share_exact_strings_across_live_intervals() {
        let mut engine = SignalEngine::default();
        let source = SourceRecordIdentity::new(

                "feed.okx.trade:BTC-USDT",

                "0123456789abcdef0123456789abcdef",

                "feed-record-00000000000000000001",

            );

        engine.record_bar_sample(1_000, 100.0, None, Some(&source));

        let interval_records = [5, 15, 60, 300, 900, 3_600]
            .map(|interval| {
                engine.live_bars_for_interval(interval).unwrap()[0]
                    .source_records[0]
                    .clone()
            });
        for records in &interval_records[1..] {
            assert_eq!(records, &interval_records[0]);
            assert!(records.shares_storage_with(&interval_records[0]));
            assert!(Arc::ptr_eq(
                &records.producer_namespace,
                &interval_records[0].producer_namespace
            ));
            assert!(Arc::ptr_eq(
                &records.source_epoch,
                &interval_records[0].source_epoch
            ));
            assert!(Arc::ptr_eq(
                &records.record_id,
                &interval_records[0].record_id
            ));
        }
        assert_eq!(
            std::mem::size_of::<SourceRecordIdentity>(),
            std::mem::size_of::<usize>(),
            "each retained interval copy must be one shared pointer"
        );
        assert_eq!(
            serde_json::to_value(&interval_records[0]).unwrap(),
            serde_json::json!({
                "producerNamespace": "feed.okx.trade:BTC-USDT",
                "sourceEpoch": "0123456789abcdef0123456789abcdef",
                "recordId": "feed-record-00000000000000000001"
            })
        );
    }

    #[test]
    fn live_price_feature_history_is_second_bucketed_and_window_bounded() {
        let mut engine = SignalEngine::default();
        let mut latest = 0;
        for second in 0..=4_000_u64 {
            latest = second * 1_000 + 1;
            assert!(engine.record_price_history_sample(latest, 100.0 + second as f64));
            engine.prune(latest);
        }

        let (samples, latest_sample) = engine.price_state();
        let max_samples = (PRICE_WINDOW_MS / SIGNAL_PRICE_SAMPLE_INTERVAL_MS) as usize + 1;
        assert!(samples <= max_samples, "retained {samples} samples; max {max_samples}");
        assert_eq!(latest_sample, Some((latest, 4_100.0)));
        assert!(
            engine
                .prices
                .front()
                .is_some_and(|sample| sample.0 >= latest - PRICE_WINDOW_MS)
        );
    }

    fn reversal(result: &str) -> StructureReversalProjection {
        StructureReversalProjection {
            detector_id: "REV-2BAR:v1".into(),
            result: result.into(),
            ..Default::default()
        }
    }

    fn continuation(result: &str) -> StructureContinuationProjection {
        StructureContinuationProjection {
            detector_id: "CONT-BP:v1".into(),
            result: result.into(),
            direction: Some("bullish".into()),
            timeframe_ms: 60_000,
            availability: "available".into(),
            market_stream_status: "active".into(),
            volume_status: "complete".into(),
            gap_count: 0,
            rejected_out_of_order: 0,
            restart_generation: 1,
            observed_at_ms: Some(10_000),
            boundary_level: None,
            breakout_at_ms: None,
            retest_at_ms: None,
            atr_at_breakout: None,
            retest_tolerance_atr: None,
            expiry_at_ms: None,
            attempt_number: None,
            trend_swing_occurrence_at_ms: None,
            trend_swing_confirmation_at_ms: None,
            countertrend_close_at_ms: None,
            lifecycle_state: None,
            cup_geometry: None,
            opportunity_cluster_id: None,
            catalogue_id: None,
            opportunity_identity_version: None,
            detector_version: None,
            variant_id: None,
            parameters_sha256: None,
            parameters: None,
        }
    }

    fn sfp_identity(cluster_id: &str, expiry_at_ms: u64) -> super::StructureOccurrenceIdentity {
        let mut identity = mint_structure_occurrence_identity("REV-SFP:v1")
            .expect("REV-SFP has a source identity");
        identity.opportunity_cluster_id = cluster_id.to_owned();
        identity.sfp_direction = Some("bearish".to_owned());
        identity.sfp_sweep_extreme = Some(105.0);
        identity.sfp_expiry_at_ms = Some(expiry_at_ms);
        identity
    }

    fn sfp_projection() -> StructureReversalProjection {
        StructureReversalProjection {
            detector_id: "REV-SFP:v1".into(),
            result: "no_match".into(),
            availability: "available".into(),
            market_stream_status: "active".into(),
            observed_at_ms: Some(60_000),
            ..Default::default()
        }
    }

    #[test]
    fn rev123_uses_canonical_detector_and_versioned_parameter_identity() {
        let identity = mint_structure_occurrence_identity("REV-123:v1")
            .expect("REV-123 has a stable registered detector identity");
        assert_eq!(identity.catalogue_id, "REV-123");
        assert_eq!(identity.detector_version, "REV-123:v1");
        assert_eq!(identity.variant_id, "default");
        assert_eq!(
            identity
                .parameters
                .get("expiry_bars_after_point3_confirmation"),
            Some(&20.0)
        );
        assert_eq!(identity.parameters_sha256.len(), 64);
    }

    #[test]
    fn class_cup_uses_exact_catalogue_variant_and_bounded_identity_parameters() {
        let identity = mint_structure_occurrence_identity("CLASS-CUP:v1")
            .expect("CLASS-CUP has a registered source detector identity");
        assert_eq!(identity.catalogue_id, "CLASS-CUP");
        assert_eq!(identity.detector_version, "CLASS-CUP:v1");
        assert_eq!(identity.variant_id, "default");
        assert_eq!(identity.parameters.len(), 16);
        assert_eq!(identity.parameters.get("confirmed_pivots"), Some(&9.0));
        assert_eq!(
            identity
                .parameters
                .get("expiry_bars_after_handle_confirmation"),
            Some(&30.0)
        );
        assert_eq!(identity.parameters_sha256.len(), 64);
    }

    #[test]
    fn classical_reversals_use_exact_catalogue_variants_and_bounded_parameters() {
        let double = mint_structure_occurrence_identity("CLASS-DOUBLE:v1")
            .expect("CLASS-DOUBLE has a registered source detector identity");
        assert_eq!(double.catalogue_id, "CLASS-DOUBLE");
        assert_eq!(double.detector_version, "CLASS-DOUBLE:v1");
        assert_eq!(double.variant_id, "default");
        assert_eq!(double.parameters.len(), 11);
        assert_eq!(double.parameters.get("confirmed_pivots"), Some(&4.0));
        assert_eq!(
            double
                .parameters
                .get("maximum_equal_extreme_difference_atr"),
            Some(&0.25)
        );
        assert_eq!(double.parameters_sha256.len(), 64);

        let head_shoulders = mint_structure_occurrence_identity("CLASS-HS:v1")
            .expect("CLASS-HS has a registered source detector identity");
        assert_eq!(head_shoulders.catalogue_id, "CLASS-HS");
        assert_eq!(head_shoulders.detector_version, "CLASS-HS:v1");
        assert_eq!(head_shoulders.variant_id, "default");
        assert_eq!(head_shoulders.parameters.len(), 9);
        let triple = mint_structure_occurrence_identity("CLASS-TRIPLE:v1")
            .expect("CLASS-TRIPLE has a registered source detector identity");
        assert_eq!(triple.catalogue_id, "CLASS-TRIPLE");
        assert_eq!(triple.detector_version, "CLASS-TRIPLE:v1");
        assert_eq!(triple.variant_id, "default");
        assert_eq!(triple.parameters.len(), 11);
        assert_eq!(triple.parameters.get("confirmed_pivots"), Some(&6.0));
        assert_eq!(
            triple.parameters.get("maximum_extreme_difference_atr"),
            Some(&0.25)
        );
        assert_eq!(triple.parameters_sha256.len(), 64);
        let channel = mint_structure_occurrence_identity("CLASS-CHANNEL:v1")
            .expect("CLASS-CHANNEL has a registered source detector identity");
        assert_eq!(channel.catalogue_id, "CLASS-CHANNEL");
        assert_eq!(channel.detector_version, "CLASS-CHANNEL:v1");
        assert_eq!(channel.variant_id, "default");
        assert_eq!(channel.parameters.len(), 6);
        assert_eq!(
            channel
                .parameters
                .get("maximum_parallel_slope_difference_atr"),
            Some(&0.25)
        );
        let rectangle = mint_structure_occurrence_identity("CLASS-RECTANGLE:v1")
            .expect("CLASS-RECTANGLE has a registered source detector identity");
        assert_eq!(rectangle.catalogue_id, "CLASS-RECTANGLE");
        assert_eq!(rectangle.detector_version, "CLASS-RECTANGLE:v1");
        assert_eq!(rectangle.variant_id, "default");
        assert_eq!(rectangle.parameters.len(), 10);
        assert_eq!(
            rectangle.parameters.get("minimum_formation_bars"),
            Some(&10.0)
        );
        assert_eq!(
            rectangle.parameters.get("maximum_boundary_drift_atr"),
            Some(&0.25)
        );
        assert_eq!(
            rectangle.parameters.get("strict_closed_bar_breakout"),
            Some(&1.0)
        );
        assert_eq!(rectangle.parameters_sha256.len(), 64);
        let harmonic = mint_structure_occurrence_identity("HARM-ABCD:v1")
            .expect("HARM-ABCD has a source-backed exact identity");
        assert_eq!(harmonic.catalogue_id, "HARM-ABCD");
        assert_eq!(harmonic.detector_version, "HARM-ABCD:v1");
        assert_eq!(harmonic.variant_id, "default");
        assert_eq!(harmonic.parameters.len(), 9);
        assert_eq!(harmonic.parameters.get("confirmed_pivots"), Some(&4.0));
        assert_eq!(harmonic.parameters.get("bc_ab_min"), Some(&0.382));
        assert_eq!(harmonic.parameters.get("bc_ab_max"), Some(&0.886));
        assert_eq!(harmonic.parameters.get("cd_ab_target"), Some(&1.0));
        assert_eq!(harmonic.parameters.get("cd_ab_tolerance"), Some(&0.10));
        assert_eq!(
            harmonic.parameters.get("completion_zone_width_atr"),
            Some(&0.50)
        );
        assert_eq!(harmonic.parameters_sha256.len(), 64);
        for (detector, catalogue_id, shape) in [
            (
                "CLASS-ASCENDING-TRIANGLE:v1",
                "CLASS-ASCENDING-TRIANGLE",
                1.0,
            ),
            (
                "CLASS-DESCENDING-TRIANGLE:v1",
                "CLASS-DESCENDING-TRIANGLE",
                2.0,
            ),
            (
                "CLASS-SYMMETRIC-TRIANGLE:v1",
                "CLASS-SYMMETRIC-TRIANGLE",
                3.0,
            ),
        ] {
            let triangle = mint_structure_occurrence_identity(detector)
                .expect("triangle variants have a registered source detector identity");
            assert_eq!(triangle.catalogue_id, catalogue_id);
            assert_eq!(triangle.detector_version, detector);
            assert_eq!(triangle.variant_id, "default");
            assert_eq!(triangle.parameters.len(), 13);
            assert_eq!(triangle.parameters.get("triangle_shape"), Some(&shape));
            assert_eq!(
                triangle
                    .parameters
                    .get("expiry_bars_after_line_confirmation"),
                Some(&10.0)
            );
            assert_eq!(triangle.parameters_sha256.len(), 64);
        }
        for (detector, catalogue_id, shape) in [
            ("CLASS-RISING-WEDGE:v1", "CLASS-RISING-WEDGE", 1.0),
            ("CLASS-FALLING-WEDGE:v1", "CLASS-FALLING-WEDGE", 2.0),
        ] {
            let wedge = mint_structure_occurrence_identity(detector)
                .expect("wedge variants have registered source detector identities");
            assert_eq!(wedge.catalogue_id, catalogue_id);
            assert_eq!(wedge.detector_version, detector);
            assert_eq!(wedge.variant_id, "default");
            assert_eq!(wedge.parameters.len(), 10);
            assert_eq!(wedge.parameters.get("wedge_shape"), Some(&shape));
            assert!(!wedge.parameters.contains_key("triangle_shape"));
            let expected = BTreeMap::from([
                ("confirmed_pivots".to_owned(), 4.0),
                ("wedge_shape".to_owned(), shape),
                ("minimum_converging_boundary_slope_atr".to_owned(), 0.25),
                ("minimum_initial_width_atr".to_owned(), 0.5),
                ("maximum_initial_width_atr".to_owned(), 8.0),
                ("minimum_width_reduction_fraction".to_owned(), 0.10),
                ("expiry_bars_after_line_confirmation".to_owned(), 10.0),
                ("expiry_bars_after_breakout".to_owned(), 10.0),
                ("pivot_left".to_owned(), 2.0),
                ("pivot_right".to_owned(), 2.0),
            ]);
            assert_eq!(wedge.parameters, expected);
            assert_eq!(
                wedge.parameters_sha256,
                if shape == 1.0 {
                    "d6a7379ceaf3ca2efcec8086009f62a792509df46059e6f8b5785dafd6e953c1"
                } else {
                    "dc5434cc17eaed6dc8dcb2b03e3dbc3adba9e9eecf46b4d3fe54b35c1e794ceb"
                }
            );
        }
        assert_eq!(
            head_shoulders.parameters.get("confirmed_pivots"),
            Some(&5.0)
        );
        assert_eq!(head_shoulders.parameters_sha256.len(), 64);
    }

    #[test]
    fn rev_qm_uses_exact_catalogue_variant_and_bounded_identity_parameters() {
        let identity = mint_structure_occurrence_identity("REV-QM:v1")
            .expect("REV-QM has a registered source detector identity");
        assert_eq!(identity.catalogue_id, "REV-QM");
        assert_eq!(identity.detector_version, "REV-QM:v1");
        assert_eq!(identity.variant_id, "default");
        assert_eq!(identity.parameters.len(), 8);
        assert_eq!(identity.parameters.get("confirmed_pivots"), Some(&5.0));
        assert_eq!(
            identity
                .parameters
                .get("confirmation_close_strictly_beyond_break_pivot"),
            Some(&1.0)
        );
        assert_eq!(identity.parameters_sha256.len(), 64);
    }

    #[test]
    fn rev123_match_projects_exact_source_identity_and_shared_point_geometry() {
        let mut engine = SignalEngine::default();
        engine.structure_identity_checkpoint_ready = true;
        engine
            .structure_occurrence_armed
            .insert("REV-123:v1".to_owned());
        let mut reversals = vec![StructureReversalProjection {
            detector_id: "REV-123:v1".to_owned(),
            result: "match".to_owned(),
            direction: Some("bullish".to_owned()),
            timeframe_ms: 60_000,
            availability: "available".to_owned(),
            market_stream_status: "continuous".to_owned(),
            observed_at_ms: Some(600_000),
            level: Some(105.0),
            occurred_at_ms: Some(120_000),
            detected_at_ms: Some(360_000),
            confirmed_at_ms: Some(599_999),
            expiry_at_ms: Some(1_560_000),
            geometry: Some(crate::signals::StructureReversalGeometry {
                point1: Some((120_000, 90.0)),
                point2: Some((240_000, 105.0)),
                point3: Some((360_000, 96.0)),
                invalidation_level: Some(90.0),
                pivots: None,
            }),
            ..Default::default()
        }];
        engine.apply_structure_identities(&mut reversals, &mut []);
        let projection = &reversals[0];
        assert_eq!(projection.catalogue_id.as_deref(), Some("REV-123"));
        assert_eq!(projection.detector_version.as_deref(), Some("REV-123:v1"));
        assert_eq!(projection.variant_id.as_deref(), Some("default"));
        assert_eq!(projection.opportunity_identity_version, None);
        assert_eq!(
            projection.parameters.as_ref().unwrap()["expiry_bars_after_point3_confirmation"],
            20.0
        );
        assert_eq!(
            projection.geometry.as_ref().unwrap().point1,
            Some((120_000, 90.0))
        );
        assert_eq!(
            projection.geometry.as_ref().unwrap().point2,
            Some((240_000, 105.0))
        );
        assert_eq!(
            projection.geometry.as_ref().unwrap().point3,
            Some((360_000, 96.0))
        );
        assert_eq!(
            projection.geometry.as_ref().unwrap().invalidation_level,
            Some(90.0)
        );
    }

    fn sfp_checkpoint(identity: super::StructureOccurrenceIdentity) -> StructureIdentityCheckpoint {
        StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".to_owned(),
            watermark: 1,
            closed_bar_epoch: Some(7),
            closed_bar_cursor: Some(20),
            occurrences: vec![identity],
        }
    }

    #[test]
    fn rev_sfp_closed_bar_invalidation_retains_exact_cluster_and_restarts_monotonically() {
        let cluster_id = "op1-0123456789abcdef0123456789abcdef";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(sfp_checkpoint(sfp_identity(cluster_id, 90_000))),
        );
        engine.ingest_structure_trade(60_000, 106.0, 1.0, true, Some("first"));
        engine.ingest_structure_trade(120_000, 104.0, 1.0, true, Some("second"));

        let mut projection = sfp_projection();
        projection.observed_at_ms = engine.structure_last_completed_at;
        let mut reversals = vec![projection];
        engine.apply_structure_identities(&mut reversals, &mut []);
        let terminal = reversals[0]
            .terminal_disposition
            .as_ref()
            .expect("closed close beyond sweep extreme invalidates the exact SFP");
        assert_eq!(reversals[0].result, "terminal_invalidated");
        assert_eq!(terminal.reason, super::TerminalStructureReason::Invalidated);
        assert_eq!(terminal.opportunity_cluster_id, "");
        assert_eq!(terminal.source_time_ms, 119_999);
        assert_eq!((terminal.event_epoch, terminal.cursor), (8, 21));
        assert_eq!(reversals[0].opportunity_cluster_id.as_deref(), None);

        let checkpoint = engine.structure_identity_checkpoint("BTC-USDT");
        assert_eq!(
            (checkpoint.closed_bar_epoch, checkpoint.closed_bar_cursor),
            (Some(8), Some(21))
        );
        assert!(
            checkpoint.occurrences.is_empty(),
            "terminal identity is consumed once"
        );
        let mut restarted = SignalEngine::default();
        restarted.restore_structure_identity_checkpoint("BTC-USDT", Some(checkpoint));
        assert_eq!(
            (
                restarted.structure_closed_bar_epoch,
                restarted.structure_closed_bar_cursor
            ),
            (Some(8), Some(21))
        );
        restarted.ingest_structure_trade(180_000, 104.0, 1.0, true, Some("third"));
        restarted.ingest_structure_trade(240_000, 103.0, 1.0, true, Some("fourth"));
        assert_eq!(
            (
                restarted.structure_closed_bar_epoch,
                restarted.structure_closed_bar_cursor
            ),
            (Some(9), Some(22))
        );
    }

    #[test]
    fn rev_sfp_expiry_is_inclusive_and_retains_exact_cluster() {
        let cluster_id = "op1-fedcba9876543210fedcba9876543210";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(sfp_checkpoint(sfp_identity(cluster_id, 60_000))),
        );
        engine.ingest_structure_trade(60_000, 104.0, 1.0, true, Some("first"));
        engine.ingest_structure_trade(120_000, 104.0, 1.0, true, Some("second"));
        let mut projection = sfp_projection();
        projection.observed_at_ms = engine.structure_last_completed_at;
        let mut reversals = vec![projection];
        engine.apply_structure_identities(&mut reversals, &mut []);

        let terminal = reversals[0]
            .terminal_disposition
            .as_ref()
            .expect("expiry boundary is inclusive");
        assert_eq!(reversals[0].result, "terminal_expired");
        assert_eq!(terminal.reason, super::TerminalStructureReason::Expired);
        assert_eq!(terminal.opportunity_cluster_id, "");
        assert_eq!(terminal.source_time_ms, 119_999);
        assert_eq!((terminal.event_epoch, terminal.cursor), (8, 21));
    }

    #[test]
    fn rev_sfp_terminal_disposition_fails_closed_for_legacy_and_unreliable_continuity() {
        let cluster_id = "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let legacy = StructureIdentityCheckpoint {
            closed_bar_epoch: None,
            closed_bar_cursor: None,
            ..sfp_checkpoint(sfp_identity(cluster_id, 60_000))
        };
        let mut missing = SignalEngine::default();
        missing.restore_structure_identity_checkpoint("BTC-USDT", Some(legacy));
        missing.advance_structure_bar_event(60_000, 106.0);
        let mut reversals = vec![sfp_projection()];
        missing.apply_structure_identities(&mut reversals, &mut []);
        assert!(reversals[0].terminal_disposition.is_none());
        assert_ne!(reversals[0].result, "terminal_invalidated");

        let mut absent = SignalEngine::default();
        absent.restore_structure_identity_checkpoint("BTC-USDT", None);
        absent.advance_structure_bar_event(60_000, 106.0);
        let mut absent_projection = vec![sfp_projection()];
        absent.apply_structure_identities(&mut absent_projection, &mut []);
        assert!(absent_projection[0].terminal_disposition.is_none());
        assert_ne!(absent_projection[0].result, "terminal_invalidated");

        for (stream_status, availability, gap_count, rejected) in [
            ("gap", "available", 0, 0),
            ("active", "available", 1, 0),
            ("out_of_order", "available", 0, 0),
            ("active", "available", 0, 1),
            ("active", "unavailable", 0, 0),
        ] {
            let mut engine = SignalEngine::default();
            engine.restore_structure_identity_checkpoint(
                "BTC-USDT",
                Some(sfp_checkpoint(sfp_identity(cluster_id, 60_000))),
            );
            engine.advance_structure_bar_event(60_000, 106.0);
            let mut projection = sfp_projection();
            projection.market_stream_status = stream_status.into();
            projection.availability = availability.into();
            projection.gap_count = gap_count;
            projection.rejected_out_of_order = rejected;
            let mut projections = vec![projection];
            engine.apply_structure_identities(&mut projections, &mut []);
            assert!(
                projections[0].terminal_disposition.is_none(),
                "status={stream_status}, availability={availability}, gaps={gap_count}, rejected={rejected}"
            );
            assert_ne!(projections[0].result, "terminal_invalidated");
        }
    }

    #[test]
    fn classical_invalidation_reuses_only_checkpointed_match_direction() {
        let mut engine = SignalEngine::default();
        let detector = "CLASS-ASCENDING-TRIANGLE:v1";
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".to_owned(),
                watermark: 0,
                closed_bar_epoch: Some(0),
                closed_bar_cursor: Some(0),
                occurrences: Vec::new(),
            }),
        );
        let mut projection = StructureReversalProjection {
            detector_id: detector.to_owned(),
            result: "no_match".to_owned(),
            direction: None,
            availability: "available".to_owned(),
            market_stream_status: "active".to_owned(),
            ..Default::default()
        };
        engine.apply_structure_identities(std::slice::from_mut(&mut projection), &mut []);
        projection.result = "match".to_owned();
        projection.direction = Some("bullish".to_owned());
        engine.apply_structure_identities(std::slice::from_mut(&mut projection), &mut []);
        let occurrence_id = engine
            .structure_occurrence_identities
            .get(detector)
            .unwrap()
            .detector_occurrence_id
            .clone();
        assert_eq!(
            engine
                .structure_occurrence_identities
                .get(detector)
                .and_then(|identity| identity.structure_direction.as_deref()),
            Some("bullish"),
            "the source match direction is persisted with the occurrence"
        );
        assert_eq!(
            engine
                .structure_occurrence_identities
                .get(detector)
                .unwrap()
                .canonical_opportunity_disposition,
            CanonicalOpportunityDisposition::MissingProducerAssociation
        );
        engine.advance_structure_bar_event(60_000, 106.0);

        let checkpoint = engine.structure_identity_checkpoint("BTC-USDT");
        let encoded = serde_json::to_vec(&checkpoint).unwrap();
        let decoded: StructureIdentityCheckpoint = serde_json::from_slice(&encoded).unwrap();
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", Some(decoded));
        engine.advance_structure_bar_event(120_000, 104.0);
        let source_time = engine.structure_last_completed_at.unwrap();
        projection.result = "no_match".to_owned();
        // The detector intentionally withholds direction after invalidation.
        projection.direction = None;
        projection.observed_at_ms = Some(source_time);
        projection.invalidated_at_ms = Some(source_time);
        projection.availability = "available".to_owned();
        projection.market_stream_status = "active".to_owned();
        engine.apply_structure_identities(std::slice::from_mut(&mut projection), &mut []);
        assert_eq!(projection.result, "terminal_invalidated");
        assert_eq!(projection.direction.as_deref(), Some("bullish"));
        assert_eq!(projection.opportunity_cluster_id.as_deref(), None);
        let terminal = projection.terminal_disposition.unwrap();
        assert_eq!(terminal.reason, super::TerminalStructureReason::Invalidated);
        assert_eq!(terminal.source_time_ms, source_time);
        assert_eq!((terminal.event_epoch, terminal.cursor), (2, 2));

        // Without a checkpointed source direction, neither geometry nor the
        // position side may fill it in; the event remains an ordinary no-match.
        let mut missing = SignalEngine::default();
        let mut identity_without_direction = super::mint_structure_occurrence_identity(detector)
            .expect("registered class detector has durable occurrence identity");
        identity_without_direction.opportunity_cluster_id =
            "op1-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned();
        let missing_checkpoint = StructureIdentityCheckpoint {
            version: 1,
            symbol: "BTC-USDT".to_owned(),
            watermark: 1,
            closed_bar_epoch: Some(7),
            closed_bar_cursor: Some(20),
            occurrences: vec![identity_without_direction],
        };
        missing.restore_structure_identity_checkpoint("BTC-USDT", Some(missing_checkpoint));
        missing.ingest_structure_trade(60_000, 106.0, 1.0, true, Some("first"));
        missing.ingest_structure_trade(120_000, 104.0, 1.0, true, Some("second"));
        let mut no_direction = StructureReversalProjection {
            detector_id: detector.to_owned(),
            result: "no_match".to_owned(),
            direction: None,
            availability: "available".to_owned(),
            market_stream_status: "active".to_owned(),
            observed_at_ms: missing.structure_last_completed_at,
            invalidated_at_ms: missing.structure_last_completed_at,
            ..Default::default()
        };
        missing.apply_structure_identities(std::slice::from_mut(&mut no_direction), &mut []);
        assert_eq!(no_direction.result, "no_match");
        assert!(no_direction.terminal_disposition.is_none());
    }

    #[test]
    fn classical_invalidation_requires_the_exact_observed_closed_bar() {
        let mut engine = SignalEngine::default();
        let detector = "CLASS-RISING-WEDGE:v1";
        let identity =
            super::mint_structure_occurrence_identity_with_direction(detector, Some("bearish"))
                .unwrap();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".to_owned(),
                watermark: 1,
                closed_bar_epoch: Some(7),
                closed_bar_cursor: Some(20),
                occurrences: vec![identity],
            }),
        );
        engine.ingest_structure_trade(60_000, 106.0, 1.0, true, Some("first"));
        engine.ingest_structure_trade(120_000, 104.0, 1.0, true, Some("second"));
        let observed = engine.structure_last_completed_at.unwrap();
        let mut projection = StructureReversalProjection {
            detector_id: detector.to_owned(),
            result: "no_match".to_owned(),
            availability: "available".to_owned(),
            market_stream_status: "active".to_owned(),
            observed_at_ms: Some(observed),
            invalidated_at_ms: Some(observed.saturating_sub(1)),
            ..Default::default()
        };
        engine.apply_structure_identities(std::slice::from_mut(&mut projection), &mut []);
        assert_eq!(projection.result, "no_match");
        assert!(projection.terminal_disposition.is_none());
    }

    #[test]
    fn structure_occurrence_ids_are_stable_distinct_and_restored() {
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".to_owned(),
                watermark: 0,
                closed_bar_epoch: Some(0),
                closed_bar_cursor: Some(0),
                occurrences: Vec::new(),
            }),
        );
        let mut reversals = vec![reversal("no_match")];
        let mut continuations = vec![continuation("no_match")];
        engine.apply_structure_identities(&mut reversals, &mut continuations);

        reversals[0].result = "match".into();
        continuations[0].result = "match".into();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        let first_reversal = engine
            .structure_occurrence_identities
            .get("REV-2BAR:v1")
            .unwrap()
            .detector_occurrence_id
            .clone();
        let first_continuation = engine
            .structure_occurrence_identities
            .get("CONT-BP:v1")
            .unwrap()
            .detector_occurrence_id
            .clone();
        assert_eq!(continuations[0].catalogue_id.as_deref(), Some("CONT-BP"));
        assert_eq!(
            continuations[0].detector_version.as_deref(),
            Some("CONT-BP:v1")
        );
        assert_eq!(
            continuations[0].parameters.as_ref().unwrap()["lookback_bars"],
            20.0
        );
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        assert_eq!(reversals[0].opportunity_cluster_id.as_deref(), None);
        assert_eq!(continuations[0].opportunity_cluster_id.as_deref(), None);

        let checkpoint = engine.structure_identity_checkpoint("BTC-USDT");
        assert_eq!(checkpoint.occurrences.len(), 2);
        let mut restored = SignalEngine::default();
        restored.restore_structure_identity_checkpoint("BTC-USDT", Some(checkpoint.clone()));
        let mut restored_reversals = vec![reversal("match")];
        let mut restored_continuations = vec![continuation("match")];
        restored.apply_structure_identities(&mut restored_reversals, &mut restored_continuations);
        assert_eq!(
            restored_reversals[0].opportunity_cluster_id.as_deref(),
            None
        );
        assert_eq!(
            restored_continuations[0].opportunity_cluster_id.as_deref(),
            None
        );

        reversals[0].result = "unavailable".into();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        assert!(reversals[0].opportunity_cluster_id.is_none());
        reversals[0].result = "match".into();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        assert!(reversals[0].opportunity_cluster_id.is_none());

        reversals[0].result = "no_match".into();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        reversals[0].result = "match".into();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        assert!(reversals[0].opportunity_cluster_id.is_none());
        assert_ne!(
            engine
                .structure_occurrence_identities
                .get("REV-2BAR:v1")
                .unwrap()
                .detector_occurrence_id,
            first_reversal
        );
        assert_eq!(
            engine.structure_identity_checkpoint("BTC-USDT").watermark,
            3
        );
    }

    #[test]
    fn h1h2_detector_identity_uses_the_exact_versioned_attempt_parameters() {
        let identity = mint_structure_occurrence_identity("CONT-H1H2-L1L2:v1")
            .expect("supported H1/H2 detector has a source identity");
        assert_eq!(identity.catalogue_id, "CONT-H1H2-L1L2");
        assert_eq!(identity.detector_version, "CONT-H1H2-L1L2:v1");
        assert_eq!(identity.variant_id, "default");
        assert_eq!(identity.parameters["confirmed_trend_swings"], 4.0);
        assert_eq!(identity.parameters["maximum_attempts"], 2.0);
        assert_eq!(identity.parameters["recent_window_bars"], 12.0);
        assert_eq!(
            identity.parameters["strict_close_beyond_prior_extreme"],
            1.0
        );
    }

    #[test]
    fn missing_or_unsupported_checkpoint_withholds_existing_match_identity() {
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", None);
        let mut reversals = vec![reversal("match")];
        let mut continuations = Vec::new();
        engine.apply_structure_identities(&mut reversals, &mut continuations);
        assert!(reversals[0].opportunity_cluster_id.is_none());

        let mut unsupported = StructureIdentityCheckpoint {
            version: 9,
            symbol: "BTC-USDT".into(),
            watermark: 0,
            closed_bar_epoch: None,
            closed_bar_cursor: None,
            occurrences: Vec::new(),
        };
        unsupported
            .occurrences
            .push(super::mint_structure_occurrence_identity("REV-2BAR:v1").unwrap());
        let mut restarted = SignalEngine::default();
        restarted.restore_structure_identity_checkpoint("BTC-USDT", Some(unsupported));
        let mut current = vec![reversal("match")];
        restarted.apply_structure_identities(&mut current, &mut Vec::new());
        assert!(current[0].opportunity_cluster_id.is_none());
        assert!(!super::valid_structure_identity_checkpoint(
            &StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".into(),
                watermark: 0,
                closed_bar_epoch: None,
                closed_bar_cursor: None,
                occurrences: (0..65)
                    .map(|_| super::mint_structure_occurrence_identity("REV-2BAR:v1").unwrap())
                    .collect::<Vec<_>>(),
            }
        ));
    }

    #[test]
    fn structure_model_receives_only_completed_causal_trade_candles() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 100.0, 2.0, true, Some("a"));
        engine.on_trade(59_000, 102.0, 1.0, false, Some("b"));
        assert!(engine.structure_model.status().last_closed_at_ms.is_none());
        engine.on_trade(60_000, 101.0, 3.0, true, Some("c"));
        let model = engine.structure_model.snapshot_at(60_000);
        assert_eq!(model.status.last_closed_at_ms, Some(59_999));
        assert_eq!(model.candle_reversals.len(), 6);
        assert!(
            model
                .candle_reversals
                .iter()
                .all(|assessment| assessment.observed_at_ms == Some(59_999))
        );
        let signal = engine.snapshot("BTC-USDT", 60_000).unwrap();
        assert_eq!(signal.candle_reversals.len(), 21);
        let detector_ids = signal
            .candle_reversals
            .iter()
            .map(|assessment| assessment.detector_id.as_str())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(detector_ids.len(), 21, "detector projections remain unique");
        let classical_ids = detector_ids
            .iter()
            .copied()
            .filter(|detector| detector.starts_with("CLASS-"))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            classical_ids,
            [
                "CLASS-DOUBLE:v1",
                "CLASS-HS:v1",
                "CLASS-TRIPLE:v1",
                "CLASS-CHANNEL:v1",
                "CLASS-RECTANGLE:v1",
                "CLASS-ASCENDING-TRIANGLE:v1",
                "CLASS-DESCENDING-TRIANGLE:v1",
                "CLASS-SYMMETRIC-TRIANGLE:v1",
                "CLASS-RISING-WEDGE:v1",
                "CLASS-FALLING-WEDGE:v1",
            ]
            .into_iter()
            .collect()
        );
        assert!(detector_ids.contains("HARM-ABCD:v1"));
        assert!(
            signal
                .continuations
                .iter()
                .any(|assessment| assessment.detector_id == "CLASS-CUP:v1")
        );
        assert_eq!(signal.candle_reversals[0].timeframe_ms, 60_000);
        assert_eq!(
            signal.candle_reversals[0].observed_at_ms,
            Some(59_999),
            "structure observation time must identify the latest completed causal bar"
        );
        assert_eq!(
            signal.candle_reversals[0].market_stream_status,
            "developing_only"
        );
        let drive = signal
            .candle_reversals
            .iter()
            .find(|assessment| assessment.detector_id == "REV-3DRIVE:v1")
            .unwrap();
        assert_eq!(drive.result, "unavailable");
        assert_eq!(drive.availability, "warming_up");
        let qm = signal
            .candle_reversals
            .iter()
            .find(|assessment| assessment.detector_id == "REV-QM:v1")
            .unwrap();
        assert_eq!(qm.result, "unavailable");
        assert_eq!(qm.availability, "warming_up");
        for detector in [
            "CLASS-DOUBLE:v1",
            "CLASS-HS:v1",
            "CLASS-TRIPLE:v1",
            "CLASS-CHANNEL:v1",
        ] {
            let assessment = signal
                .candle_reversals
                .iter()
                .find(|assessment| assessment.detector_id == detector)
                .unwrap();
            assert_eq!(assessment.result, "unavailable");
            assert_eq!(assessment.availability, "warming_up");
            assert!(assessment.geometry.is_none());
            assert!(assessment.pattern_geometry.is_none());
        }
        for detector in ["CLASS-RISING-WEDGE:v1", "CLASS-FALLING-WEDGE:v1"] {
            let assessment = signal
                .candle_reversals
                .iter()
                .find(|assessment| assessment.detector_id == detector)
                .expect("both wedge detectors are emitted for each completed source candle");
            assert_eq!(assessment.result, "unavailable");
            assert_eq!(assessment.availability, "warming_up");
            assert_eq!(assessment.observed_at_ms, Some(59_999));
            assert!(assessment.geometry.is_none());
            assert!(assessment.pattern_geometry.is_none());
        }
        let sfp = signal
            .candle_reversals
            .iter()
            .find(|assessment| assessment.detector_id == "REV-SFP:v1")
            .unwrap();
        assert_eq!(sfp.result, "unavailable");
        assert!(sfp.level.is_none());
        assert!(sfp.confirmed_at_ms.is_none());
        assert_eq!(engine.structure_current_bar.unwrap().start_ms, 60_000);
        assert!(engine.structure_trade_ids.contains("c"));
    }

    #[test]
    fn structure_projection_exposes_developing_and_out_of_order_feed_status() {
        let mut engine = SignalEngine::default();
        engine.on_trade(61_000, 10.0, 1.0, true, Some("later"));
        let (reversals, _) = engine.structure_projection(61_000);
        assert!(
            reversals
                .iter()
                .all(|assessment| assessment.market_stream_status == "developing_only")
        );
        engine.on_trade(60_000, 9.0, 1.0, false, Some("late"));
        let (reversals, _) = engine.structure_projection(61_000);
        assert!(
            reversals
                .iter()
                .all(|assessment| assessment.market_stream_status == "out_of_order")
        );
        let sfp = reversals
            .iter()
            .find(|assessment| assessment.detector_id == "REV-SFP:v1")
            .unwrap();
        assert_eq!(sfp.result, "unavailable");
        assert_eq!(sfp.availability, "out_of_order");
        assert!(sfp.level.is_none());
        assert!(sfp.penetration_atr.is_none());
    }

    #[test]
    fn structure_projection_emits_causal_classical_triangle_source_identity() {
        use crate::market_structure::{Availability, Candle, Config, MarketStructureModel};

        const DETECTOR: &str = "CLASS-ASCENDING-TRIANGLE:v1";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", None);
        engine
            .structure_occurrence_armed
            .insert(DETECTOR.to_owned());
        engine.structure_model = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        let high_low = [
            (104.0, 102.0),
            (110.0, 102.0),
            (104.0, 102.0),
            (104.0, 95.0),
            (104.0, 102.0),
            (110.0, 102.0),
            (104.0, 102.0),
            (104.0, 98.0),
            (104.0, 102.0),
        ];
        for (minute, (high, low)) in high_low.into_iter().enumerate() {
            let open_time_ms = minute as u64 * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms,
                open: 103.0,
                high,
                low,
                close: 103.0,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            });
            engine.structure_last_completed_at = Some(close_time_ms);
        }

        let (reversals, _) = engine.structure_projection(539_999);
        let triangle = reversals
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .expect("the production projection includes the triangle detector");
        assert_eq!(triangle.result, "match");
        assert_eq!(
            triangle.direction, None,
            "direction is withheld pre-breakout"
        );
        assert_eq!(
            triangle.catalogue_id.as_deref(),
            Some("CLASS-ASCENDING-TRIANGLE")
        );
        assert_eq!(triangle.detector_version.as_deref(), Some(DETECTOR));
        assert_eq!(triangle.variant_id.as_deref(), Some("default"));
        assert_eq!(triangle.opportunity_identity_version, None);
        assert!(triangle.opportunity_cluster_id.is_none());
        assert!(
            triangle
                .parameters_sha256
                .as_ref()
                .is_some_and(|hash| hash.len() == 64)
        );
        assert_eq!(triangle.occurred_at_ms, Some(119_999));
        assert_eq!(triangle.detected_at_ms, Some(539_999));
        assert_eq!(triangle.confirmed_at_ms, None);
        let geometry = triangle
            .pattern_geometry
            .as_ref()
            .expect("matched triangle source geometry remains typed");
        assert_eq!(geometry.pivots.as_ref().unwrap().len(), 4);
        assert_eq!(geometry.pivot_detection_at_ms.as_ref().unwrap().len(), 4);
        assert_eq!(geometry.pivot_confirmation_at_ms.as_ref().unwrap().len(), 4);
        assert_eq!(geometry.occurred_at_ms, Some(119_999));
        assert_eq!(geometry.detected_at_ms, Some(539_999));
        assert_eq!(geometry.confirmed_at_ms, None);

        let first_cluster = triangle.opportunity_cluster_id.clone();
        let (repeated, _) = engine.structure_projection(539_999);
        assert_eq!(
            repeated
                .iter()
                .find(|assessment| assessment.detector_id == DETECTOR)
                .unwrap()
                .opportunity_cluster_id,
            first_cluster,
            "one source occurrence retains its identity across repeated projections"
        );

        engine.structure_input_availability = Some(Availability::Stale);
        let (stale, _) = engine.structure_projection(539_999);
        let stale_triangle = stale
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .unwrap();
        assert_eq!(stale_triangle.result, "unavailable");
        assert_eq!(stale_triangle.availability, "stale");
        assert!(stale_triangle.pattern_geometry.is_none());
        assert!(stale_triangle.opportunity_cluster_id.is_none());
    }

    #[test]
    fn structure_projection_emits_causal_rectangle_geometry_and_stable_identity() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        const DETECTOR: &str = "CLASS-RECTANGLE:v1";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", None);
        engine
            .structure_occurrence_armed
            .insert(DETECTOR.to_owned());
        engine.structure_model = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for minute in 0..18_u64 {
            let (high, low, close) = match minute {
                2 | 12 => (110.0, 104.0, 105.0),
                6 | 16 => (106.0, 100.0, 105.0),
                _ => (106.0, 104.0, 105.0),
            };
            let open_time_ms = minute * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms,
                open: 105.0,
                high,
                low,
                close,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            });
            engine.structure_last_completed_at = Some(close_time_ms);
        }

        let (as_of_forming, _) = engine.structure_projection(1_079_999);
        let forming = as_of_forming
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .expect("production projection includes the rectangle detector");
        assert_eq!(forming.result, "match");
        assert_eq!(forming.direction, None);
        assert_eq!(forming.catalogue_id.as_deref(), Some("CLASS-RECTANGLE"));
        assert_eq!(forming.detector_version.as_deref(), Some(DETECTOR));
        assert_eq!(forming.variant_id.as_deref(), Some("default"));
        assert_eq!(forming.opportunity_identity_version, None);
        assert_eq!(forming.occurred_at_ms, Some(179_999));
        assert_eq!(forming.confirmed_at_ms, None);
        let source_id = engine
            .structure_occurrence_identities
            .get(DETECTOR)
            .unwrap()
            .detector_occurrence_id
            .clone();
        let (repeated_forming, _) = engine.structure_projection(1_079_999);
        assert_eq!(
            repeated_forming
                .iter()
                .find(|assessment| assessment.detector_id == DETECTOR)
                .unwrap()
                .opportunity_cluster_id,
            None,
            "repeated projection of the same source occurrence retains its identity"
        );
        let geometry = forming
            .pattern_geometry
            .as_ref()
            .expect("rectangle source pivots are projected through the typed contract");
        assert_eq!(
            geometry.pivots.as_deref(),
            Some(
                &[
                    (179_999, 110.0),
                    (419_999, 100.0),
                    (779_999, 110.0),
                    (1_019_999, 100.0),
                ][..]
            )
        );
        assert_eq!(
            geometry.pivot_detection_at_ms.as_deref(),
            Some(&[239_999, 479_999, 839_999, 1_079_999][..])
        );
        assert_eq!(
            geometry.pivot_confirmation_at_ms.as_deref(),
            Some(&[239_999, 479_999, 839_999, 1_079_999][..])
        );
        assert_eq!(geometry.expiry_at_ms, Some(2_279_999));

        let open_time_ms = 18 * 60_000;
        let close_time_ms = open_time_ms + 59_999;
        engine.structure_model.update(Candle {
            open_time_ms,
            close_time_ms,
            open: 110.0,
            high: 112.0,
            low: 109.0,
            close: 111.0,
            volume: 1.0,
            signed_flow: None,
            closed: true,
        });
        engine.structure_last_completed_at = Some(close_time_ms);
        let (current, _) = engine.structure_projection(close_time_ms);
        let breakout = current
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .unwrap();
        assert_eq!(
            breakout.direction.as_deref(),
            Some("bullish"),
            "unexpected projected rectangle breakout: {breakout:?}"
        );
        assert_eq!(breakout.opportunity_cluster_id.as_deref(), None);
        let projected_geometry = breakout.pattern_geometry.as_ref().unwrap();
        assert_eq!(projected_geometry.target_level, Some(120.0));
        assert_eq!(projected_geometry.invalidation_level, Some(100.0));
        assert_eq!(projected_geometry.confirmed_at_ms, Some(1_139_999));

        let (historical, _) = engine.structure_projection(1_079_999);
        let replay = historical
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .unwrap();
        assert_eq!(replay.result, "unavailable");
        assert_eq!(replay.direction, None);
        assert!(replay.pattern_geometry.is_none());
        assert!(replay.opportunity_cluster_id.is_none());
    }

    #[test]
    fn structure_projection_emits_confirmed_triple_source_geometry_and_identity() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        const DETECTOR: &str = "CLASS-TRIPLE:v1";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint("BTC-USDT", None);
        engine
            .structure_occurrence_armed
            .insert(DETECTOR.to_owned());
        engine.structure_model = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for minute in 0..25_u64 {
            let (high, low, close) = match minute {
                2 => (90.0, 80.0, 85.0),
                6 => (110.0, 100.0, 105.0),
                10 => (100.0, 90.0, 95.0),
                14 => (111.0, 101.0, 106.0),
                18 => (101.0, 91.0, 96.0),
                22 => (110.5, 100.5, 105.0),
                24 => (94.0, 88.0, 89.0),
                _ => (105.0, 95.0, 100.0),
            };
            let open_time_ms = minute * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms,
                open: close,
                high,
                low,
                close,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            });
            engine.structure_last_completed_at = Some(close_time_ms);
        }

        let (current, _) = engine.structure_projection(1_499_999);
        let source = current
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .expect("shared model projects CLASS-TRIPLE");
        assert_eq!(source.result, "match");
        assert_eq!(source.direction.as_deref(), Some("bearish"));
        assert_eq!(source.catalogue_id.as_deref(), Some("CLASS-TRIPLE"));
        assert_eq!(source.detector_version.as_deref(), Some(DETECTOR));
        assert_eq!(source.variant_id.as_deref(), Some("default"));
        assert_eq!(source.opportunity_identity_version, None);
        assert_eq!(source.confirmed_at_ms, Some(1_499_999));
        let geometry = source.pattern_geometry.as_ref().unwrap();
        assert_eq!(geometry.pivots.as_ref().map(Vec::len), Some(6));
        assert_eq!(
            geometry.pivot_detection_at_ms.as_ref().map(Vec::len),
            Some(6)
        );
        assert_eq!(
            geometry.pivot_confirmation_at_ms.as_ref().map(Vec::len),
            Some(6)
        );
        assert_eq!(geometry.invalidation_level, Some(111.0));
        assert!(geometry.target_level.is_some_and(|target| target < 90.0));
        assert_eq!(geometry.occurred_at_ms, Some(179_999));
        assert_eq!(
            source
                .parameters
                .as_ref()
                .and_then(|parameters| parameters.get("confirmed_pivots")),
            Some(&6.0)
        );
        assert_eq!(source.parameters_sha256.as_ref().map(String::len), Some(64));

        let (historical, _) = engine.structure_projection(1_439_999);
        let as_of = historical
            .iter()
            .find(|assessment| assessment.detector_id == DETECTOR)
            .unwrap();
        assert_ne!(
            as_of.result, "match",
            "future breakout bar must not repaint prior projection"
        );
        assert!(as_of.opportunity_cluster_id.is_none());
    }

    #[test]
    fn structure_projection_carries_causal_sfp_geometry_and_lifecycle() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        let mut engine = SignalEngine::default();
        engine.structure_model = MarketStructureModel::new(Config {
            pivot_left: 1,
            pivot_right: 1,
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        let bars = [
            (100.0, 102.0, 98.0, 100.0),
            (101.0, 110.0, 99.0, 105.0),
            (102.0, 104.0, 100.0, 102.0),
            (104.0, 111.0, 101.0, 109.0),
        ];
        for (minute, (open, high, low, close)) in bars.into_iter().enumerate() {
            let open_time_ms = minute as u64 * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms,
                open,
                high,
                low,
                close,
                volume: 100.0,
                signed_flow: Some(0.0),
                closed: true,
            });
            engine.structure_last_completed_at = Some(close_time_ms);
        }

        let (reversals, _) = engine.structure_projection(239_999);
        let sfp = reversals
            .iter()
            .find(|assessment| assessment.detector_id == "REV-SFP:v1")
            .unwrap();
        assert_eq!(sfp.result, "match");
        assert_eq!(sfp.direction.as_deref(), Some("bearish"));
        assert!(sfp.level.is_some());
        assert!(sfp.sweep_extreme.is_some());
        assert!(
            sfp.atr_at_sweep
                .is_some_and(|value| value.is_finite() && value > 0.0)
        );
        assert!(sfp.target_level.is_none_or(|target| target < 109.0));
        assert!(
            sfp.penetration_atr
                .is_some_and(|value| (0.10..=0.50).contains(&value))
        );
        assert_eq!(sfp.occurred_at_ms, Some(180_000));
        assert_eq!(sfp.detected_at_ms, Some(239_999));
        assert_eq!(sfp.confirmed_at_ms, Some(239_999));
        assert_eq!(sfp.expiry_at_ms, Some(839_999));
        assert_eq!(sfp.confirmation_bars, Some(1));
        assert_eq!(sfp.observed_at_ms, Some(239_999));
    }

    #[test]
    fn structure_projection_carries_breakout_pullback_boundary_identity_and_retest() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".into(),
                watermark: 0,
                closed_bar_epoch: Some(1),
                closed_bar_cursor: Some(1),
                occurrences: Vec::new(),
            }),
        );
        engine.structure_model = MarketStructureModel::new(Config {
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for minute in 0..20_u64 {
            let open_time_ms = minute * 60_000;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms: open_time_ms + 59_999,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 100.0,
                signed_flow: None,
                closed: true,
            });
        }
        for (minute, open, high, low, close) in [
            (20_u64, 100.5, 102.2, 100.3, 102.0),
            (21_u64, 102.5, 103.5, 102.0, 103.0),
        ] {
            let open_time_ms = minute * 60_000;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms: open_time_ms + 59_999,
                open,
                high,
                low,
                close,
                volume: 100.0,
                signed_flow: None,
                closed: true,
            });
            engine.structure_last_completed_at = Some(open_time_ms + 59_999);
        }
        let pre_retest_at_ms = 22 * 60_000 - 1;
        let (_, pre_retest_continuations) = engine.structure_projection(pre_retest_at_ms);
        let pre_retest = pre_retest_continuations
            .iter()
            .find(|projection| projection.detector_id == "CONT-BP:v1")
            .unwrap();
        assert_eq!(pre_retest.result, "no_match");
        assert!(pre_retest.opportunity_cluster_id.is_none());

        let open_time_ms = 22 * 60_000;
        engine.structure_model.update(Candle {
            open_time_ms,
            close_time_ms: open_time_ms + 59_999,
            open: 101.1,
            high: 101.6,
            low: 100.8,
            close: 101.4,
            volume: 100.0,
            signed_flow: None,
            closed: true,
        });
        let observed_at_ms = open_time_ms + 59_999;
        engine.structure_last_completed_at = Some(observed_at_ms);

        let (_, continuations) = engine.structure_projection(observed_at_ms);
        let breakout_pullback = continuations
            .iter()
            .find(|projection| projection.detector_id == "CONT-BP:v1")
            .expect("shared structure model exposes CONT-BP");
        assert_eq!(breakout_pullback.result, "match");
        assert_eq!(breakout_pullback.direction.as_deref(), Some("bullish"));
        assert_eq!(breakout_pullback.boundary_level, Some(101.0));
        assert_eq!(breakout_pullback.breakout_at_ms, Some(20 * 60_000 + 59_999));
        assert_eq!(breakout_pullback.retest_at_ms, Some(observed_at_ms));
        assert_eq!(breakout_pullback.retest_tolerance_atr, Some(0.25));
        assert!(
            breakout_pullback
                .atr_at_breakout
                .is_some_and(|atr| atr > 0.0)
        );
        assert!(breakout_pullback.opportunity_cluster_id.is_none());
        let independent_occurrence = engine
            .structure_occurrence_identities
            .get("CONT-BP:v1")
            .expect("unsupported cross-detector association retains its independent occurrence");
        assert!(
            independent_occurrence
                .detector_occurrence_id
                .starts_with("op1-")
        );
        assert_eq!(
            independent_occurrence.canonical_opportunity_disposition,
            CanonicalOpportunityDisposition::MissingProducerAssociation
        );
        assert_eq!(breakout_pullback.catalogue_id.as_deref(), Some("CONT-BP"));
        assert_eq!(
            breakout_pullback.detector_version.as_deref(),
            Some("CONT-BP:v1")
        );
        assert_eq!(
            breakout_pullback.parameters.as_ref().unwrap()["lookback_bars"],
            20.0
        );
    }

    #[test]
    fn structure_projection_carries_causal_fakey_lifecycle_and_replay_stable_identity() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        let bars = [
            (100.0, 103.0, 97.0, 100.0),
            (100.0, 102.0, 98.0, 100.0),
            (101.0, 104.0, 100.0, 103.0),
            (102.0, 102.0, 102.0, 102.0),
        ];
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".into(),
                watermark: 0,
                closed_bar_epoch: Some(1),
                closed_bar_cursor: Some(1),
                occurrences: Vec::new(),
            }),
        );
        engine.structure_model = MarketStructureModel::new(Config {
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        let mut canonical_root = None;
        for (minute, (open, high, low, close)) in bars.into_iter().enumerate() {
            let open_time_ms = minute as u64 * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            let source = SourceRecordIdentity::new(

                    "feed.test.trade",

                    "epoch-7",

                    format!("bar-{minute}"),

                );
            engine.structure_model.update_with_source_lineage(
                Candle {
                    open_time_ms,
                    close_time_ms,
                    open,
                    high,
                    low,
                    close,
                    volume: 100.0,
                    signed_flow: None,
                    closed: true,
                },
                vec![source],
                true,
            );
            engine.structure_last_completed_at = Some(close_time_ms);
            engine.structure_last_trade_at = Some(close_time_ms);
            let (_, projections) = engine.structure_projection(close_time_ms);
            let fakey = projections
                .iter()
                .find(|projection| projection.detector_id == "CONT-FAKEY:v1")
                .unwrap();
            if minute == 2 {
                assert_eq!(fakey.result, "no_match");
                assert_eq!(fakey.lifecycle_state.as_deref(), Some("developing"));
                let inside_bar = projections
                    .iter()
                    .find(|projection| projection.detector_id == "CONT-IB:v1")
                    .unwrap();
                assert_eq!(inside_bar.result, "match");
                assert_eq!(inside_bar.breakout_at_ms, Some(close_time_ms));
                assert!(inside_bar.opportunity_cluster_id.is_some());
                assert_eq!(
                    inside_bar.opportunity_cluster_id,
                    engine
                        .structure_occurrence_identities
                        .get("CONT-FAKEY:v1")
                        .map(|identity| identity.opportunity_cluster_id.clone())
                );
                assert!(fakey.opportunity_cluster_id.is_none());
                canonical_root = inside_bar.opportunity_cluster_id.clone();
                let ib_identity = engine
                    .structure_occurrence_identities
                    .get("CONT-IB:v1")
                    .unwrap();
                let fakey_identity = engine
                    .structure_occurrence_identities
                    .get("CONT-FAKEY:v1")
                    .unwrap();
                assert_eq!(
                    ib_identity.opportunity_cluster_id,
                    fakey_identity.opportunity_cluster_id
                );
                assert_ne!(
                    ib_identity.detector_occurrence_id,
                    fakey_identity.detector_occurrence_id
                );
                assert_eq!(ib_identity.opportunity_created_at_ms, Some(close_time_ms));
                assert_eq!(
                    fakey_identity.opportunity_created_at_ms,
                    Some(close_time_ms)
                );
                assert_eq!(ib_identity.opportunity_schema_version, Some(1));
            }
            if minute == 3 {
                assert_eq!(fakey.result, "match");
                assert_eq!(fakey.lifecycle_state.as_deref(), Some("confirmed"));
                assert_eq!(fakey.direction.as_deref(), Some("bearish"));
                assert_eq!(fakey.boundary_level, Some(102.0));
                assert_eq!(fakey.breakout_at_ms, Some(179_999));
                assert_eq!(fakey.retest_at_ms, Some(239_999));
                assert_eq!(fakey.expiry_at_ms, Some(480_000));
                assert_eq!(fakey.opportunity_cluster_id, canonical_root);
                assert_eq!(fakey.catalogue_id.as_deref(), Some("CONT-FAKEY"));
                assert_eq!(fakey.detector_version.as_deref(), Some("CONT-FAKEY:v1"));
                let parameters = fakey.parameters.as_ref().unwrap();
                assert_eq!(parameters.len(), 8);
                assert_eq!(parameters["bars_required"], 3.0);
                assert_eq!(parameters["maximum_reentry_bars"], 5.0);
                assert_eq!(
                    fakey.parameters_sha256.as_deref(),
                    super::parameters_sha256(parameters).as_deref()
                );
                assert!(
                    fakey
                        .opportunity_cluster_id
                        .as_deref()
                        .is_some_and(|id| id.starts_with("producer-opportunity:v1:"))
                );
            }
        }

        let first_projection = engine
            .structure_projection(239_999)
            .1
            .into_iter()
            .find(|projection| projection.detector_id == "CONT-FAKEY:v1")
            .unwrap();
        let occurrence_id = engine
            .structure_occurrence_identities
            .get("CONT-FAKEY:v1")
            .unwrap()
            .detector_occurrence_id
            .clone();
        let checkpoint = engine.structure_identity_checkpoint("BTC-USDT");
        engine.structure_input_availability = Some(crate::market_structure::Availability::Gap);
        let gap_projection = engine
            .structure_projection(239_999)
            .1
            .into_iter()
            .find(|projection| projection.detector_id == "CONT-FAKEY:v1")
            .unwrap();
        assert_eq!(gap_projection.result, "unavailable");
        assert_eq!(gap_projection.lifecycle_state, None);
        assert_eq!(gap_projection.boundary_level, None);
        assert_eq!(gap_projection.opportunity_cluster_id, None);

        let mut restarted = SignalEngine::default();
        restarted.restore_structure_identity_checkpoint("BTC-USDT", Some(checkpoint));
        restarted.structure_model = MarketStructureModel::new(Config {
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        for (minute, (open, high, low, close)) in bars.into_iter().enumerate() {
            let open_time_ms = minute as u64 * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            let source = SourceRecordIdentity::new(

                    "feed.test.trade",

                    "epoch-7",

                    format!("bar-{minute}"),

                );
            restarted.structure_model.update_with_source_lineage(
                Candle {
                    open_time_ms,
                    close_time_ms,
                    open,
                    high,
                    low,
                    close,
                    volume: 100.0,
                    signed_flow: None,
                    closed: true,
                },
                vec![source],
                true,
            );
            restarted.structure_last_completed_at = Some(close_time_ms);
            restarted.structure_last_trade_at = Some(close_time_ms);
        }
        let replayed = restarted
            .structure_projection(239_999)
            .1
            .into_iter()
            .find(|projection| projection.detector_id == "CONT-FAKEY:v1")
            .unwrap();
        assert_eq!(replayed.result, "match");
        assert_eq!(
            replayed.opportunity_cluster_id,
            first_projection.opportunity_cluster_id
        );
        assert_eq!(replayed.boundary_level, first_projection.boundary_level);
        assert_eq!(replayed.breakout_at_ms, first_projection.breakout_at_ms);
        assert_eq!(replayed.retest_at_ms, first_projection.retest_at_ms);
        assert_eq!(replayed.parameters, first_projection.parameters);
        assert_eq!(
            replayed.parameters_sha256,
            first_projection.parameters_sha256
        );
    }

    #[test]
    fn source_backed_episode_enters_through_production_trade_ingestion_and_recovery_contract() {
        use crate::signals::StructureIdentityCheckpoint;

        let bars = [
            [95.0, 100.0, 90.0, 95.0],
            [95.0, 98.0, 92.0, 96.0],
            [97.0, 102.0, 94.0, 101.0],
            [100.0, 101.0, 95.0, 96.0],
        ];
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: "BTC-USDT".into(),
                watermark: 0,
                closed_bar_epoch: Some(1),
                closed_bar_cursor: Some(1),
                occurrences: Vec::new(),
            }),
        );
        let mut breakout_projection = None;
        let mut confirmed_projection = None;
        let idle_prices = [100.0];
        for minute in 0..5 {
            let samples: &[f64] = bars.get(minute).map_or(&idle_prices, |bar| &bar[..]);
            for (sample_index, price) in samples.iter().copied().enumerate() {
                let timestamp = minute as u64 * 60_000 + sample_index as u64 * 1_000;
                let trade_id = format!("trade-{minute}-{sample_index}");
                let source = SourceRecordIdentity::new(

                        "feed.okx.trade",

                        "session-17",

                        trade_id.clone(),

                    );
                engine.ingest_structure_trade_with_source(
                    timestamp,
                    price,
                    1.0,
                    true,
                    Some(&trade_id),
                    Some(&source),
                );
                if minute == 3 && sample_index == 0 {
                    breakout_projection = Some(engine.structure_projection(179_999).1);
                }
                if minute == 4 && sample_index == 0 {
                    confirmed_projection = Some(engine.structure_projection(239_999).1);
                }
            }
        }
        let breakout = breakout_projection.expect("bar rollover publishes the completed breakout");
        let ib = breakout
            .iter()
            .find(|p| p.detector_id == "CONT-IB:v1")
            .unwrap();
        let fakey = breakout
            .iter()
            .find(|p| p.detector_id == "CONT-FAKEY:v1")
            .unwrap();
        assert_eq!(ib.result, "match");
        assert_eq!(fakey.lifecycle_state.as_deref(), Some("developing"));
        assert!(ib.opportunity_cluster_id.is_some());
        assert!(fakey.opportunity_cluster_id.is_none());

        let confirmed = confirmed_projection.expect("later bar rollover confirms FAKEY");
        let later = confirmed
            .iter()
            .find(|p| p.detector_id == "CONT-FAKEY:v1")
            .unwrap();
        assert_eq!(later.result, "match");
        assert_eq!(later.opportunity_cluster_id, ib.opportunity_cluster_id);
        assert_eq!(later.retest_at_ms, Some(239_999));
    }

    #[test]
    fn structure_projection_keeps_squeeze_missing_required_data_explicit() {
        use crate::market_structure::{Candle, Config, MarketStructureModel};

        let mut engine = SignalEngine::default();
        engine.structure_model = MarketStructureModel::new(Config {
            stale_after_ms: 2_000_000,
            ..Config::default()
        });
        let bars_required = 21;
        for index in 0..bars_required {
            let open_time_ms = index * 60_000;
            let close_time_ms = open_time_ms + 59_999;
            engine.structure_model.update(Candle {
                open_time_ms,
                close_time_ms,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 0.0,
                signed_flow: None,
                closed: true,
            });
            engine.structure_last_completed_at = Some(close_time_ms);
        }

        let (_, continuations) = engine.structure_projection((bars_required - 1) * 60_000 + 59_999);
        let squeeze = continuations
            .iter()
            .find(|assessment| assessment.detector_id == "CONT-SQUEEZE:v1")
            .unwrap();
        assert_eq!(squeeze.result, "unavailable");
        assert_eq!(squeeze.availability, "missing_required_data");
    }

    #[test]
    fn late_previous_bucket_resets_patterns_until_sixteen_clean_closed_bars() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 1.0, true, Some("m0-a"));
        engine.on_trade(60_000, 10.0, 1.0, true, Some("m1-a"));
        engine.on_trade(30_000, 9.0, 1.0, false, Some("late-m0"));
        assert_eq!(engine.structure_reset_generation, 1);
        engine.on_trade(120_000, 10.0, 1.0, true, Some("m2-a"));
        let (before_recovery, _) = engine.structure_projection(120_000);
        assert!(before_recovery.iter().all(|assessment| {
            assessment.result == "unavailable" && assessment.availability == "out_of_order"
        }));
        engine.on_trade(180_000, 10.0, 1.0, true, None);
        engine.on_trade(240_000, 10.0, 1.0, true, Some("m4-a"));
        assert_eq!(engine.structure_clean_bars_since_reset, 0);
        let (after_incomplete, _) = engine.structure_projection(240_000);
        assert!(
            after_incomplete
                .iter()
                .all(|assessment| assessment.result == "unavailable")
        );

        for minute in 5..=19 {
            let trade_id = format!("m{minute}-a");
            engine.on_trade(minute * 60_000, 10.0, 1.0, true, Some(&trade_id));
        }
        assert_eq!(engine.structure_clean_bars_since_reset, 15);
        let (still_recovering, _) = engine.structure_projection(19 * 60_000);
        assert!(
            still_recovering
                .iter()
                .all(|assessment| assessment.result == "unavailable")
        );
        let final_trade_id = "m20-a";
        engine.on_trade(20 * 60_000, 10.0, 1.0, true, Some(final_trade_id));
        assert_eq!(engine.structure_clean_bars_since_reset, 16);
        let (after_recovery, _) = engine.structure_projection(20 * 60_000);
        // The source stream has recovered; REV-123 can still be individually
        // warming up because these flat candles have not supplied three pivots.
        let unexpected_unavailable = after_recovery
            .iter()
            .filter_map(|assessment| {
                if assessment.result != "unavailable" {
                    return None;
                }
                let expected_warming_detector = matches!(
                    assessment.detector_id.as_str(),
                    "REV-123:v1"
                        | "REV-3DRIVE:v1"
                        | "REV-QM:v1"
                        | "CLASS-ASCENDING-TRIANGLE:v1"
                        | "CLASS-DESCENDING-TRIANGLE:v1"
                        | "CLASS-SYMMETRIC-TRIANGLE:v1"
                        | "CLASS-DOUBLE:v1"
                        | "CLASS-HS:v1"
                        | "CLASS-TRIPLE:v1"
                        | "CLASS-CHANNEL:v1"
                        | "CLASS-RECTANGLE:v1"
                        | "CLASS-RISING-WEDGE:v1"
                        | "CLASS-FALLING-WEDGE:v1"
                        | "HARM-ABCD:v1"
                );
                let expected_harmonic_missing_data = assessment.detector_id == "HARM-ABCD:v1"
                    && assessment.availability == "missing_required_data";
                (!(expected_warming_detector && assessment.availability == "warming_up")
                    && !expected_harmonic_missing_data)
                    .then_some((
                        assessment.detector_id.as_str(),
                        assessment.result.as_str(),
                        assessment.availability.as_str(),
                    ))
            })
            .collect::<Vec<_>>();
        assert!(
            unexpected_unavailable.is_empty(),
            "unexpected unavailable structure assessments after recovery: {unexpected_unavailable:?}"
        );
        let harmonic = after_recovery
            .iter()
            .find(|assessment| assessment.detector_id == "HARM-ABCD:v1")
            .expect("HARM-ABCD remains represented during recovery");
        assert_eq!(harmonic.result, "unavailable");
        assert_eq!(
            harmonic.availability, "missing_required_data",
            "recovery must not invent confirmed alternating pivots for HARM-ABCD"
        );
        for detector in [
            "CLASS-ASCENDING-TRIANGLE:v1",
            "CLASS-DESCENDING-TRIANGLE:v1",
            "CLASS-SYMMETRIC-TRIANGLE:v1",
        ] {
            let assessment = after_recovery
                .iter()
                .find(|assessment| assessment.detector_id == detector)
                .expect("all three triangle detectors remain represented during recovery");
            assert_eq!(assessment.result, "unavailable");
            assert_eq!(assessment.availability, "warming_up");
            assert!(assessment.geometry.is_none());
            assert!(assessment.pattern_geometry.is_none());
        }
        for detector in ["CLASS-RISING-WEDGE:v1", "CLASS-FALLING-WEDGE:v1"] {
            let assessment = after_recovery
                .iter()
                .find(|assessment| assessment.detector_id == detector)
                .expect("both wedge detectors remain represented during recovery");
            assert_eq!(assessment.result, "unavailable");
            assert_eq!(assessment.availability, "warming_up");
            assert!(assessment.geometry.is_none());
            assert!(assessment.pattern_geometry.is_none());
        }
        assert_eq!(after_recovery[0].restart_generation, 2);
    }

    #[test]
    fn rejected_structure_candle_invalidates_checkpoint_cursor_until_next_valid_candle() {
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            "BTC-USDT",
            Some(sfp_checkpoint(sfp_identity(
                "op1-0123456789abcdef0123456789abcdef",
                90_000,
            ))),
        );
        engine
            .structure_model
            .update(crate::market_structure::Candle {
                open_time_ms: 60_000,
                close_time_ms: 119_999,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 1.0,
                signed_flow: None,
                closed: true,
            });
        let prior_reset_generation = engine.structure_reset_generation;

        // Closing minute zero is rejected as older than the model tail. It
        // must not expose the restored cursor or preserve stale detector IDs.
        engine.ingest_structure_trade(1_000, 100.0, 1.0, true, Some("m0"));
        engine.ingest_structure_trade(60_000, 101.0, 1.0, true, Some("m1"));
        assert_eq!(engine.structure_closed_bar_cursor, None);
        assert_eq!(engine.structure_closed_bar_epoch, None);
        assert_eq!(engine.structure_checkpoint_candle, None);
        assert_eq!(
            engine.structure_reset_generation,
            prior_reset_generation + 1
        );
        assert_eq!(
            engine.structure_input_availability,
            Some(crate::market_structure::Availability::OutOfOrder)
        );
        assert!(engine.structure_occurrence_identities.is_empty());

        // The next closed candle can begin a new checkpoint generation at
        // one; it cannot inherit the old cursor.
        engine.ingest_structure_trade(120_000, 102.0, 1.0, true, Some("m2"));
        assert_eq!(engine.structure_closed_bar_cursor, Some(1));
        assert_eq!(engine.structure_closed_bar_epoch, Some(1));
        assert_eq!(
            engine
                .structure_checkpoint_candle
                .map(|candle| candle.close_time_ms),
            Some(119_999)
        );
        assert_eq!(
            engine.structure_input_availability,
            Some(crate::market_structure::Availability::OutOfOrder),
            "source identities remain unavailable until the clean recovery window"
        );
        engine.ingest_structure_trade(180_000, 103.0, 1.0, true, Some("m3"));
        assert_eq!(engine.structure_closed_bar_cursor, Some(2));
        assert_eq!(engine.structure_closed_bar_epoch, Some(2));

        let checkpoint = engine.structure_identity_checkpoint("BTC-USDT");
        assert_eq!(
            (checkpoint.closed_bar_epoch, checkpoint.closed_bar_cursor),
            (Some(2), Some(2))
        );
        assert!(checkpoint.occurrences.is_empty());
        let mut restarted = SignalEngine::default();
        restarted.restore_structure_identity_checkpoint("BTC-USDT", Some(checkpoint));
        assert_eq!(
            (
                restarted.structure_closed_bar_epoch,
                restarted.structure_closed_bar_cursor
            ),
            (Some(2), Some(2))
        );
    }

    #[test]
    fn retained_checkpoint_head_reseeds_cursor_one_and_waits_sixteen_clean_bars() {
        let symbol = "BTC-USDT";
        let mut engine = SignalEngine::default();
        engine.restore_structure_identity_checkpoint(
            symbol,
            Some(StructureIdentityCheckpoint {
                version: 1,
                symbol: symbol.to_owned(),
                watermark: 7,
                closed_bar_epoch: Some(20),
                closed_bar_cursor: Some(20),
                occurrences: Vec::new(),
            }),
        );
        let source = SourceRecordIdentity::new(

                "feed.okx.trade",

                "reseed-epoch",

                "reseed-head",

            );
        let head = StructureClosedCandleCheckpoint {
            symbol: symbol.to_owned(),
            closed_bar_epoch: 20,
            closed_bar_cursor: 20,
            candle: crate::market_structure::Candle {
                open_time_ms: 0,
                close_time_ms: 59_999,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                volume: 1.0,
                signed_flow: Some(1.0),
                closed: true,
            },
            source_lineage_complete: true,
            source_records: vec![source.clone()],
        };

        assert!(engine.reseed_structure_checkpoint_from_candle(&head));
        assert_eq!(engine.structure_closed_bar_epoch, Some(1));
        assert_eq!(engine.structure_closed_bar_cursor, Some(1));
        assert_eq!(engine.structure_reset_generation, 1);
        assert_eq!(engine.structure_identity_watermark, 7);
        assert!(engine.structure_occurrence_identities.is_empty());
        assert_eq!(
            engine.structure_input_availability,
            Some(crate::market_structure::Availability::OutOfOrder)
        );
        let reseeded = engine
            .take_structure_closed_candle_checkpoint(symbol)
            .expect("the exact retained head is reseeded at cursor one");
        assert_eq!(
            (reseeded.closed_bar_epoch, reseeded.closed_bar_cursor),
            (1, 1)
        );
        assert_eq!(reseeded.candle, head.candle);
        assert_eq!(reseeded.source_records, vec![source]);

        for minute in 1..=16_u64 {
            let trade_id = format!("clean-{minute}-a");
            engine.ingest_structure_trade(
                minute * 60_000 + 1_000,
                100.0 + minute as f64 * 0.01,
                1.0,
                true,
                Some(&trade_id),
            );
            let next_trade_id = format!("clean-{minute}-b");
            engine.ingest_structure_trade(
                (minute + 1) * 60_000 + 1_000,
                100.0 + minute as f64 * 0.02,
                1.0,
                true,
                Some(&next_trade_id),
            );
        }
        assert_eq!(engine.structure_clean_bars_since_reset, 16);
        assert_eq!(engine.structure_input_availability, None);
    }

    #[test]
    fn structure_model_surfaces_large_missing_trade_candle_gaps() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 1.0, true, Some("a"));
        engine.on_trade(300_000, 11.0, 1.0, false, Some("b"));
        engine.on_trade(420_000, 12.0, 1.0, true, Some("c"));
        assert_eq!(
            engine.structure_model.status().availability,
            crate::market_structure::Availability::Gap
        );
        assert_eq!(engine.structure_model.status().gap_count, 1);
        let (reversals, _) = engine.structure_projection(420_000);
        assert!(reversals.iter().all(|assessment| assessment.gap_count == 1));
    }

    #[test]
    fn structure_trade_id_cap_withholds_whole_bar_volume_and_flow() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, Some("seed"));
        engine.structure_trade_ids.clear();
        for index in 0..65_536 {
            engine
                .structure_trade_ids
                .insert(format!("retained-{index}"));
        }
        engine.on_trade(2_000, 12.0, 100.0, false, Some("over-cap"));
        let developing = engine.structure_current_bar.as_ref().unwrap();
        assert_eq!(developing.high, 12.0, "price geometry remains available");
        assert!(!developing.volume_complete);
        assert_eq!(
            developing.volume, 2.0,
            "overflow trade volume is not accumulated"
        );

        engine.on_trade(60_000, 11.0, 1.0, true, Some("next-minute"));
        assert_eq!(engine.structure_last_volume_complete, Some(false));
        let (reversals, _) = engine.structure_projection(60_000);
        assert!(
            reversals
                .iter()
                .all(|assessment| assessment.volume_status == "unknown")
        );
    }

    #[test]
    fn structure_trade_without_stable_id_marks_closed_bar_volume_unknown() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, None);
        engine.on_trade(60_000, 11.0, 1.0, true, Some("next-minute"));
        assert_eq!(engine.structure_last_volume_complete, Some(false));
        let (reversals, _) = engine.structure_projection(60_000);
        assert!(
            reversals
                .iter()
                .all(|assessment| assessment.volume_status == "unknown")
        );
    }

    fn feed_bar(engine: &mut SignalEngine, minute: u64, ohlc: (f64, f64, f64, f64)) {
        let start = minute * 60_000;
        for (offset, price) in [
            (1, ohlc.0),
            (10_000, ohlc.1),
            (20_000, ohlc.2),
            (50_000, ohlc.3),
        ] {
            engine.on_price(start + offset, price, 0.0);
        }
    }

    fn seeded_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..20 {
            feed_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0));
        }
        engine
    }

    fn feed_volume_bar(
        engine: &mut SignalEngine,
        minute: u64,
        ohlc: (f64, f64, f64, f64),
        taker_buy: f64,
        taker_sell: f64,
    ) {
        feed_bar(engine, minute, ohlc);
        if taker_buy > 0.0 {
            engine.on_trade(
                minute * 60_000 + 51_000,
                ohlc.3,
                taker_buy,
                true,
                Some(&format!("buy-{minute}")),
            );
        }
        if taker_sell > 0.0 {
            engine.on_trade(
                minute * 60_000 + 52_000,
                ohlc.3,
                taker_sell,
                false,
                Some(&format!("sell-{minute}")),
            );
        }
    }

    fn seeded_compression_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..20 {
            feed_volume_bar(
                &mut engine,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        engine
    }

    fn seeded_impulse_engine() -> SignalEngine {
        let mut engine = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut engine, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..19 {
            feed_volume_bar(
                &mut engine,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut engine, 19, (100.0, 104.0, 99.75, 103.5), 150.0, 50.0);
        engine
    }

    #[test]
    fn event_time_bars_are_causal_gap_aware_and_idempotent_for_identified_trades() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, Some("t1"));
        engine.on_trade(2_000, 12.0, 1.0, false, Some("t2"));
        // An earlier event inside the developing bar contributes to extrema
        // and volume without regressing the close.
        engine.on_trade(1_500, 9.0, 3.0, true, Some("t3"));
        engine.on_trade(2_000, 13.0, 1.0, false, Some("t2"));

        let developing = engine.live_bars();
        assert_eq!(developing.len(), 1);
        assert!(!developing[0].closed);
        assert_eq!(
            (
                developing[0].open,
                developing[0].high,
                developing[0].low,
                developing[0].close
            ),
            (10.0, 12.0, 9.0, 12.0)
        );
        assert_eq!(developing[0].base_volume, 6.0);
        assert_eq!(developing[0].quote_volume, 59.0);
        assert_eq!(developing[0].taker_buy_volume, 5.0);
        assert_eq!(developing[0].taker_sell_volume, 1.0);
        assert!(developing[0].volume_idempotent);
        assert!(developing[0].trade_volume_observed);

        engine.on_price(60_000, 11.0, 0.0);
        engine.on_price(180_000, 13.0, 0.0);
        let bars = engine.live_bars();
        assert!(bars[0].closed);
        assert_eq!(bars[1].gap_before_bars, 0);
        assert_eq!(bars[2].gap_before_bars, 1);
        assert!(!bars[2].closed);

        // A late event from a closed bar cannot rewrite its final OHLCV.
        engine.on_trade(30_000, 1.0, 100.0, true, Some("late"));
        assert_eq!(engine.live_bars(), bars);
    }

    #[test]
    fn unidentified_trade_volume_is_explicitly_non_idempotent_and_restart_starts_empty() {
        let mut engine = SignalEngine::default();
        engine.on_trade(1_000, 10.0, 2.0, true, None);
        assert!(!engine.live_bars()[0].volume_idempotent);
        assert!(engine.live_bars()[0].trade_volume_observed);
        assert!(SignalEngine::default().live_bars().is_empty());
    }

    #[test]
    fn live_bar_history_is_bounded() {
        let mut engine = SignalEngine::default();
        let minute_retention = super::LIVE_BAR_INTERVALS[2].2;
        for minute in 0..(minute_retention as u64 + 2) {
            engine.on_price(minute * 60_000, 100.0 + minute as f64, 0.0);
        }
        let bars = engine.live_bars();
        assert_eq!(bars.len(), minute_retention);
        assert_eq!(bars[0].start_timestamp_ms, 2 * 60_000);
    }

    #[test]
    fn shorter_live_bar_intervals_preserve_deduplication_gaps_and_unknown_state() {
        let mut engine = SignalEngine::default();
        assert_eq!(engine.live_bars_for_interval(4), None);
        assert_eq!(engine.live_bars_for_interval(5), Some(Vec::new()));
        assert_eq!(engine.live_bars_for_interval(15), Some(Vec::new()));

        engine.on_price(1_000, 10.0, 0.0);
        engine.on_trade(1_000, 10.0, 2.0, true, Some("shared-id"));
        engine.on_trade(1_000, 12.0, 3.0, true, Some("shared-id"));
        engine.on_price(4_999, 11.0, 0.0);
        engine.on_price(5_000, 10.5, 0.0);
        let five_second = engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second.len(), 2);
        assert_eq!(five_second[0].start_timestamp_ms, 0);
        assert!(five_second[0].closed);
        assert_eq!(five_second[0].open, 10.0);
        assert_eq!(five_second[0].high, 11.0);
        assert_eq!(five_second[0].close, 11.0);
        assert_eq!(five_second[0].base_volume, 2.0);
        assert_eq!(engine.live_bars_for_interval(15).unwrap().len(), 1);
        assert_eq!(engine.live_bars().len(), 1);

        engine.on_price(15_000, 10.75, 0.0);
        let five_second = engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second[2].start_timestamp_ms, 15_000);
        assert_eq!(five_second[2].gap_before_bars, 1);
        let fifteen_second = engine.live_bars_for_interval(15).unwrap();
        assert_eq!(fifteen_second[1].start_timestamp_ms, 15_000);
        assert_eq!(fifteen_second[1].gap_before_bars, 0);

        engine.on_trade(7_000, 99.0, 50.0, true, Some("late-closed-bar"));
        assert_eq!(engine.live_bars_for_interval(5).unwrap(), five_second);
    }

    #[test]
    fn five_and_fifteen_second_bar_histories_use_independent_memory_caps() {
        let mut five_second_engine = SignalEngine::default();
        for index in 0..722_u64 {
            five_second_engine.on_price(index * 5_000, 100.0 + index as f64, 0.0);
        }
        let five_second = five_second_engine.live_bars_for_interval(5).unwrap();
        assert_eq!(five_second.len(), 720);
        assert_eq!(five_second[0].start_timestamp_ms, 10_000);

        let mut fifteen_second_engine = SignalEngine::default();
        for index in 0..482_u64 {
            fifteen_second_engine.on_price(index * 15_000, 100.0 + index as f64, 0.0);
        }
        let fifteen_second = fifteen_second_engine.live_bars_for_interval(15).unwrap();
        assert_eq!(fifteen_second.len(), 480);
        assert_eq!(fifteen_second[0].start_timestamp_ms, 30_000);
    }

    #[test]
    fn longer_live_bar_intervals_preserve_boundaries_gaps_and_daily_memory_caps() {
        for (interval_seconds, retention) in [(300_u16, 288_usize), (900, 96), (3_600, 24)] {
            let interval_ms = u64::from(interval_seconds) * 1_000;
            let mut engine = SignalEngine::default();
            engine.on_price(1_000, 100.0, 0.0);
            engine.on_price(interval_ms - 1, 101.0, 0.0);
            engine.on_price(interval_ms, 102.0, 0.0);
            let bars = engine.live_bars_for_interval(interval_seconds).unwrap();
            assert!(bars[0].closed);
            assert_eq!(bars[0].open, 100.0);
            assert_eq!(bars[0].high, 101.0);
            assert_eq!(bars[0].close, 101.0);

            engine.on_price(interval_ms * 3, 103.0, 0.0);
            let bars = engine.live_bars_for_interval(interval_seconds).unwrap();
            assert_eq!(bars.last().unwrap().gap_before_bars, 1);

            let mut bounded = SignalEngine::default();
            for index in 0..(retention as u64 + 2) {
                bounded.on_price(index * interval_ms, 100.0 + index as f64, 0.0);
            }
            let bars = bounded.live_bars_for_interval(interval_seconds).unwrap();
            assert_eq!(bars.len(), retention);
            assert_eq!(bars[0].start_timestamp_ms, 2 * interval_ms);
        }
    }

    #[test]
    fn trade_identity_overflow_stops_volume_from_appearing_idempotent() {
        let mut engine = SignalEngine::default();
        for index in 0..=(super::LIVE_BAR_TRADE_ID_LIMIT as u64) {
            engine.on_trade(
                1_000 + index,
                100.0,
                1.0,
                true,
                Some(&format!("trade-{index}")),
            );
        }
        let bar = &engine.live_bars()[0];
        assert!(!bar.volume_idempotent);
        assert_eq!(bar.base_volume, super::LIVE_BAR_TRADE_ID_LIMIT as f64);
    }

    #[test]
    fn producer_lineage_is_exact_bounded_and_survives_closed_candle_checkpoint_replay() {
        let source = |record_id: String| SourceRecordIdentity::new(

                "feed-x",

                "session-7",

                record_id,

            );
        let mut engine = SignalEngine::default();
        for index in 0..=LIVE_BAR_SOURCE_RECORD_LIMIT {
            let lineage = source(format!("trade-{index}"));
            engine.on_trade_with_source_record(
                1_000 + index as u64,
                100.0 + index as f64 * 0.001,
                1.0,
                true,
                Some(&format!("trade-{index}")),
                Some(&lineage),
            );
        }
        let bar = &engine.live_bars()[0];
        assert_eq!(bar.source_records.len(), LIVE_BAR_SOURCE_RECORD_LIMIT);
        assert!(!bar.source_lineage_complete);

        let mut replay = SignalEngine::default();
        replay.restore_structure_identity_checkpoint("BTC-USDT", None);
        for (timestamp, record_id) in [(1_000, "r1"), (2_000, "r2"), (60_001, "r3")] {
            let lineage = source(record_id.to_owned());
            replay.on_trade_with_source_record(
                timestamp,
                100.0,
                1.0,
                true,
                Some(record_id),
                Some(&lineage),
            );
        }
        let checkpoint = replay
            .take_structure_closed_candle_checkpoint("BTC-USDT")
            .expect("completed producer-attributed candle checkpoint");
        assert!(checkpoint.source_lineage_complete);
        assert_eq!(
            checkpoint
                .source_records
                .iter()
                .map(|record| record.record_id.as_ref())
                .collect::<Vec<_>>(),
            vec!["r1", "r2"]
        );
        let encoded = serde_json::to_vec(&checkpoint).unwrap();
        let restored: super::StructureClosedCandleCheckpoint =
            serde_json::from_slice(&encoded).unwrap();
        assert_eq!(checkpoint, restored);
        assert_eq!(
            restored.source_records,
            vec![source("r1".into()), source("r2".into())]
        );

        let mut legacy = SignalEngine::default();
        legacy.restore_structure_identity_checkpoint("BTC-USDT", None);
        legacy.on_trade(1_000, 100.0, 1.0, true, Some("legacy-trade"));
        legacy.on_trade(60_001, 100.0, 1.0, true, Some("next-trade"));
        let legacy_checkpoint = legacy
            .take_structure_closed_candle_checkpoint("BTC-USDT")
            .unwrap();
        assert!(!legacy_checkpoint.source_lineage_complete);
        assert!(legacy_checkpoint.source_records.is_empty());
    }

    #[test]
    fn sweep_reclaim_detector_accepts_mirrored_exact_boundaries_and_stable_identity() {
        let mut long_engine = seeded_engine();
        feed_bar(&mut long_engine, 20, (100.0, 100.2, 98.8, 99.64));
        let long = long_engine
            .sweep_reclaim_candidate("BTC-USDT")
            .expect("exact long boundary is accepted");
        assert_eq!(long.direction, "long");
        assert!((long.penetration_atr - 0.10).abs() < 1e-9);
        assert!((long.rejection_wick_fraction - 0.60).abs() < 1e-9);
        long_engine.on_price(20 * 60_000 + 55_000, 99.7, 0.0);
        assert_eq!(
            long_engine
                .sweep_reclaim_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );
        long_engine.on_price(10 * 60_000 + 55_000, 90.0, 0.0);
        assert_eq!(
            long_engine
                .sweep_reclaim_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );

        let mut short_engine = seeded_engine();
        feed_bar(&mut short_engine, 20, (100.0, 101.2, 99.8, 100.36));
        let short = short_engine
            .sweep_reclaim_candidate("BTC-USDT")
            .expect("exact short boundary is accepted");
        assert_eq!(short.direction, "short");
        assert!((short.penetration_atr - 0.10).abs() < 1e-9);
        assert!((short.rejection_wick_fraction - 0.60).abs() < 1e-9);
    }

    #[test]
    fn research_candidate_contract_publishes_all_detector_types_with_unknown_lineage() {
        let mut sweep = seeded_engine();
        feed_bar(&mut sweep, 20, (100.0, 100.2, 98.8, 99.64));
        let sweep_candidates = sweep.research_setup_candidates("BTC-USDT");
        assert_eq!(sweep_candidates.len(), 1);
        assert_eq!(sweep_candidates[0].setup_type, "sweep_reclaim");
        assert_eq!(sweep_candidates[0].direction, "long");
        assert_eq!(sweep_candidates[0].interval_seconds, 60);
        assert_eq!(sweep_candidates[0].decision_bar_timestamp_ms, 20 * 60_000);
        assert_eq!(sweep_candidates[0].source_coverage, "unknown_incomplete");
        assert_eq!(sweep_candidates[0].source_record_ids, None);
        assert!(matches!(
            &sweep_candidates[0].details,
            ResearchSetupDetails::SweepReclaim(_)
        ));

        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut compression = seeded_compression_engine();
        feed_volume_bar(
            &mut compression,
            20,
            (100.0, 100.0 + 1.5 * atr, 100.0, 101.5),
            130.0,
            70.0,
        );
        let compression_candidates = compression.research_setup_candidates("BTC-USDT");
        assert_eq!(compression_candidates.len(), 1);
        assert_eq!(compression_candidates[0].setup_type, "compression_breakout");
        assert!(matches!(
            &compression_candidates[0].details,
            ResearchSetupDetails::CompressionBreakout(_)
        ));

        let mut impulse = seeded_impulse_engine();
        feed_volume_bar(&mut impulse, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let impulse_candidates = impulse.research_setup_candidates("BTC-USDT");
        assert_eq!(impulse_candidates.len(), 1);
        assert_eq!(impulse_candidates[0].setup_type, "impulse_pullback");
        assert!(matches!(
            &impulse_candidates[0].details,
            ResearchSetupDetails::ImpulsePullback(_)
        ));

        // The existing research feature row carries the bounded contract; no
        // empty candidate payload is serialized when no setup is detected.
        let empty =
            SignalEngine::default().research_features("BTC-USDT", 0, (None, None), (None, None));
        assert!(empty.setup_candidates.is_empty());
        assert!(
            serde_json::to_value(empty)
                .unwrap()
                .get("setup_candidates")
                .is_none()
        );
        let published =
            sweep.research_features("BTC-USDT", 20 * 60_000 + 55_000, (None, None), (None, None));
        assert_eq!(published.setup_candidates.len(), 1);
        assert_eq!(
            published.setup_candidates[0].setup_id,
            sweep_candidates[0].setup_id
        );
    }

    #[test]
    fn sweep_reclaim_fails_closed_without_reclaim_or_rejection_wick() {
        let mut no_reclaim = seeded_engine();
        feed_bar(&mut no_reclaim, 20, (100.0, 100.2, 98.7, 98.9));
        assert!(no_reclaim.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut no_wick = seeded_engine();
        feed_bar(&mut no_wick, 20, (100.0, 100.5, 98.5, 99.2));
        assert!(no_wick.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut two_sided = seeded_engine();
        feed_bar(&mut two_sided, 20, (100.0, 101.5, 98.5, 100.0));
        assert!(two_sided.sweep_reclaim_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn sweep_reclaim_requires_warmup_and_contiguous_event_time_bars() {
        let mut short_history = SignalEngine::default();
        for minute in 0..19 {
            feed_bar(&mut short_history, minute, (100.0, 101.0, 99.0, 100.0));
        }
        feed_bar(&mut short_history, 19, (100.0, 100.2, 98.8, 99.64));
        assert!(short_history.sweep_reclaim_candidate("BTC-USDT").is_none());

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0));
        }
        for minute in 12..=21 {
            if minute == 21 {
                feed_bar(&mut gapped, minute, (100.0, 100.2, 98.8, 99.64));
            } else {
                feed_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0));
            }
        }
        assert!(gapped.sweep_reclaim_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn compression_breakout_accepts_mirrored_threshold_boundaries_and_stable_identity() {
        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut long_engine = seeded_compression_engine();
        feed_volume_bar(
            &mut long_engine,
            20,
            (100.0, 100.0 + 1.5 * atr, 100.0, 101.5),
            130.0,
            70.0,
        );
        let long = long_engine
            .compression_breakout_candidate("BTC-USDT")
            .expect("long boundary candidate");
        assert_eq!(long.direction, "long");
        assert_eq!(long.stage, "close");
        assert!((long.expansion_atr - 1.5).abs() < 1e-9);
        assert!((long.volume_ratio - 2.0).abs() < 1e-9);
        assert!((long.signed_flow - 0.30).abs() < 1e-9);
        long_engine.on_price(20 * 60_000 + 55_000, 101.6, 0.0);
        assert_eq!(
            long_engine
                .compression_breakout_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            long.setup_id
        );

        let mut short_engine = seeded_compression_engine();
        feed_volume_bar(
            &mut short_engine,
            20,
            (100.0, 100.0, 100.0 - 1.5 * atr, 98.5),
            70.0,
            130.0,
        );
        let short = short_engine
            .compression_breakout_candidate("BTC-USDT")
            .expect("short boundary candidate");
        assert_eq!(short.direction, "short");
        assert_eq!(short.stage, "close");
        assert!((short.expansion_atr - 1.5).abs() < 1e-9);
        assert!((short.volume_ratio - 2.0).abs() < 1e-9);
        assert!((short.signed_flow + 0.30).abs() < 1e-9);
    }

    #[test]
    fn compression_breakout_distinguishes_breach_and_rejects_weak_variants() {
        let atr = (9.0 * 2.0 + 5.0 * 0.5) / 14.0;
        let mut breach = seeded_compression_engine();
        feed_volume_bar(
            &mut breach,
            20,
            (100.0, 100.0 + 2.0 * atr, 100.0, 100.8),
            130.0,
            70.0,
        );
        assert_eq!(
            breach
                .compression_breakout_candidate("BTC-USDT")
                .unwrap()
                .stage,
            "breach"
        );

        let mut no_compression = SignalEngine::default();
        for minute in 0..20 {
            feed_volume_bar(
                &mut no_compression,
                minute,
                (100.0, 101.0, 99.0, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(
            &mut no_compression,
            20,
            (100.0, 103.0, 99.5, 102.0),
            200.0,
            0.0,
        );
        assert!(
            no_compression
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut low_volume = seeded_compression_engine();
        feed_volume_bar(&mut low_volume, 20, (100.0, 103.0, 99.5, 102.0), 100.0, 0.0);
        assert!(
            low_volume
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut weak_flow = seeded_compression_engine();
        feed_volume_bar(&mut weak_flow, 20, (100.0, 103.0, 99.5, 102.0), 120.0, 80.0);
        assert!(
            weak_flow
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );
    }

    #[test]
    fn compression_breakout_withholds_missing_volume_and_gapped_history() {
        let mut missing_volume = seeded_engine();
        feed_bar(&mut missing_volume, 20, (100.0, 103.0, 99.5, 102.0));
        assert!(
            missing_volume
                .compression_breakout_candidate("BTC-USDT")
                .is_none()
        );

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 12..=21 {
            feed_volume_bar(
                &mut gapped,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut gapped, 22, (100.0, 103.0, 99.5, 102.0), 200.0, 0.0);
        assert!(gapped.compression_breakout_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn impulse_pullback_detects_mirrored_impulses_and_inclusive_retracement_bounds() {
        let mut long = seeded_impulse_engine();
        feed_volume_bar(&mut long, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let observed = long.live_bars();
        assert_eq!(observed.len(), 21);
        assert!(observed.iter().all(|bar| bar.gap_before_bars == 0));
        assert!(
            observed[..20]
                .iter()
                .all(|bar| bar.closed && bar.trade_volume_observed && bar.volume_idempotent)
        );
        assert!(!observed[20].closed && observed[20].trade_volume_observed);
        let candidate = long
            .impulse_pullback_candidate("BTC-USDT")
            .expect("long pullback candidate");
        assert_eq!(candidate.direction, "long");
        assert_eq!(candidate.stage, "pullback");
        assert!(candidate.impulse_atr >= 2.0);
        assert!((candidate.retracement_fraction - (104.0 - 102.7) / 4.25).abs() < 1e-9);
        let setup_id = candidate.setup_id.clone();
        long.on_price(20 * 60_000 + 55_000, 102.6, 0.0);
        assert_eq!(
            long.impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            setup_id
        );

        for fraction in [0.20, 0.50] {
            let mut boundary = seeded_impulse_engine();
            let close = 104.0 - 4.25 * fraction;
            feed_volume_bar(
                &mut boundary,
                20,
                (close + 0.1, close + 0.2, close - 0.2, close),
                130.0,
                70.0,
            );
            let boundary_candidate = boundary
                .impulse_pullback_candidate("BTC-USDT")
                .expect("inclusive retracement boundary");
            assert!((boundary_candidate.retracement_fraction - fraction).abs() < 1e-9);
        }

        let mut short = SignalEngine::default();
        for minute in 0..15 {
            feed_volume_bar(&mut short, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 15..19 {
            feed_volume_bar(
                &mut short,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut short, 19, (100.0, 100.25, 96.0, 96.5), 50.0, 150.0);
        feed_volume_bar(&mut short, 20, (96.5, 97.5, 96.4, 97.3), 70.0, 130.0);
        assert_eq!(
            short
                .impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .direction,
            "short"
        );
    }

    #[test]
    fn impulse_pullback_rejects_weak_flow_unproved_order_and_no_impulse() {
        let mut weak_flow = seeded_impulse_engine();
        feed_volume_bar(
            &mut weak_flow,
            20,
            (103.5, 103.6, 102.5, 102.7),
            120.0,
            80.0,
        );
        assert!(weak_flow.impulse_pullback_candidate("BTC-USDT").is_none());

        let mut unproved_order = seeded_impulse_engine();
        feed_volume_bar(
            &mut unproved_order,
            20,
            (103.5, 104.1, 102.5, 102.7),
            130.0,
            70.0,
        );
        assert!(
            unproved_order
                .impulse_pullback_candidate("BTC-USDT")
                .is_none()
        );

        let mut no_impulse = seeded_compression_engine();
        feed_volume_bar(
            &mut no_impulse,
            20,
            (100.0, 100.2, 99.8, 100.0),
            130.0,
            70.0,
        );
        assert!(no_impulse.impulse_pullback_candidate("BTC-USDT").is_none());
    }

    #[test]
    fn impulse_pullback_withholds_missing_identity_gaps_and_late_history() {
        let mut missing_identity = seeded_impulse_engine();
        feed_bar(&mut missing_identity, 20, (103.5, 103.6, 102.5, 102.7));
        assert!(
            missing_identity
                .impulse_pullback_candidate("BTC-USDT")
                .is_none()
        );

        let mut gapped = SignalEngine::default();
        for minute in 0..=10 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 12..16 {
            feed_volume_bar(&mut gapped, minute, (100.0, 101.0, 99.0, 100.0), 50.0, 50.0);
        }
        for minute in 16..20 {
            feed_volume_bar(
                &mut gapped,
                minute,
                (100.0, 100.25, 99.75, 100.0),
                50.0,
                50.0,
            );
        }
        feed_volume_bar(&mut gapped, 20, (100.0, 104.0, 99.75, 103.5), 150.0, 50.0);
        feed_volume_bar(&mut gapped, 21, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        assert!(gapped.impulse_pullback_candidate("BTC-USDT").is_none());

        let mut late = seeded_impulse_engine();
        feed_volume_bar(&mut late, 20, (103.5, 103.6, 102.5, 102.7), 130.0, 70.0);
        let setup_id = late
            .impulse_pullback_candidate("BTC-USDT")
            .unwrap()
            .setup_id;
        late.on_price(5 * 60_000 + 55_000, 90.0, 0.0);
        assert_eq!(
            late.impulse_pullback_candidate("BTC-USDT")
                .unwrap()
                .setup_id,
            setup_id
        );
    }
}
