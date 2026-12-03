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
    "CONT-IB",
    "CONT-BP",
    "CONT-H1H2-L1L2",
    "CONT-NR4",
    "NR7",
    "CONT-SQUEEZE",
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
        "CONT-IB:v1" => "CONT-IB",
        "CONT-BP:v1" => "CONT-BP",
        "CONT-H1H2-L1L2:v1" => "CONT-H1H2-L1L2",
        "CONT-NR4:v1" => "CONT-NR4",
        "NR7:v1" => "NR7",
        "CONT-SQUEEZE:v1" => "CONT-SQUEEZE",
        _ => return None,
    })
}

/// Exact supported producer variant where a detector has an explicit
/// canonical variant contract. `None` means this registry has no separate
/// variant constraint for that detector (not that arbitrary IDs are known).
pub fn structure_catalogue_variant_for_detector(detector_version: &str) -> Option<&'static str> {
    match detector_version {
        "REV-123:v1" => Some("default"),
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
        assert_eq!(STRUCTURE_CATALOGUE.len(), 52);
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
            structure_catalogue_capability("CONT-H1H2-L1L2"),
            Some(StructureCatalogueCapability::Supported)
        );
        assert_eq!(
            structure_catalogue_capability("REV-3DRIVE"),
            Some(StructureCatalogueCapability::Unsupported)
        );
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
            structure_catalogue_id_for_detector("CONT-H1H2-L1L2:v1"),
            Some("CONT-H1H2-L1L2")
        );
        assert_eq!(structure_catalogue_id_for_detector("HYP-ENGULF:v1"), None);
    }
}
