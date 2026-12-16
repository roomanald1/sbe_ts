//! Stable research catalogue identifiers from Objective 2 of the v35.5 plan.
//!
//! This registry is deliberately separate from detector implementations. A
//! registered ID without an acquisition path must remain visible as untested
//! or explicitly unavailable; consumers must not silently omit it.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructureCatalogueEntry {
    pub id: &'static str,
    pub family: StructureCatalogueFamily,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureCatalogueFamily {
    Reversal,
    Continuation,
    Microstructure,
    Harmonic,
    Classical,
    Structural,
    Quantitative,
}

/// Whether this catalogue entry currently has a real producer/detector path.
/// This is implementation capability, not evidence coverage or profitability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureCatalogueCapability {
    Supported,
    Unsupported,
}

const SUPPORTED_STRUCTURE_CATALOGUE_IDS: &[&str] = &[
    "REV-2BAR",
    "REV-3BAR",
    "REV-PIN",
    "REV-OUTSIDE",
    "REV-TWEEZER",
    "REV-SFP",
    "REV-123",
    "REV-3DRIVE",
    "REV-QM",
    "CONT-IB",
    "CONT-FAKEY",
    "CONT-BP",
    "CONT-H1H2-L1L2",
    "CONT-NR4",
    "NR7",
    "CONT-SQUEEZE",
    "CLASS-CUP",
    "CLASS-DOUBLE",
    "CLASS-HS",
    "CLASS-TRIPLE",
    "CLASS-CHANNEL",
    "CLASS-RECTANGLE",
    "CLASS-ASCENDING-TRIANGLE",
    "CLASS-DESCENDING-TRIANGLE",
    "CLASS-SYMMETRIC-TRIANGLE",
    "CLASS-RISING-WEDGE",
    "CLASS-FALLING-WEDGE",
    "HARM-ABCD",
];

pub const STRUCTURE_CATALOGUE: &[StructureCatalogueEntry] = &[
    StructureCatalogueEntry {
        id: "REV-2BAR",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-3BAR",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-PIN",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-OUTSIDE",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-TWEEZER",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-3DRIVE",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-123",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-QM",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-SFP",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "REV-FA",
        family: StructureCatalogueFamily::Reversal,
    },
    StructureCatalogueEntry {
        id: "CONT-IB",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-NR4",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "NR7",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-FAKEY",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-BP",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-H1H2-L1L2",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-MICRO-DB",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-MICRO-CHANNEL",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-3BAR",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-SQUEEZE",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "CONT-STAIR",
        family: StructureCatalogueFamily::Continuation,
    },
    StructureCatalogueEntry {
        id: "MICRO-SWEEP",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-ABSORB",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-DELTA-DIV",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-REFILL",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-VACUUM",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-TRAP",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-FVG",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-OB",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "MICRO-VWAP-DEV",
        family: StructureCatalogueFamily::Microstructure,
    },
    StructureCatalogueEntry {
        id: "HARM-GARTLEY",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-BAT",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-BUTTERFLY",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-CRAB",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-DEEP-CRAB",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-CYPHER",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-ABCD",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-SHARK",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-5ZERO",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "HARM-3DRIVE",
        family: StructureCatalogueFamily::Harmonic,
    },
    StructureCatalogueEntry {
        id: "CLASS-CUP",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-DOUBLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-HS",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-TRIPLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-CHANNEL",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-RECTANGLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-ASCENDING-TRIANGLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-DESCENDING-TRIANGLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-SYMMETRIC-TRIANGLE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-RISING-WEDGE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "CLASS-FALLING-WEDGE",
        family: StructureCatalogueFamily::Classical,
    },
    StructureCatalogueEntry {
        id: "STRUCT-BREAKER",
        family: StructureCatalogueFamily::Structural,
    },
    StructureCatalogueEntry {
        id: "STRUCT-SPRING",
        family: StructureCatalogueFamily::Structural,
    },
    StructureCatalogueEntry {
        id: "UPTHRUST",
        family: StructureCatalogueFamily::Structural,
    },
    StructureCatalogueEntry {
        id: "STRUCT-TURTLE",
        family: StructureCatalogueFamily::Structural,
    },
    StructureCatalogueEntry {
        id: "QUANT-BBKC",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-ORB",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-DONCHIAN",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-DIV",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-CLIMAX",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-ZREV",
        family: StructureCatalogueFamily::Quantitative,
    },
    StructureCatalogueEntry {
        id: "QUANT-REGIME",
        family: StructureCatalogueFamily::Quantitative,
    },
];

/// Existing downstream Strategy surfaces for a catalogue entry. This is
/// intentionally independent of detector capability: a source-backed
/// pattern is not thereby an executable policy input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructureCatalogueConsumerDisposition {
    pub catalogue_id: &'static str,
    pub existing_consumers: &'static [&'static str],
    /// Required when no existing Strategy consumer is declared. This records
    /// a concrete non-consumption reason rather than silently omitting the ID.
    pub non_consumption_reason: Option<&'static str>,
}

/// One explicit downstream disposition for every registered Objective 2 ID.
/// Names refer only to existing, verified Strategy paths; absence of a path is
/// represented by a reason and never implies that the pattern is profitable
/// or suitable for a new strategy.
pub const STRUCTURE_CATALOGUE_CONSUMER_DISPOSITIONS: &[StructureCatalogueConsumerDisposition] = &[
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-2BAR",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-3BAR",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-PIN",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-OUTSIDE",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-TWEEZER",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-3DRIVE",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-123",
        existing_consumers: &["structure_entry_policy:REV-123"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-QM",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-SFP",
        existing_consumers: &[
            "live_order_book_sweep",
            "live_range_mean_reversion",
            "structure_entry_policy:REV-SFP",
        ],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "REV-FA",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-IB",
        existing_consumers: &["live_momentum"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-NR4",
        existing_consumers: &["live_momentum"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "NR7",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator maps NR7 independently; it remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-FAKEY",
        existing_consumers: &["live_momentum"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-BP",
        existing_consumers: &["live_momentum", "live_trade_flow_breakout"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-H1H2-L1L2",
        existing_consumers: &["live_momentum", "live_trade_flow_breakout"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-MICRO-DB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-MICRO-CHANNEL",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-3BAR",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-SQUEEZE",
        existing_consumers: &["live_momentum"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CONT-STAIR",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-SWEEP",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-ABSORB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-DELTA-DIV",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-REFILL",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-VACUUM",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-TRAP",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-FVG",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-OB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "MICRO-VWAP-DEV",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-GARTLEY",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-BAT",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-BUTTERFLY",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-CRAB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-DEEP-CRAB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-CYPHER",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-ABCD",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "HARM geometry is source-backed, but no learned policy consumer is supported and the pattern-boundary selector rejects it.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-SHARK",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-5ZERO",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "HARM-3DRIVE",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-CUP",
        existing_consumers: &["live_range_mean_reversion"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-DOUBLE",
        existing_consumers: &["live_range_mean_reversion"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-HS",
        existing_consumers: &["live_range_mean_reversion"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-TRIPLE",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "No existing Strategy evaluator or policy consumes this source pattern; acquisition remains research-only.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-CHANNEL",
        existing_consumers: &["live_momentum"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-RECTANGLE",
        existing_consumers: &["structure_boundary_policy:CLASS-RECTANGLE"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-ASCENDING-TRIANGLE",
        existing_consumers: &["live_momentum", "structure_boundary_policy"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-DESCENDING-TRIANGLE",
        existing_consumers: &["live_momentum", "structure_boundary_policy"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-SYMMETRIC-TRIANGLE",
        existing_consumers: &["live_momentum", "structure_boundary_policy"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-RISING-WEDGE",
        existing_consumers: &["live_momentum", "structure_boundary_policy"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "CLASS-FALLING-WEDGE",
        existing_consumers: &["live_momentum", "structure_boundary_policy"],
        non_consumption_reason: None,
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "STRUCT-BREAKER",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "STRUCT-SPRING",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "UPTHRUST",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "STRUCT-TURTLE",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-BBKC",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-ORB",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-DONCHIAN",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-DIV",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-CLIMAX",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-ZREV",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
    StructureCatalogueConsumerDisposition {
        catalogue_id: "QUANT-REGIME",
        existing_consumers: &[],
        non_consumption_reason: Some(
            "Detector is not implemented; no source-backed Strategy consumer is available.",
        ),
    },
];

pub fn structure_catalogue_consumer_disposition(
    id: &str,
) -> Option<&'static StructureCatalogueConsumerDisposition> {
    STRUCTURE_CATALOGUE_CONSUMER_DISPOSITIONS
        .iter()
        .find(|disposition| disposition.catalogue_id == id)
}

/// Contract status for one of the versioned Objective 2 catalogue fields.
/// `Supported` means the field is source-backed by the current production
/// contract; it does not mean a pattern is profitable or deployable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureCatalogueContractState {
    Supported,
    Unsupported,
    Unknown,
}

/// The twelve lifecycle/acquisition dimensions required by V35.5 §2. The
/// opportunity-cluster linkage dimension is the stable detection-record ID
/// requirement stated immediately after the plan's eleven semicolon-delimited
/// field groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StructureCatalogueLifecycleDimension {
    CausalDetectorVariantAndContext,
    ParameterGeometryAndTolerances,
    DevelopingConfirmedRulesAndTimestamps,
    EntryAndConfirmationAlternatives,
    StructuralInvalidation,
    StopAnchorsAndBuffers,
    TargetAlternatives,
    Expiry,
    SourceCompletenessAndTimeframes,
    ApplicableExistingStrategy,
    PairedScoutAndLearningArms,
    OpportunityClusterLinkage,
}

pub const STRUCTURE_CATALOGUE_LIFECYCLE_DIMENSIONS: [StructureCatalogueLifecycleDimension; 12] = [
    StructureCatalogueLifecycleDimension::CausalDetectorVariantAndContext,
    StructureCatalogueLifecycleDimension::ParameterGeometryAndTolerances,
    StructureCatalogueLifecycleDimension::DevelopingConfirmedRulesAndTimestamps,
    StructureCatalogueLifecycleDimension::EntryAndConfirmationAlternatives,
    StructureCatalogueLifecycleDimension::StructuralInvalidation,
    StructureCatalogueLifecycleDimension::StopAnchorsAndBuffers,
    StructureCatalogueLifecycleDimension::TargetAlternatives,
    StructureCatalogueLifecycleDimension::Expiry,
    StructureCatalogueLifecycleDimension::SourceCompletenessAndTimeframes,
    StructureCatalogueLifecycleDimension::ApplicableExistingStrategy,
    StructureCatalogueLifecycleDimension::PairedScoutAndLearningArms,
    StructureCatalogueLifecycleDimension::OpportunityClusterLinkage,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructureCatalogueLifecycleField {
    pub dimension: StructureCatalogueLifecycleDimension,
    pub state: StructureCatalogueContractState,
    /// Source-backed support declaration, explicit non-support reason, or
    /// explanation of why the field remains unknown. Never an empirical claim.
    pub evidence_or_reason: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureCatalogueLifecycleMetadata {
    pub catalogue_id: &'static str,
    pub schema_version: u16,
    /// Mirrors the static detector-capability registry only. It is distinct
    /// from runtime evidence coverage, consumer eligibility, and profitability.
    pub acquisition_state: StructureCatalogueContractState,
    /// Exact mapped detector/version and canonical variant, when declared by
    /// the existing source mapping. Missing values remain absent, not inferred.
    pub detector_version: Option<String>,
    pub variant_id: Option<String>,
    pub fields: [StructureCatalogueLifecycleField; 12],
}

/// Build the schema-v1 per-ID lifecycle/acquisition record from the existing
/// registry, detector mapping, and explicit Strategy consumer dispositions.
/// This records known support and known gaps without promoting observation-time
/// data into a complete static contract.
pub fn structure_catalogue_lifecycle_metadata(
    id: &str,
) -> Option<StructureCatalogueLifecycleMetadata> {
    let capability = structure_catalogue_capability(id)?;
    let consumer = structure_catalogue_consumer_disposition(id)?;
    let acquisition_state = match capability {
        StructureCatalogueCapability::Supported => StructureCatalogueContractState::Supported,
        StructureCatalogueCapability::Unsupported => StructureCatalogueContractState::Unsupported,
    };

    let detector_candidate = format!("{id}:v1");
    let detector_version = (structure_catalogue_id_for_detector(&detector_candidate) == Some(id))
        .then_some(detector_candidate);
    let variant_id = detector_version
        .as_deref()
        .and_then(structure_catalogue_variant_for_detector)
        .map(str::to_owned);

    let fields = STRUCTURE_CATALOGUE_LIFECYCLE_DIMENSIONS.map(|dimension| {
        use StructureCatalogueContractState::{Supported, Unknown, Unsupported};
        let (state, evidence_or_reason) = match dimension {
            StructureCatalogueLifecycleDimension::CausalDetectorVariantAndContext => {
                match acquisition_state {
                    Unsupported => (
                        Unsupported,
                        "No production detector/acquisition path is declared for this catalogue ID.",
                    ),
                    Supported => (
                        Unknown,
                        "A detector version is mapped, but required context is not declared as a complete per-ID lifecycle field; see the source detector mapping and observation records.",
                    ),
                    Unknown => unreachable!("registered IDs have a capability state"),
                }
            }
            StructureCatalogueLifecycleDimension::ApplicableExistingStrategy => {
                if !consumer.existing_consumers.is_empty() {
                    (
                        Supported,
                        "Existing Strategy consumers are explicitly named in STRUCTURE_CATALOGUE_CONSUMER_DISPOSITIONS.",
                    )
                } else {
                    (
                        Unsupported,
                        consumer.non_consumption_reason.unwrap_or(
                            "No existing Strategy consumer or non-consumption reason is declared.",
                        ),
                    )
                }
            }
            StructureCatalogueLifecycleDimension::OpportunityClusterLinkage => (
                Unsupported,
                "Insights currently mints per-detector occurrence IDs; no source-backed canonical link across detectors/timeframes is declared.",
            ),
            _ => (
                Unknown,
                "No complete versioned per-ID declaration exists for this field; runtime observations are not promoted into a catalogue contract.",
            ),
        };
        StructureCatalogueLifecycleField {
            dimension,
            state,
            evidence_or_reason,
        }
    });

    Some(StructureCatalogueLifecycleMetadata {
        catalogue_id: structure_catalogue_entry(id)?.id,
        schema_version: 1,
        acquisition_state,
        detector_version,
        variant_id,
        fields,
    })
}

pub fn structure_catalogue_entry(id: &str) -> Option<&'static StructureCatalogueEntry> {
    STRUCTURE_CATALOGUE.iter().find(|entry| entry.id == id)
}

/// Static registry capability. A `None` result means the ID itself is
/// unregistered/unknown; runtime unavailability is carried by each assessment.
pub fn structure_catalogue_capability(id: &str) -> Option<StructureCatalogueCapability> {
    structure_catalogue_entry(id)?;
    Some(if SUPPORTED_STRUCTURE_CATALOGUE_IDS.contains(&id) {
        StructureCatalogueCapability::Supported
    } else {
        StructureCatalogueCapability::Unsupported
    })
}

/// Exact producer detector-version to catalogue mapping. Unknown detector
/// versions remain unmapped instead of inheriting a nearby catalogue label.
pub fn structure_catalogue_id_for_detector(detector_version: &str) -> Option<&'static str> {
    Some(match detector_version {
        "REV-2BAR:v1" => "REV-2BAR",
        "REV-3BAR:v1" => "REV-3BAR",
        "REV-PIN:v1" => "REV-PIN",
        "REV-OUTSIDE:v1" => "REV-OUTSIDE",
        "REV-TWEEZER:v1" => "REV-TWEEZER",
        "REV-SFP:v1" => "REV-SFP",
        "REV-123:v1" => "REV-123",
        "REV-3DRIVE:v1" => "REV-3DRIVE",
        "REV-QM:v1" => "REV-QM",
        "CONT-IB:v1" => "CONT-IB",
        "CONT-FAKEY:v1" => "CONT-FAKEY",
        "CONT-BP:v1" => "CONT-BP",
        "CONT-H1H2-L1L2:v1" => "CONT-H1H2-L1L2",
        "CONT-NR4:v1" => "CONT-NR4",
        "NR7:v1" => "NR7",
        "CONT-SQUEEZE:v1" => "CONT-SQUEEZE",
        "CLASS-CUP:v1" => "CLASS-CUP",
        "CLASS-DOUBLE:v1" => "CLASS-DOUBLE",
        "CLASS-HS:v1" => "CLASS-HS",
        "CLASS-TRIPLE:v1" => "CLASS-TRIPLE",
        "CLASS-CHANNEL:v1" => "CLASS-CHANNEL",
        "CLASS-RECTANGLE:v1" => "CLASS-RECTANGLE",
        "CLASS-ASCENDING-TRIANGLE:v1" => "CLASS-ASCENDING-TRIANGLE",
        "CLASS-DESCENDING-TRIANGLE:v1" => "CLASS-DESCENDING-TRIANGLE",
        "CLASS-SYMMETRIC-TRIANGLE:v1" => "CLASS-SYMMETRIC-TRIANGLE",
        "CLASS-RISING-WEDGE:v1" => "CLASS-RISING-WEDGE",
        "CLASS-FALLING-WEDGE:v1" => "CLASS-FALLING-WEDGE",
        "HARM-ABCD:v1" => "HARM-ABCD",
        _ => return None,
    })
}

/// Exact supported producer variant where a detector has an explicit
/// canonical variant contract. `None` means this registry has no separate
/// variant constraint for that detector (not that arbitrary IDs are known).
pub fn structure_catalogue_variant_for_detector(detector_version: &str) -> Option<&'static str> {
    match detector_version {
        "REV-123:v1" => Some("default"),
        "REV-3DRIVE:v1" => Some("default"),
        "REV-QM:v1" => Some("default"),
        "CONT-FAKEY:v1" => Some("default"),
        "CLASS-CUP:v1" => Some("default"),
        "CLASS-DOUBLE:v1" => Some("default"),
        "CLASS-HS:v1" => Some("default"),
        "CLASS-TRIPLE:v1" => Some("default"),
        "CLASS-CHANNEL:v1" => Some("default"),
        "CLASS-RECTANGLE:v1" => Some("default"),
        "HARM-ABCD:v1" => Some("default"),
        "CLASS-ASCENDING-TRIANGLE:v1"
        | "CLASS-DESCENDING-TRIANGLE:v1"
        | "CLASS-SYMMETRIC-TRIANGLE:v1"
        | "CLASS-RISING-WEDGE:v1"
        | "CLASS-FALLING-WEDGE:v1" => Some("default"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn catalogue_ids_are_stable_and_unique() {
        let unique = STRUCTURE_CATALOGUE
            .iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>();
        assert_eq!(STRUCTURE_CATALOGUE.len(), 62);
        assert_eq!(unique.len(), STRUCTURE_CATALOGUE.len());
        assert_eq!(
            structure_catalogue_entry("REV-SFP").map(|entry| entry.family),
            Some(StructureCatalogueFamily::Reversal)
        );
        assert_eq!(
            structure_catalogue_capability("REV-SFP"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_entry("REV-123").map(|entry| entry.family),
            Some(StructureCatalogueFamily::Reversal)
        );
        assert_eq!(
            structure_catalogue_capability("REV-123"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CONT-SQUEEZE"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CONT-BP"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CONT-FAKEY"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CONT-H1H2-L1L2"),
            Some(StructureCatalogueCapability::Supported)
        );
        for (detector, catalogue) in [
            ("HARM-ABCD:v1", "HARM-ABCD"),
            ("CLASS-ASCENDING-TRIANGLE:v1", "CLASS-ASCENDING-TRIANGLE"),
            ("CLASS-DESCENDING-TRIANGLE:v1", "CLASS-DESCENDING-TRIANGLE"),
            ("CLASS-SYMMETRIC-TRIANGLE:v1", "CLASS-SYMMETRIC-TRIANGLE"),
            ("CLASS-RISING-WEDGE:v1", "CLASS-RISING-WEDGE"),
            ("CLASS-FALLING-WEDGE:v1", "CLASS-FALLING-WEDGE"),
        ] {
            assert_eq!(
                structure_catalogue_id_for_detector(detector),
                Some(catalogue)
            );
            assert_eq!(
                structure_catalogue_variant_for_detector(detector),
                Some("default")
            );
            assert_eq!(
                structure_catalogue_capability(catalogue),
                Some(StructureCatalogueCapability::Supported)
            );
        }
        assert_eq!(
            structure_catalogue_capability("REV-3DRIVE"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("REV-QM"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_id_for_detector("REV-QM:v1"),
            Some("REV-QM")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("REV-QM:v1"),
            Some("default")
        );
        assert_eq!(structure_catalogue_id_for_detector("REV-QM:v2"), None);
        assert_eq!(
            structure_catalogue_capability("CLASS-CUP"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-CUP:v1"),
            Some("CLASS-CUP")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-CUP:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-DOUBLE:v1"),
            Some("CLASS-DOUBLE")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-DOUBLE:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-HS:v1"),
            Some("CLASS-HS")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-HS:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-TRIPLE:v1"),
            Some("CLASS-TRIPLE")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-TRIPLE:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_capability("CLASS-TRIPLE"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CLASS-DOUBLE"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("CLASS-HS"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-CHANNEL:v1"),
            Some("CLASS-CHANNEL")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-CHANNEL:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_capability("CLASS-CHANNEL"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CLASS-RECTANGLE:v1"),
            Some("CLASS-RECTANGLE")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CLASS-RECTANGLE:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_capability("CLASS-RECTANGLE"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(structure_catalogue_id_for_detector("CLASS-CUP:v2"), None);
        assert_eq!(
            structure_catalogue_id_for_detector("REV-3DRIVE:v1"),
            Some("REV-3DRIVE")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("REV-3DRIVE:v1"),
            Some("default")
        );
        assert_eq!(structure_catalogue_id_for_detector("REV-3DRIVE:v2"), None);
        assert!(
            STRUCTURE_CATALOGUE
                .iter()
                .all(|entry| structure_catalogue_capability(entry.id).is_some())
        );
        assert_eq!(structure_catalogue_capability("UNREGISTERED"), None);
        assert!(structure_catalogue_entry("UNKNOWN-PATTERN").is_none());
        assert_eq!(
            structure_catalogue_id_for_detector("REV-SFP:v1"),
            Some("REV-SFP")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("REV-123:v1"),
            Some("REV-123")
        );
        assert_eq!(structure_catalogue_id_for_detector("REV-123:v2"), None);
        assert_eq!(
            structure_catalogue_variant_for_detector("REV-123:v1"),
            Some("default")
        );
        assert_eq!(structure_catalogue_variant_for_detector("REV-123:v2"), None);
        assert_eq!(
            structure_catalogue_id_for_detector("CONT-BP:v1"),
            Some("CONT-BP")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CONT-FAKEY:v1"),
            Some("CONT-FAKEY")
        );
        assert_eq!(
            structure_catalogue_variant_for_detector("CONT-FAKEY:v1"),
            Some("default")
        );
        assert_eq!(
            structure_catalogue_id_for_detector("CONT-H1H2-L1L2:v1"),
            Some("CONT-H1H2-L1L2")
        );
        assert_eq!(structure_catalogue_id_for_detector("HYP-ENGULF:v1"), None);
    }

    #[test]
    fn every_catalogue_id_has_one_explicit_downstream_consumer_disposition() {
        let disposition_ids = STRUCTURE_CATALOGUE_CONSUMER_DISPOSITIONS
            .iter()
            .map(|disposition| disposition.catalogue_id)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            disposition_ids.len(),
            STRUCTURE_CATALOGUE_CONSUMER_DISPOSITIONS.len(),
            "consumer disposition IDs must be unique"
        );
        let registry_ids = STRUCTURE_CATALOGUE
            .iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            disposition_ids, registry_ids,
            "every registered ID must have exactly one consumer disposition"
        );

        for entry in STRUCTURE_CATALOGUE {
            let disposition = structure_catalogue_consumer_disposition(entry.id)
                .expect("every registry ID has explicit downstream disposition");
            let has_consumers = !disposition.existing_consumers.is_empty();
            assert_ne!(
                has_consumers,
                disposition.non_consumption_reason.is_some(),
                "{} must declare consumers xor an explicit non-consumption reason",
                entry.id
            );
            if structure_catalogue_capability(entry.id)
                == Some(StructureCatalogueCapability::Unsupported)
            {
                assert!(
                    disposition
                        .non_consumption_reason
                        .is_some_and(|reason| reason.contains("Detector is not implemented")),
                    "unsupported {} must explain that its detector is not implemented",
                    entry.id
                );
            }
        }

        assert_eq!(
            structure_catalogue_consumer_disposition("REV-123")
                .unwrap()
                .existing_consumers,
            &["structure_entry_policy:REV-123"]
        );
        assert!(
            structure_catalogue_consumer_disposition("CONT-BP")
                .unwrap()
                .existing_consumers
                .contains(&"live_trade_flow_breakout")
        );
        assert_eq!(
            structure_catalogue_consumer_disposition("CONT-FAKEY")
                .unwrap()
                .existing_consumers,
            &["live_momentum"]
        );
        assert!(
            structure_catalogue_consumer_disposition("CLASS-RECTANGLE")
                .unwrap()
                .existing_consumers
                .contains(&"structure_boundary_policy:CLASS-RECTANGLE")
        );
        let harmonic = structure_catalogue_consumer_disposition("HARM-ABCD").unwrap();
        assert!(harmonic.existing_consumers.is_empty());
        assert!(
            harmonic
                .non_consumption_reason
                .is_some_and(|reason| reason.contains("selector rejects it"))
        );
        assert_eq!(
            structure_catalogue_capability("HARM-ABCD"),
            Some(StructureCatalogueCapability::Supported),
            "source support must not imply policy consumption"
        );
        assert_eq!(
            structure_catalogue_consumer_disposition("HARM-BAT")
                .unwrap()
                .non_consumption_reason,
            Some("Detector is not implemented; no source-backed Strategy consumer is available.")
        );
        assert!(structure_catalogue_consumer_disposition("UNKNOWN-PATTERN").is_none());
    }

    #[test]
    fn every_catalogue_id_has_exact_schema_v1_twelve_field_metadata() {
        use StructureCatalogueContractState::{Supported, Unknown, Unsupported};

        let registry_ids = STRUCTURE_CATALOGUE
            .iter()
            .map(|entry| entry.id)
            .collect::<BTreeSet<_>>();
        let records = STRUCTURE_CATALOGUE
            .iter()
            .map(|entry| {
                structure_catalogue_lifecycle_metadata(entry.id)
                    .expect("each registered ID has lifecycle metadata")
            })
            .collect::<Vec<_>>();
        let record_ids = records
            .iter()
            .map(|record| record.catalogue_id)
            .collect::<BTreeSet<_>>();
        assert_eq!(
            record_ids.len(),
            records.len(),
            "metadata IDs must be unique"
        );
        assert_eq!(
            record_ids, registry_ids,
            "metadata must cover every registry ID"
        );

        let expected_dimensions = STRUCTURE_CATALOGUE_LIFECYCLE_DIMENSIONS
            .into_iter()
            .collect::<BTreeSet<_>>();
        assert_eq!(
            expected_dimensions.len(),
            12,
            "the schema must define 12 unique dimensions"
        );
        for record in &records {
            assert_eq!(
                record.schema_version, 1,
                "{} schema version",
                record.catalogue_id
            );
            assert_eq!(
                record.fields.len(),
                12,
                "{} field count",
                record.catalogue_id
            );
            let field_dimensions = record
                .fields
                .iter()
                .map(|field| field.dimension)
                .collect::<BTreeSet<_>>();
            assert_eq!(
                field_dimensions.len(),
                12,
                "{} dimensions must be unique",
                record.catalogue_id
            );
            assert_eq!(
                field_dimensions, expected_dimensions,
                "{} dimensions must be complete",
                record.catalogue_id
            );
            assert!(
                record
                    .fields
                    .iter()
                    .all(|field| !field.evidence_or_reason.trim().is_empty()),
                "{} every field requires evidence or an explicit reason",
                record.catalogue_id
            );

            let capability = structure_catalogue_capability(record.catalogue_id).unwrap();
            match capability {
                StructureCatalogueCapability::Supported => {
                    assert_eq!(record.acquisition_state, Supported);
                    let detector = record
                        .detector_version
                        .as_deref()
                        .expect("supported IDs have exact detector mapping");
                    assert_eq!(
                        structure_catalogue_id_for_detector(detector),
                        Some(record.catalogue_id)
                    );
                    assert_eq!(
                        record.variant_id.as_deref(),
                        structure_catalogue_variant_for_detector(detector),
                        "{} variant metadata must match the exact source mapping",
                        record.catalogue_id
                    );
                }
                StructureCatalogueCapability::Unsupported => {
                    assert_eq!(record.acquisition_state, Unsupported);
                    assert!(
                        record.detector_version.is_none(),
                        "{} must not invent a detector",
                        record.catalogue_id
                    );
                    assert!(
                        record.variant_id.is_none(),
                        "{} must not invent a variant",
                        record.catalogue_id
                    );
                }
            }

            let detector_field = record
                .fields
                .iter()
                .find(|field| {
                    field.dimension
                        == StructureCatalogueLifecycleDimension::CausalDetectorVariantAndContext
                })
                .unwrap();
            let expected_detector_state = match capability {
                StructureCatalogueCapability::Supported => Unknown,
                StructureCatalogueCapability::Unsupported => Unsupported,
            };
            assert_eq!(
                detector_field.state, expected_detector_state,
                "{} detector/context completeness",
                record.catalogue_id
            );

            let consumer_field = record
                .fields
                .iter()
                .find(|field| {
                    field.dimension
                        == StructureCatalogueLifecycleDimension::ApplicableExistingStrategy
                })
                .unwrap();
            let consumer_disposition =
                structure_catalogue_consumer_disposition(record.catalogue_id).unwrap();
            let expected_consumer_state = if consumer_disposition.existing_consumers.is_empty() {
                Unsupported
            } else {
                Supported
            };
            assert_eq!(
                consumer_field.state, expected_consumer_state,
                "{} consumer disposition",
                record.catalogue_id
            );

            let linkage_field = record
                .fields
                .iter()
                .find(|field| {
                    field.dimension
                        == StructureCatalogueLifecycleDimension::OpportunityClusterLinkage
                })
                .unwrap();
            assert_eq!(
                linkage_field.state, Unsupported,
                "{} must not treat per-detector occurrence IDs as cross-detector clustering",
                record.catalogue_id
            );
        }

        let rectangle = structure_catalogue_lifecycle_metadata("CLASS-RECTANGLE").unwrap();
        assert_eq!(rectangle.acquisition_state, Supported);
        assert_eq!(
            rectangle.detector_version.as_deref(),
            Some("CLASS-RECTANGLE:v1")
        );
        assert_eq!(rectangle.variant_id.as_deref(), Some("default"));
        let rectangle_consumer = rectangle
            .fields
            .iter()
            .find(|field| {
                field.dimension == StructureCatalogueLifecycleDimension::ApplicableExistingStrategy
            })
            .unwrap();
        assert_eq!(rectangle_consumer.state, Supported);

        let harmonic = structure_catalogue_lifecycle_metadata("HARM-ABCD").unwrap();
        assert_eq!(harmonic.acquisition_state, Supported);
        let harmonic_consumer = harmonic
            .fields
            .iter()
            .find(|field| {
                field.dimension == StructureCatalogueLifecycleDimension::ApplicableExistingStrategy
            })
            .unwrap();
        assert_eq!(
            harmonic_consumer.state, Unsupported,
            "source geometry support must not fabricate a downstream selector"
        );

        let unsupported = structure_catalogue_lifecycle_metadata("HARM-BAT").unwrap();
        assert_eq!(unsupported.acquisition_state, Unsupported);
        assert!(unsupported.detector_version.is_none());
        assert!(unsupported.fields.iter().any(|field| {
            field.dimension == StructureCatalogueLifecycleDimension::CausalDetectorVariantAndContext
                && field.state == Unsupported
        }));
        assert!(structure_catalogue_lifecycle_metadata("UNKNOWN-PATTERN").is_none());
    }
}
