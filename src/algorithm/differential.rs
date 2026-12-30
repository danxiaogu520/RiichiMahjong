use std::collections::HashMap;

use super::shanten::reference as distance_ref;
use super::shape::{is_complete_with, kokushi_pair, reference as shape_ref, visit_candidates};
use super::test_support::hand;
use super::*;
use crate::core::{GameMode, TileSet, TileType};

fn theoretical(counts: &TileCounts, mask: &[bool; 34]) -> u16 {
    counts
        .as_array()
        .iter()
        .zip(mask)
        .filter(|(_, on)| **on)
        .map(|(&held, _)| u16::from(4 - held))
        .sum()
}

fn check_shapes(counts: &TileCounts) {
    let expected_waits = shape_ref::waits(counts);
    assert_eq!(waits(counts), expected_waits, "{counts:?}");
    let expected_bits = std::array::from_fn(|i| expected_waits[i].is_some());
    assert_eq!(
        wait_mask(counts).to_bool_array(),
        expected_bits,
        "{counts:?}"
    );

    for tile in TileType::all() {
        let expected = shape_ref::decompose_hand(counts, tile);
        assert_eq!(
            decompose_hand(counts, tile),
            expected,
            "{counts:?} + {tile}"
        );
        assert_eq!(is_complete_with(counts, tile), !expected.is_empty());
        assert_eq!(
            kokushi_pair(counts, tile),
            expected.iter().find_map(|c| match c.shape {
                AgariShape::Kokushi { pair } => Some(pair),
                _ => None,
            })
        );

        // Public sort/dedup must not hide duplicate visits in the internal
        // scoring path. Stopping at the first candidate must call back once.
        let mut visits = 0;
        assert!(!visit_candidates(counts, tile, |_| {
            visits += 1;
            false
        }));
        assert_eq!(visits, expected.len(), "{counts:?} + {tile}");
        let mut first = 0;
        let stopped = visit_candidates(counts, tile, |_| {
            first += 1;
            true
        });
        assert_eq!(
            (stopped, first),
            (!expected.is_empty(), usize::from(!expected.is_empty()))
        );
    }
}

fn reference_breakdown(counts: &TileCounts, tile_set: TileSet) -> ShantenBreakdown {
    let groups = usize::from(counts.total() / 3);
    let special = (groups == 4).then(|| distance_ref::special_shanten(counts));
    ShantenBreakdown {
        standard: distance_ref::standard_shanten(counts, groups, tile_set),
        chiitoitsu: special.map(|s| s.0),
        kokushi: special.map(|s| s.1),
    }
}

fn check_draw(counts: &TileCounts, tile_set: TileSet) {
    let expected = distance_ref::shanten(counts, tile_set);
    let uke = distance_ref::ukeire(counts, tile_set);
    let imp = distance_ref::improvements(counts, tile_set);
    let n = theoretical(counts, &uke);
    let a = DrawAnalysis::new(counts, tile_set).expect("before draw");
    assert!(DiscardAnalysis::new(counts, tile_set).is_none());
    assert_eq!(a.counts(), counts);
    assert_eq!(a.tile_set(), tile_set);
    assert_eq!(a.shanten(), expected);
    let breakdown = reference_breakdown(counts, tile_set);
    assert_eq!(a.shanten_breakdown(), breakdown);
    assert_eq!(shanten_breakdown(counts, tile_set), Some(breakdown));
    assert_eq!(breakdown.minimum(), expected);
    assert_eq!(a.ukeire_mask_for(HandPattern::Any), a.ukeire_mask());
    for pattern in [
        HandPattern::Standard,
        HandPattern::Chiitoitsu,
        HandPattern::Kokushi,
    ] {
        let mut mask = TileMask::EMPTY;
        for draw in tile_set.tile_types() {
            let mut next = *counts;
            if next.add(draw).is_some()
                && reference_breakdown(&next, tile_set).for_pattern(pattern)
                    < breakdown.for_pattern(pattern)
            {
                mask.insert(draw);
            }
        }
        assert_eq!(a.ukeire_mask_for(pattern), mask, "{counts} {pattern:?}");
    }
    assert_eq!(shanten(counts, tile_set), expected);
    assert_eq!(a.theoretical_ukeire_count(), n);
    assert_eq!(a.ukeire_mask().to_bool_array(), uke);
    assert_eq!(a.wait_mask(), wait_mask(counts));
    assert_eq!(a.improvements_mask().to_bool_array(), imp);
    assert_eq!(ukeire_mask(counts, tile_set).to_bool_array(), uke);
    assert_eq!(ukeire(counts, tile_set), uke);
    assert_eq!(improvements_mask(counts, tile_set).to_bool_array(), imp);
    assert_eq!(improvements(counts, tile_set), imp);
    check_shapes(counts);
}

fn check_discard(counts: &TileCounts, tile_set: TileSet) {
    let a = DiscardAnalysis::new(counts, tile_set).expect("discard decision");
    assert!(DrawAnalysis::new(counts, tile_set).is_none());
    assert_eq!(a.counts(), counts);
    assert_eq!(a.tile_set(), tile_set);
    assert_eq!(a.shanten(), distance_ref::shanten(counts, tile_set));
    assert_eq!(shanten(counts, tile_set), a.shanten());
    assert_eq!(a.shanten_breakdown(), reference_breakdown(counts, tile_set));
    assert_eq!(
        shanten_breakdown(counts, tile_set),
        Some(a.shanten_breakdown())
    );
    assert_eq!(a.shanten_breakdown().minimum(), a.shanten());
    assert!(ukeire_mask(counts, tile_set).is_empty());
    assert!(improvements_mask(counts, tile_set).is_empty());
    check_shapes(counts);

    let expected_kinds: Vec<_> = tile_set
        .tile_types()
        .filter(|&t| counts.get(t) != 0)
        .collect();
    let mut seen = Vec::new();
    for (kind, child) in a.discards() {
        seen.push(kind);
        let mut after = *counts;
        after.remove(kind).unwrap();
        let direct = a.after_discard(kind).unwrap();
        assert_eq!(child.counts(), &after);
        assert_eq!(
            child.shanten_breakdown(),
            reference_breakdown(&after, tile_set)
        );
        assert_eq!(direct.counts(), &after);
        assert_eq!(child.shanten(), distance_ref::shanten(&after, tile_set));
        let expected = distance_ref::ukeire(&after, tile_set);
        assert_eq!(child.ukeire_mask().to_bool_array(), expected);
        assert_eq!(
            child.theoretical_ukeire_count(),
            theoretical(&after, &expected)
        );
        assert_eq!(direct.wait_mask(), child.wait_mask());
        let expected_waits = shape_ref::waits(&after);
        assert_eq!(
            child.wait_mask().to_bool_array(),
            std::array::from_fn(|i| expected_waits[i].is_some())
        );
    }
    assert_eq!(seen, expected_kinds);
    if let Some(&first) = seen.first() {
        let child = a.after_discard(first).unwrap();
        assert_eq!(
            child.improvements_mask().to_bool_array(),
            distance_ref::improvements(child.counts(), tile_set)
        );
    }
    for kind in TileType::all().filter(|&t| counts.get(t) == 0) {
        assert!(a.after_discard(kind).is_none());
    }
    assert_eq!(a.counts(), counts);
}

#[test]
fn boundary_special_ambiguous_and_improvement_cases() {
    assert_eq!(shanten_breakdown(&hand("2m"), TileSet::ThreePlayer), None);
    for notation in [
        "1m",
        "7z",
        "1111m",
        "1111z",
        "1113m",
        "333m5p",
        "135m1z",
        "111123m1z",
        "23456m55p",
        "333444m4456p",
        "123456789m4456p",
        "1122334455667m",
        "1112345678999m",
        "1112234567999m",
        "1122m3344p5566s1z",
        "1111m22p33s44556z",
        "119m19p19s123456z",
        "19m19p19s1234567z",
    ] {
        check_draw(&hand(notation), TileSet::FourPlayer);
    }
    for notation in [
        "1m",
        "9m",
        "7z",
        "1111m",
        "11119999m111p55s",
        "1199m1122p3344s1z",
        "111999m23456p55s",
        "1112345678999p",
        "119m19p19s123456z",
        "19m19p19s1234567z",
    ] {
        check_draw(&hand(notation), TileSet::ThreePlayer);
    }
    for notation in [
        "11m",
        "12z",
        "1111m1p",
        "111123m11z",
        "11223344556677m",
        "119m19p19s1234567z",
        "1122m3344p5566s11z",
    ] {
        check_discard(&hand(notation), TileSet::FourPlayer);
    }
    for notation in [
        "11m",
        "19m",
        "11119999m111p555s",
        "119m19p19s1234567z",
        "1199m2233p4455s11z",
    ] {
        check_discard(&hand(notation), TileSet::ThreePlayer);
    }
    for notation in ["", "123m", "123456m", "123456789m", "123456789m123p"] {
        let counts = hand(notation);
        assert!(DrawAnalysis::new(&counts, TileSet::FourPlayer).is_none());
        assert!(DiscardAnalysis::new(&counts, TileSet::FourPlayer).is_none());
        assert_eq!(shanten(&counts, TileSet::FourPlayer), i8::MAX);
        assert_eq!(shanten_breakdown(&counts, TileSet::FourPlayer), None);
        assert!(ukeire_mask(&counts, TileSet::FourPlayer).is_empty());
        assert!(improvements_mask(&counts, TileSet::FourPlayer).is_empty());
        check_shapes(&counts);
    }
}

fn random_hand(state: &mut u64, length: usize, tile_set: TileSet) -> TileCounts {
    let mut deck: Vec<u8> = tile_set.tiles().map(|tile| tile.id()).collect();
    let mut counts = [0; 34];
    for i in 0..length {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        let j = i + (*state % (deck.len() - i) as u64) as usize;
        deck.swap(i, j);
        counts[usize::from(deck[i] / 4)] += 1;
    }
    TileCounts::from_array(counts).unwrap()
}

#[test]
fn effective_draws_and_restricted_discards_match_individual_queries() {
    let mut seed = 0x73ac_e5e1_3d9a_a24b;
    for tile_set in [TileSet::FourPlayer, TileSet::ThreePlayer] {
        for length in [1, 4, 7, 10, 13] {
            for _ in 0..256 {
                let counts = random_hand(&mut seed, length, tile_set);
                let distance = shanten(&counts, tile_set);
                let mut expected = TileMask::EMPTY;
                for draw in tile_set.tile_types() {
                    let mut drawn = counts;
                    if drawn.add(draw).is_some() && shanten(&drawn, tile_set) < distance {
                        expected.insert(draw);
                    }
                }
                assert_eq!(
                    ukeire_mask(&counts, tile_set),
                    expected,
                    "{tile_set:?} {counts}"
                );

                let counts = random_hand(&mut seed, length + 1, tile_set);
                let analysis = DiscardAnalysis::new(&counts, tile_set).unwrap();
                let offered = TileMask::from_low_bits(seed);
                let mut best = i8::MAX;
                let mut expected = TileMask::EMPTY;
                for kind in offered {
                    let mut after = counts;
                    if after.remove(kind).is_none() {
                        continue;
                    }
                    let distance = shanten(&after, tile_set);
                    if distance < best {
                        best = distance;
                        expected = TileMask::EMPTY;
                    }
                    if distance == best {
                        expected.insert(kind);
                    }
                }
                assert_eq!(
                    analysis.best_discards(offered),
                    expected,
                    "{tile_set:?} {counts}"
                );
            }
        }
    }
}

#[test]
fn seeded_draws_discards_and_short_open_hands() {
    let mut seed = 0x6d61_686a_6f6e_6701;
    for tile_set in [TileSet::FourPlayer, TileSet::ThreePlayer] {
        for length in [1, 4, 7, 10, 13] {
            for _ in 0..12 {
                check_draw(&random_hand(&mut seed, length, tile_set), tile_set);
                check_discard(&random_hand(&mut seed, length + 1, tile_set), tile_set);
            }
        }
    }
}

// Independent draw-first enumeration using the reference DP and an explicit
// copy removal. The optimized search visits discards first.
fn reference_remaining(
    counts: &TileCounts,
    tile_set: TileSet,
    unseen: &[u8; 34],
) -> (TileMask, u16) {
    let mut mask = TileMask::EMPTY;
    let mut total = 0;
    let effective = distance_ref::ukeire(counts, tile_set);
    for kind in tile_set.tile_types() {
        if effective[kind.index()] && unseen[kind.index()] > 0 {
            mask.insert(kind);
            total += u16::from(unseen[kind.index()]);
        }
    }
    (mask, total)
}

fn reference_paths(counts: &TileCounts, tile_set: TileSet, unseen: &[u8; 34]) -> Vec<Improvement> {
    let before = distance_ref::shanten(counts, tile_set);
    let (effective, baseline) = reference_remaining(counts, tile_set, unseen);
    let mut paths = Vec::new();
    for draw in tile_set.tile_types() {
        if unseen[draw.index()] == 0 || effective.contains(draw) {
            continue;
        }
        let mut pool = *unseen;
        pool[draw.index()] -= 1;
        let mut drawn = *counts;
        drawn.add(draw).unwrap();
        for discard in tile_set.tile_types() {
            let mut after = drawn;
            if after.remove(discard).is_none() || distance_ref::shanten(&after, tile_set) != before
            {
                continue;
            }
            let (ukeire, remaining_count) = reference_remaining(&after, tile_set, &pool);
            if remaining_count > baseline {
                paths.push(Improvement {
                    draw,
                    discard,
                    ukeire,
                    remaining_count,
                    gain: remaining_count - baseline,
                });
            }
        }
    }
    paths
}

#[test]
fn unseen_paths_and_discard_reports_match_draw_first_search() {
    let mut seed = 0x6472_6177_7061_7468;
    for tile_set in [TileSet::FourPlayer, TileSet::ThreePlayer] {
        for length in [2, 5, 8, 11, 14] {
            let counts = random_hand(&mut seed, length, tile_set);
            let mut unseen = [0; 34];
            for kind in tile_set.tile_types() {
                let visible = (kind.index() + length) % 5;
                unseen[kind.index()] = (4 - counts.get(kind)).saturating_sub(visible as u8);
            }
            let analysis = DiscardAnalysis::new(&counts, tile_set).unwrap();
            let rows: Vec<_> = analysis.discard_reports(&unseen).collect();
            assert_eq!(rows.len(), analysis.discards().count());
            for (row, (discard, child)) in rows.iter().zip(analysis.discards()) {
                let paths = reference_paths(child.counts(), tile_set, &unseen);
                assert_eq!(
                    child.improvement_paths(&unseen),
                    paths,
                    "{counts} - {discard}"
                );
                let mut improvements = TileMask::EMPTY;
                for path in paths {
                    improvements.insert(path.draw);
                }
                assert_eq!(child.remaining_improvements_mask(&unseen), improvements);
                let (ukeire, ukeire_count) = reference_remaining(child.counts(), tile_set, &unseen);
                assert_eq!(
                    *row,
                    DiscardReport {
                        discard,
                        shanten: reference_breakdown(child.counts(), tile_set),
                        ukeire,
                        ukeire_count,
                        improvements,
                        improvement_count: improvements
                            .iter()
                            .map(|t| u16::from(unseen[t.index()]))
                            .sum(),
                    }
                );
            }
        }
    }
}

fn all_four(tile_set: TileSet, mut visit: impl FnMut(TileCounts)) {
    let types: Vec<usize> = tile_set.tile_types().map(|t| t.index()).collect();
    for (ai, &a) in types.iter().enumerate() {
        for (bi, &b) in types.iter().enumerate().skip(ai) {
            for (ci, &c) in types.iter().enumerate().skip(bi) {
                for &d in &types[ci..] {
                    let mut counts = [0; 34];
                    for index in [a, b, c, d] {
                        counts[index] += 1;
                    }
                    visit(TileCounts::from_array(counts).unwrap());
                }
            }
        }
    }
}

#[test]
fn canonical_agari_choices_and_scalar_projections() {
    use super::evaluation::tests::fixture;
    use crate::rules::{AkaDora, GameConfig, GameLength};

    let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
    rules.aka_dora = AkaDora::Disabled;
    let ctx = AgariContext {
        mode: GameMode::FourPlayer,
        round_wind: TileType::EAST,
        seat_wind: TileType::SOUTH,
        method: AgariMethod::Ron,
        riichi: AgariRiichi::None,
        kita: vec![],
        dora_indicators: vec![],
        ura_indicators: vec![],
    };
    for (before, win, calls, pair, placement) in [
        (
            "123456789m4456p",
            "4p",
            &[][..],
            TileType::PIN_4,
            AgariTilePlacement::Group(3),
        ),
        (
            "1122334455667m",
            "7m",
            &[][..],
            TileType::MAN_1,
            AgariTilePlacement::Group(2),
        ),
        (
            "23456m55p",
            "4m",
            &["p555z", "p666z"][..],
            TileType::PIN_5,
            AgariTilePlacement::Group(0),
        ),
        (
            "333444m4456p",
            "4p",
            &["p222m"][..],
            TileType::PIN_4,
            AgariTilePlacement::Pair,
        ),
    ] {
        let (hand, melds, tile) = fixture(before, win, calls);
        let info = agari_info(&hand, &melds, tile, &ctx, &rules).unwrap();
        assert!(matches!(info.candidate.shape, AgariShape::Standard { pair: p, .. } if p == pair));
        assert_eq!(info.candidate.placement, placement, "{before}");
        assert_eq!(
            agari_base_points(&hand, &melds, tile, &ctx, &rules),
            Ok(info.base_points())
        );
        assert_eq!(can_agari(&hand, &melds, tile, &ctx, &rules), Ok(true));
    }
}

#[test]
fn overlapping_input_method_and_shape_errors_follow_the_detailed_api() {
    use super::evaluation::tests::fixture;
    use crate::rules::{GameConfig, GameLength};

    let mut rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
    rules.kokushi_rob_ankan = false;
    let (hand, melds, win) = fixture("123m456p789s46m22p", "7z", &[]);
    let mut ctx = AgariContext {
        mode: GameMode::FourPlayer,
        round_wind: TileType::HAKU,
        seat_wind: TileType::SOUTH,
        method: AgariMethod::RobAnkan,
        riichi: AgariRiichi::None,
        kita: vec![],
        dora_indicators: vec![win; 6],
        ura_indicators: vec![],
    };
    let check = |ctx: &AgariContext, rules: &crate::rules::AgariRules, error: AgariError| {
        assert_eq!(
            agari_info(&hand, &melds, win, ctx, rules),
            Err(error.clone())
        );
        assert_eq!(
            agari_base_points(&hand, &melds, win, ctx, rules),
            Err(error.clone())
        );
        let expected = match error {
            AgariError::InvalidInput(e) => Err(e),
            _ => Ok(false),
        };
        assert_eq!(can_agari(&hand, &melds, win, ctx, rules), expected);
    };
    check(
        &ctx,
        &rules,
        AgariError::InvalidInput(AgariInputError::RoundWind(TileType::HAKU)),
    );
    ctx.round_wind = TileType::EAST;
    check(
        &ctx,
        &rules,
        AgariError::InvalidInput(AgariInputError::TooManyIndicators { omote: 6, ura: 0 }),
    );
    ctx.dora_indicators.truncate(1);
    check(
        &ctx,
        &rules,
        AgariError::ForbiddenMethod(AgariMethod::RobAnkan),
    );
    rules.kokushi_rob_ankan = true;
    check(
        &ctx,
        &rules,
        AgariError::InvalidInput(AgariInputError::DuplicateTile(win)),
    );
    ctx.dora_indicators.clear();
    check(&ctx, &rules, AgariError::NotComplete);
}

#[test]
fn ron_shape_fact_survives_furiten_no_yaku_and_physical_input_errors() {
    use super::evaluation::tests::fixture;
    use crate::rules::{GameConfig, GameLength};

    let rules = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
    let (hand, melds, win) = fixture("123m456p789s46m22p", "5m", &[]);
    let counts = TileCounts::from_hand(&hand).unwrap();
    let mut ctx = AgariContext {
        mode: GameMode::FourPlayer,
        round_wind: TileType::EAST,
        seat_wind: TileType::SOUTH,
        method: AgariMethod::Ron,
        riichi: AgariRiichi::None,
        kita: vec![],
        dora_indicators: vec![],
        ura_indicators: vec![],
    };
    let facts = |ctx: &AgariContext, furiten| {
        super::evaluation::ron_agari_view(&hand, &melds, &counts, win, &ctx.into(), &rules, furiten)
    };
    assert_eq!(facts(&ctx, false), (true, false));
    ctx.riichi = AgariRiichi::Normal { ippatsu: false };
    assert_eq!(facts(&ctx, false), (true, true));
    assert_eq!(facts(&ctx, true), (true, false));
    ctx.ura_indicators.push(win);
    assert_eq!(facts(&ctx, false), (true, false));
    assert_eq!(
        can_agari(&hand, &melds, win, &ctx, &rules),
        Err(AgariInputError::DuplicateTile(win))
    );
}

struct FourAnswer {
    shanten: i8,
    ukeire: [bool; 34],
    copies: u16,
}

fn check_all_four_multisets(tile_set: TileSet, expected_count: usize) {
    let mut answers = HashMap::with_capacity(expected_count);
    all_four(tile_set, |counts| {
        let ukeire = distance_ref::ukeire(&counts, tile_set);
        answers.insert(
            counts,
            FourAnswer {
                shanten: distance_ref::shanten(&counts, tile_set),
                copies: theoretical(&counts, &ukeire),
                ukeire,
            },
        );
    });
    assert_eq!(answers.len(), expected_count);

    all_four(tile_set, |counts| {
        let expected = &answers[&counts];
        assert_eq!(shanten(&counts, tile_set), expected.shanten);
        let analysis = DrawAnalysis::new(&counts, tile_set).unwrap();
        assert_eq!(analysis.shanten(), expected.shanten);
        assert_eq!(analysis.theoretical_ukeire_count(), expected.copies);
        assert_eq!(analysis.ukeire_mask().to_bool_array(), expected.ukeire);
        assert_eq!(ukeire(&counts, tile_set), expected.ukeire);

        let mut imp = [false; 34];
        for draw in tile_set.tile_types() {
            if expected.ukeire[draw.index()] {
                continue;
            }
            let mut drawn = counts;
            if drawn.add(draw).is_none() {
                continue;
            }
            imp[draw.index()] = tile_set.tile_types().any(|discard| {
                if discard == draw || counts.get(discard) == 0 {
                    return false;
                }
                let mut after = drawn;
                after.remove(discard).unwrap();
                let next = &answers[&after];
                next.shanten == expected.shanten && next.copies > expected.copies
            });
        }
        assert_eq!(
            improvements(&counts, tile_set),
            imp,
            "{tile_set:?} {counts:?}"
        );

        let detailed = waits(&counts);
        let mask = wait_mask(&counts);
        assert_eq!(analysis.wait_mask(), mask);
        for kind in tile_set.tile_types() {
            let candidates = shape_ref::decompose_hand(&counts, kind);
            assert_eq!(
                decompose_hand(&counts, kind),
                candidates,
                "{counts:?} + {kind}"
            );
            let mut kinds: Vec<_> = candidates
                .iter()
                .map(|c| c.wait_kind(kind).unwrap())
                .collect();
            kinds.sort_unstable();
            kinds.dedup();
            assert_eq!(mask.contains(kind), !kinds.is_empty());
            assert_eq!(
                detailed[kind.index()].as_ref().map(|w| w.kinds.as_slice()),
                (!kinds.is_empty()).then_some(kinds.as_slice()),
                "{counts:?} + {kind}"
            );
        }
    });
}

/// Exhaustive 4-tile multisets across all 34 types (66,045) in Full mode
/// and all 27 types (27,405) in Sanma mode against the independent reference DP.
#[test]
fn every_four_tile_multiset_against_the_original_algorithms() {
    check_all_four_multisets(TileSet::FourPlayer, 66_045);
    check_all_four_multisets(TileSet::ThreePlayer, 27_405);
}
