pub(crate) mod core;
pub(crate) use core::is_addon_unit;
pub use core::{Unit, is_valid};
pub use core::{plural, singular};

pub mod kind;
pub use kind::MeasureKind;

pub mod conversion;
pub use conversion::{
    ConversionFailure, ConversionHop, ConversionOrigin, ConversionReport, ConversionStep,
    ConversionTarget, MeasureConversions, RejectedMapping, RejectedMappingReason, canonical_amount,
    convert_measure_with_graph, convert_measure_with_graph_explained,
    convert_measure_with_qualifier, convert_measure_with_qualifier_explained,
    convert_with_fallback, find_connected_components, mapping_graph_unit, mapping_target_kind,
    parse_portion_label,
};

pub(crate) mod measure;
pub use measure::{Measure, MeasureGraph, make_graph, print_graph};
