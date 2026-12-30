//! Synchronous hand-efficiency queries, wait decomposition, and agari (winning-hand) scoring.
//!
//! Pure-hand analysis ([`shanten`], [`waits`], [`ukeire`], [`improvements`], [`DrawAnalysis`],
//! [`DiscardAnalysis`]) operates on concealed [`TileCounts`] for both 4-player ([`crate::core::TileSet::FourPlayer`])
//! and 3-player ([`crate::core::TileSet::ThreePlayer`]) tile sets, backed by a compile-time lookup table.
//! [`shanten_breakdown`] separates hand patterns. [`DiscardAnalysis::discard_reports`] and
//! [`DrawAnalysis::improvement_paths`] compare exchanges using caller-supplied unseen counts.
//! Winning-hand evaluation ([`agari_info`], [`can_agari`], [`agari_base_points`]) computes yaku,
//! yakuman, dora, fu, and base points under configurable [`crate::rules::AgariRules`].

mod counts;
mod dora;
mod evaluation;
mod fu;
mod mask;
mod scoring;
mod shanten;
mod shape;
mod yaku;

pub use counts::TileCounts;
pub use dora::DoraHan;
pub use evaluation::{
    agari_base_points, agari_info, can_agari, AgariError, AgariInfo, AgariInputError,
};
pub(crate) use evaluation::{can_agari_view, ron_agari_view};
pub use fu::{FixedFuReason, FuItem, FuReason, FuResult};
pub use mask::{TileMask, TileMaskIter};
pub use shanten::{
    improvements, improvements_mask, shanten, shanten_breakdown, try_shanten, ukeire, ukeire_mask,
    DiscardAnalysis, DiscardReport, DrawAnalysis, HandPattern, Improvement, ShantenBreakdown,
};
pub use shape::{
    decompose_hand, wait_mask, waits, AgariCandidate, AgariShape, AgariTilePlacement, ClosedGroup,
    WaitInfo, WaitKind,
};
pub(crate) use shape::{is_complete_with, wait_mask_in};
pub(crate) use yaku::{meld_tiles, AgariContextView};

#[cfg(test)]
mod differential;
pub use yaku::{
    AgariContext, AgariMethod, AgariRiichi, HanResult, Yaku, YakuItem, Yakuman, YakumanItem,
};

#[cfg(test)]
mod test_support {
    use super::TileCounts;

    pub(super) fn hand(notation: &str) -> TileCounts {
        notation.parse().expect("valid test hand")
    }
}
