//! Algorithm and engine performance baseline. Uses only std and the public `riichi-mahjong` API.
//!
//! Run with `cargo bench --locked --bench algorithm_perf`.
//! Each sample covers whole passes over the same ordered corpus. Reported times
//! are per-operation sample means; the median, minimum and maximum are taken
//! across seven samples. The time target is approximate on different CPUs.
//!
//! Checksums cover one complete untimed pass, independent of calibration and
//! machine speed. Microbenchmarks hash length-framed Debug representations;
//! replay hashes the stored JSONL inputs and the JSONL encoding of processed batches.
//! Compare timings for the same case and input checksum on matching CPUs and
//! toolchains. The CI job archives the measurements and runner metadata in
//! algorithm-perf.txt. Output checksums are regression fingerprints; the
//! differential tests remain the equality oracle.

use std::fmt::Debug;
use std::hint::black_box;
use std::time::{Duration, Instant};

use riichi_mahjong::algorithm::{
    agari_base_points, agari_info, can_agari, decompose_hand, improvements, improvements_mask,
    shanten, ukeire, ukeire_mask, wait_mask, waits, AgariContext, AgariError, AgariInfo,
    AgariInputError, AgariMethod, AgariRiichi, DiscardAnalysis, HanResult, TileCounts,
};
use riichi_mahjong::core::{GameMode, Hand, Meld, Melds, Seat, Tile, TileSet, TileType};
use riichi_mahjong::engine::{
    response_window, EndReason, Engine, GameChange, GameMessage, GameState, NextStep, Phase,
    ResponseSlot, ResponseSource, RoundView, SubmitStatus, WindowId,
};
use riichi_mahjong::engine_log::{decode_line, encode_line, LogEntry, LogLine, MessageId};
use riichi_mahjong::rules::{AgariRules, GameConfig, GameLength};

const SEED: u64 = 0x6d61_686a_6f6e_6701;
const SAMPLES: usize = 7;
const TARGET_NS: u128 = 42_000_000;
const MAX_PASSES: usize = 262_144;

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0);
        let bound = bound as u64;
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let value = self.next();
            if value >= threshold {
                return (value % bound) as usize;
            }
        }
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for end in (1..items.len()).rev() {
            items.swap(end, self.below(end + 1));
        }
    }
}

struct Digest(u64);

impl Digest {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn frame(&mut self, bytes: &[u8]) {
        let len = (bytes.len() as u64).to_le_bytes();
        for &byte in len.iter().chain(bytes) {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    fn debug(&mut self, value: &impl Debug) {
        self.frame(format!("{value:?}").as_bytes());
    }
}

/// `sample(passes)` returns only the duration of the explicitly timed work.
/// In particular, replay can prepare a fresh engine and owned inputs off-clock.
fn measure(
    name: &str,
    operations_per_pass: usize,
    input_digest: Digest,
    output_digest: Digest,
    mut sample: impl FnMut(usize) -> Duration,
) -> f64 {
    assert!(operations_per_pass > 0);

    let _ = sample(1);
    let mut warm_passes = 1;
    let warm = loop {
        let elapsed = sample(warm_passes);
        if elapsed >= Duration::from_millis(3) || warm_passes == MAX_PASSES {
            break elapsed;
        }
        warm_passes = (warm_passes * 4).min(MAX_PASSES);
    };

    let passes = (TARGET_NS * warm_passes as u128)
        .div_ceil(warm.as_nanos().max(1))
        .clamp(1, MAX_PASSES as u128) as usize;
    let operations = passes as f64 * operations_per_pass as f64;
    let mut timings = [0.0_f64; SAMPLES];
    for t in &mut timings {
        *t = sample(passes).as_secs_f64() * 1e9 / operations;
    }
    timings.sort_by(f64::total_cmp);
    let median = timings[SAMPLES / 2];
    println!(
        "{name:30} median {median:11.1} ns/op  min {:11.1}  max {:11.1}  \
         {:12.0} ops/s  cases {:4}  passes {:5}  in {:016x}  out {:016x}",
        timings[0],
        timings[SAMPLES - 1],
        1e9 / median,
        operations_per_pass,
        passes,
        input_digest.0,
        output_digest.0,
    );
    median
}

fn bench_cases<T: Debug, R: Debug>(name: &str, cases: &[T], evaluate: impl Fn(&T) -> R) {
    let mut inputs = Digest::new();
    let mut outputs = Digest::new();
    for case in cases {
        inputs.debug(case);
        outputs.debug(&evaluate(case));
    }

    measure(name, cases.len(), inputs, outputs, |passes| {
        let start = Instant::now();
        for _ in 0..passes {
            for case in cases {
                let _ = black_box(evaluate(black_box(case)));
            }
        }
        start.elapsed()
    });
}

fn tile_types(notation: &str) -> Vec<TileType> {
    let mut digits = Vec::new();
    let mut result = Vec::new();
    for ch in notation.bytes() {
        if ch.is_ascii_digit() {
            digits.push(ch - b'0');
            continue;
        }
        let (base, limit) = match ch {
            b'm' => (0, 9),
            b'p' => (9, 9),
            b's' => (18, 9),
            b'z' => (27, 7),
            _ => panic!("invalid suit in {notation}"),
        };
        assert!(!digits.is_empty(), "missing ranks in {notation}");
        for digit in digits.drain(..) {
            assert!((1..=limit).contains(&digit), "invalid rank in {notation}");
            result.push(TileType::from_index(base + digit - 1).expect("fixture tile type"));
        }
    }
    assert!(digits.is_empty(), "missing suit in {notation}");
    result
}

fn counts(notation: &str) -> TileCounts {
    let mut values = [0; 34];
    for kind in tile_types(notation) {
        values[kind.index()] += 1;
    }
    TileCounts::from_array(values).expect("valid fixture counts")
}

fn random_counts(rng: &mut SplitMix64, size: usize, tile_set: TileSet) -> TileCounts {
    let mut tiles: Vec<_> = tile_set.tiles().collect();
    // Sample physical tiles without replacement. A partial shuffle suffices.
    for i in 0..size {
        let selected = i + rng.below(tiles.len() - i);
        tiles.swap(i, selected);
    }
    TileCounts::from_tiles(&tiles[..size]).expect("sampled hand")
}

fn equivalent_suits(hand: TileCounts, variant: usize) -> TileCounts {
    const PERMUTATIONS: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let permutation = PERMUTATIONS[variant / 2];
    let mut values = *hand.as_array();
    for (i, &amount) in hand.as_array()[..27].iter().enumerate() {
        let rank = if variant & 1 == 0 { i % 9 } else { 8 - i % 9 };
        values[9 * permutation[i / 9] + rank] = amount;
    }
    TileCounts::from_array(values).expect("suit permutation preserves counts")
}

struct Corpus {
    random_13: Vec<TileCounts>,
    random_14: Vec<TileCounts>,
    short: Vec<TileCounts>,
    special: Vec<TileCounts>,
    mixed: Vec<TileCounts>,
    tenpai: Vec<TileCounts>,
}

impl Corpus {
    fn new() -> Self {
        let mut rng = SplitMix64(SEED);
        let random_13 = (0..256)
            .map(|_| random_counts(&mut rng, 13, TileSet::FourPlayer))
            .collect();
        let random_14 = (0..256)
            .map(|_| random_counts(&mut rng, 14, TileSet::FourPlayer))
            .collect();
        let short = (0..128)
            .map(|i| random_counts(&mut rng, [1, 4, 7, 10][i % 4], TileSet::FourPlayer))
            .collect();

        let special = [
            "1122m4455p7788s6z",
            "1122m4455p7788s66z",
            "19m19p19s1234567z",
            "119m19p19s1234567z",
            "119m19p19s123456z",
            "1111m22p33s44556z",
            "1111m22p33s445566z",
        ]
        .into_iter()
        .map(counts)
        .collect();

        let mut mixed = Vec::new();
        let mut tenpai = Vec::new();
        for variant in 0..12 {
            for (expected, pattern) in [
                (0, "123m456p789s46m22p"),
                (1, "123m456p45s78s11z3z"),
                (2, "123m46p13s99m2257z"),
                (3, "13m46p79s1122567z"),
            ] {
                let hand = equivalent_suits(counts(pattern), variant);
                assert_eq!(shanten(&hand, TileSet::FourPlayer), expected, "{pattern}");
                mixed.push(hand);
            }
            for pattern in [
                "123m456p789s46m22p",
                "123456789m4456p",
                "1112345678999m",
                "1112234567999m",
                "1122334455667m",
                "1122m4455p7788s6z",
                "119m19p19s123456z",
            ] {
                let hand = equivalent_suits(counts(pattern), variant);
                assert_eq!(shanten(&hand, TileSet::FourPlayer), 0, "{pattern}");
                tenpai.push(hand);
            }
        }
        rng.shuffle(&mut mixed);
        rng.shuffle(&mut tenpai);
        Self {
            random_13,
            random_14,
            short,
            special,
            mixed,
            tenpai,
        }
    }
}

fn wait_tile_bits(hand: &TileCounts) -> u64 {
    let mut bits = 0;
    for (i, info) in waits(hand).iter().enumerate() {
        if info.is_some() {
            bits |= 1_u64 << i;
        }
    }
    bits
}

// Slot i is the row for discarding TileType i. The mask uses the agreed 34-bit layout.
type DiscardRows = [Option<(i8, u64, u16)>; 34];

fn discard_rows(hand: &TileCounts) -> DiscardRows {
    let mut rows = [None; 34];
    for discard in TileType::all() {
        let mut after = *hand;
        if after.remove(discard).is_none() {
            continue;
        }
        let distance = shanten(&after, TileSet::FourPlayer);
        let effective = ukeire(&after, TileSet::FourPlayer);
        let mut bits = 0;
        let mut total = 0;
        for (i, (&is_effective, &held)) in effective.iter().zip(after.as_array()).enumerate() {
            if is_effective {
                bits |= 1_u64 << i;
                total += u16::from(4 - held);
            }
        }
        rows[discard.index()] = Some((distance, bits, total));
    }
    rows
}

#[derive(Debug, Clone)]
struct AgariCase {
    hand: Hand,
    counts: TileCounts,
    melds: Melds,
    win: Tile,
    context: AgariContext,
}

impl AgariCase {
    fn new(before: &str, win: TileType, method: AgariMethod, chi: Option<TileType>) -> Self {
        let mut copies = [0; 34];
        let mut take = |kind: TileType| {
            let index = &mut copies[kind.index()];
            let tile = kind
                .with_copy(*index)
                .expect("at most four physical copies");
            *index += 1;
            tile
        };

        let tiles: Vec<_> = tile_types(before).into_iter().map(&mut take).collect();
        let hand = Hand::new(tiles).expect("fixture hand");
        let counts = TileCounts::from_hand(&hand).expect("fixture counts");
        let win = take(win);
        let mut melds = Melds::default();
        if let Some(start) = chi {
            melds
                .push(
                    Meld::chi(
                        [take(start), take(start.neighbor(1).unwrap())],
                        take(start.neighbor(2).unwrap()),
                        Seat::WEST,
                    )
                    .expect("valid chi"),
                )
                .expect("fixture chi");
        }
        Self {
            hand,
            counts,
            melds,
            win,
            context: AgariContext {
                mode: GameMode::FourPlayer,
                round_wind: TileType::EAST,
                seat_wind: TileType::SOUTH,
                method,
                riichi: AgariRiichi::None,
                kita: Vec::new(),
                dora_indicators: Vec::new(),
                ura_indicators: Vec::new(),
            },
        }
    }

    fn evaluate(&self, rules: &AgariRules) -> Result<AgariInfo, AgariError> {
        self.query(rules, agari_info)
    }

    fn query<T>(
        &self,
        rules: &AgariRules,
        score: impl FnOnce(&Hand, &Melds, Tile, &AgariContext, &AgariRules) -> T,
    ) -> T {
        score(&self.hand, &self.melds, self.win, &self.context, rules)
    }
}

fn agari_cases(rules: &AgariRules) -> Vec<AgariCase> {
    let bare = "123m456p789s46m22p";
    let mut cases = vec![
        AgariCase::new(bare, TileType::CHUN, AgariMethod::Ron, None),
        AgariCase::new(bare, TileType::MAN_5, AgariMethod::Ron, None),
        AgariCase::new(
            "234s45m456p678s22p",
            TileType::MAN_6,
            AgariMethod::Tsumo,
            None,
        ),
        AgariCase::new("123456789m4456p", TileType::PIN_4, AgariMethod::Ron, None),
        AgariCase::new("1122334455667m", TileType::MAN_7, AgariMethod::Ron, None),
        AgariCase::new("1112345678999m", TileType::MAN_5, AgariMethod::Ron, None),
        AgariCase::new(
            "119m19p19s123456z",
            TileType::CHUN,
            AgariMethod::RobAnkan,
            None,
        ),
        AgariCase::new(
            "45m456p678s22p",
            TileType::MAN_6,
            AgariMethod::Ron,
            Some(TileType::SOU_2),
        ),
        AgariCase::new(bare, TileType::MAN_5, AgariMethod::FirstRon, None),
    ];
    let mut riichi = cases[1].clone();
    riichi.context.riichi = AgariRiichi::Normal { ippatsu: true };
    riichi
        .context
        .dora_indicators
        .push(TileType::MAN_4.with_copy(3).unwrap());
    riichi
        .context
        .ura_indicators
        .push(TileType::PIN_1.with_copy(3).unwrap());
    cases.push(riichi);

    let mut forbidden = cases[2].clone();
    forbidden.context.method = AgariMethod::Rinshan;
    cases.push(forbidden);

    let mut invalid = cases[2].clone();
    invalid.context.dora_indicators.push(invalid.win);
    cases.push(invalid);

    let classes: Vec<_> = cases
        .iter()
        .map(|case| match case.evaluate(rules) {
            Ok(info) => match info.han {
                HanResult::Regular { .. } => "regular",
                HanResult::Yakuman { .. } => "yakuman",
            },
            Err(AgariError::InvalidInput(_)) => "invalid",
            Err(AgariError::NotComplete) => "incomplete",
            Err(AgariError::NoYaku) => "no_yaku",
            Err(AgariError::ForbiddenMethod(_)) => "forbidden",
        })
        .collect();
    assert_eq!(
        classes,
        [
            "incomplete",
            "no_yaku",
            "regular",
            "regular",
            "regular",
            "yakuman",
            "yakuman",
            "regular",
            "regular",
            "regular",
            "forbidden",
            "invalid",
        ]
    );
    cases
}

fn baseline_can_agari(case: &AgariCase, rules: &AgariRules) -> Result<bool, AgariInputError> {
    match case.evaluate(rules) {
        Ok(_) => Ok(true),
        Err(AgariError::InvalidInput(error)) => Err(error),
        Err(AgariError::NotComplete | AgariError::NoYaku | AgariError::ForbiddenMethod(_)) => {
            Ok(false)
        }
    }
}

#[derive(Debug, Default)]
struct Coverage {
    rounds: usize,
    calls: usize,
    kans: usize,
    kita: usize,
    riichi: usize,
    exhaustive: usize,
    agari: usize,
}

impl Coverage {
    fn observe(&mut self, change: &GameChange) {
        match change {
            GameChange::RoundStarted { .. } => self.rounds += 1,
            GameChange::ChiPonEstablished { .. } => self.calls += 1,
            GameChange::KanEstablished { .. } => self.kans += 1,
            GameChange::KitaEstablished { .. } => self.kita += 1,
            GameChange::RiichiEstablished { .. } => self.riichi += 1,
            GameChange::RoundEnded {
                reason: EndReason::ExhaustiveDraw { .. },
                ..
            } => self.exhaustive += 1,
            GameChange::RoundEnded {
                reason: EndReason::Tsumo { .. } | EndReason::Ron { .. },
                ..
            } => {
                self.agari += 1;
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct WindowInput<'a> {
    view: RoundView<'a>,
    id: WindowId,
    source: ResponseSource,
}

fn fresh_discard_window(state: &GameState) -> Option<WindowInput<'_>> {
    let view = state.round_view()?;
    let Phase::Response(phase) = view.phase else {
        return None;
    };
    if !matches!(phase.source, ResponseSource::Discard { .. })
        || phase
            .window
            .slots
            .values()
            .any(|s| matches!(s, ResponseSlot::Locked(_)))
    {
        return None;
    }
    Some(WindowInput {
        view,
        id: phase.window.window_id,
        source: phase.source,
    })
}

struct WindowCorpus {
    seen: usize,
    states: Vec<GameState>,
    rng: SplitMix64,
}

impl WindowCorpus {
    fn new(seed: u64) -> Self {
        Self {
            seen: 0,
            states: Vec::new(),
            rng: SplitMix64(seed),
        }
    }

    fn observe(&mut self, state: &GameState) {
        if fresh_discard_window(state).is_none() {
            return;
        }
        self.seen += 1;
        if self.states.len() < 64 {
            self.states.push(state.clone());
        } else {
            let i = self.rng.below(self.seen);
            if i < self.states.len() {
                self.states[i] = state.clone();
            }
        }
    }
}

struct Trace {
    rules: GameConfig,
    messages: Vec<GameMessage>,
    coverage: Coverage,
}

fn load_trace(
    name: &str,
    fixture: &str,
    inputs: &mut Digest,
    outputs: &mut Digest,
    windows: &mut WindowCorpus,
) -> Trace {
    // Keep the input fingerprint independent of checkout line endings and serde formatting.
    let fixture = fixture.replace("\r\n", "\n");
    let mut lines = fixture.split_inclusive('\n');
    let header = lines.next().expect("fixture has a header");
    inputs.frame(header.as_bytes());
    let LogLine::Header { config: rules } = decode_line(header).expect(name) else {
        panic!("{name}: expected a header");
    };

    let mut engine = Engine::new(rules.clone()).expect(name);
    let mut messages = Vec::new();
    let mut coverage = Coverage::default();
    for (i, line) in lines.enumerate() {
        inputs.frame(line.as_bytes());
        let message_number = i + 1;
        let LogLine::Event(LogEntry::MessageReceived {
            message_id,
            message,
        }) = decode_line(line)
            .unwrap_or_else(|err| panic!("{name}, message {message_number}: {err}"))
        else {
            panic!("{name}: expected input message {message_number}");
        };
        assert_eq!(message_id, MessageId::new(message_number as u64), "{name}");

        windows.observe(engine.state());
        let step = engine.submit(message.clone());
        assert!(
            !matches!(step.status, SubmitStatus::Rejected(_)),
            "{name}: rejected input {message_number} {message:?}: {:?}",
            step.status,
        );
        for change in &step.changes {
            coverage.observe(change);
        }
        let processed = LogEntry::MessageProcessed {
            message_id,
            status: step.status,
            changes: step.changes,
            next: step.next,
        };
        outputs.frame(encode_line(&LogLine::Event(processed)).unwrap().as_bytes());
        messages.push(message);
    }
    assert_eq!(engine.next(), NextStep::Finished, "{name}");
    assert_eq!(coverage.rounds, rules.mode.player_count() * 2, "{name}");
    println!("  {name}: {} messages, {coverage:?}", messages.len());
    Trace {
        rules,
        messages,
        coverage,
    }
}

struct ReplayCorpus {
    traces: Vec<Trace>,
    inputs: Digest,
    outputs: Digest,
}

impl ReplayCorpus {
    fn load(fixtures: &[(&str, &str)], windows: &mut WindowCorpus) -> Self {
        let mut inputs = Digest::new();
        let mut outputs = Digest::new();
        let traces = fixtures
            .iter()
            .map(|&(name, fixture)| load_trace(name, fixture, &mut inputs, &mut outputs, windows))
            .collect();
        Self {
            traces,
            inputs,
            outputs,
        }
    }
}

fn bench_replay(name: &str, replay: ReplayCorpus) {
    let ReplayCorpus {
        traces,
        inputs,
        outputs,
    } = replay;
    let submits: usize = traces.iter().map(|trace| trace.messages.len()).sum();
    let rounds: usize = traces.iter().map(|trace| trace.coverage.rounds).sum();
    let ns_per_submit = measure(name, submits, inputs, outputs, |passes| {
        let mut elapsed = Duration::ZERO;
        for _ in 0..passes {
            for trace in &traces {
                let mut engine = Engine::new(trace.rules.clone()).unwrap();
                let messages = trace.messages.clone();
                let mut messages = messages.into_iter();
                let start = Instant::now();
                for message in messages.by_ref() {
                    let _ = black_box(engine.submit(black_box(message)));
                }
                elapsed += start.elapsed();
                let _ = black_box(engine.state());
            }
        }
        elapsed
    });
    let pass_seconds = ns_per_submit * submits as f64 / 1e9;
    println!(
        "  {name} unit = submit; {submits} submits / {rounds} rounds / {} games per pass; \
         median {:.1} rounds/s, {:.1} games/s",
        traces.len(),
        rounds as f64 / pass_seconds,
        traces.len() as f64 / pass_seconds,
    );
}

fn analysis_rows(counts: &TileCounts, tile_set: TileSet) -> DiscardRows {
    let mut rows = [None; 34];
    for (kind, child) in DiscardAnalysis::new(counts, tile_set)
        .expect("discard corpus")
        .discards()
    {
        rows[kind.index()] = Some((
            child.shanten(),
            child.ukeire_mask().bits(),
            child.theoretical_ukeire_count(),
        ));
    }
    rows
}

fn improvement_corpus(fixture: &str, tile_set: TileSet) -> [Vec<TileCounts>; 4] {
    let mut groups: [Vec<TileCounts>; 4] = std::array::from_fn(|_| Vec::new());
    for line in fixture.lines() {
        let (distance, notation) = line.split_once(' ').expect("shanten and hand notation");
        let distance: usize = distance.parse().expect("fixture shanten");
        let group = groups.get_mut(distance).expect("fixture shanten in 0..=3");
        let hand = counts(notation);
        assert_eq!(hand.total(), 13, "{notation}");
        assert!(
            TileType::all().all(|tile| tile_set.contains_type(tile) || hand.get(tile) == 0),
            "{notation}"
        );
        assert_eq!(
            shanten(&hand, tile_set),
            distance as i8,
            "{tile_set:?} {notation}"
        );
        assert!(!group.contains(&hand), "duplicate fixture hand: {notation}");
        group.push(hand);
    }
    for group in &groups {
        assert_eq!(group.len(), 32);
    }
    groups
}

fn bench_sanma_and_improvements() {
    // Each group contains 32 distinct, fixed 13-tile hands sampled from its legal deck.
    let full = improvement_corpus(
        include_str!("fixtures/improvements-full.txt"),
        TileSet::FourPlayer,
    );
    let sanma = improvement_corpus(
        include_str!("fixtures/improvements-sanma.txt"),
        TileSet::ThreePlayer,
    );
    let mut rng = SplitMix64(SEED ^ 7);
    let random_13: Vec<_> = (0..256)
        .map(|_| random_counts(&mut rng, 13, TileSet::ThreePlayer))
        .collect();
    let random_14: Vec<_> = (0..256)
        .map(|_| random_counts(&mut rng, 14, TileSet::ThreePlayer))
        .collect();
    bench_cases("shanten_random_13_sanma", &random_13, |c| {
        shanten(c, TileSet::ThreePlayer)
    });
    bench_cases("shanten_random_14_sanma", &random_14, |c| {
        shanten(c, TileSet::ThreePlayer)
    });
    bench_cases("waits_tenpai_sanma", &sanma[0], waits);
    bench_cases("ukeire_mask_random_13_sanma", &random_13, |c| {
        ukeire_mask(c, TileSet::ThreePlayer)
    });
    bench_cases("discard_14_analysis_sanma", &random_14[..32], |c| {
        analysis_rows(c, TileSet::ThreePlayer)
    });

    for (label, tile_set, groups) in [
        ("full", TileSet::FourPlayer, full),
        ("sanma", TileSet::ThreePlayer, sanma),
    ] {
        for (distance, hands) in groups.iter().enumerate() {
            let name = format!("improvements_{label}_shanten_{distance}");
            bench_cases(&name, hands, |c| improvements_mask(c, tile_set));
        }
    }
}

fn bench_response_windows(name: &str, windows: &WindowCorpus) {
    let hot: Vec<_> = windows
        .states
        .iter()
        .map(|state| fresh_discard_window(state).unwrap())
        .collect();
    assert!(!hot.is_empty(), "{name}");
    for case in &hot {
        let Phase::Response(phase) = case.view.phase else {
            unreachable!()
        };
        assert_eq!(
            response_window(&case.view, case.id, &case.source).unwrap(),
            phase.window
        );
    }
    println!(
        "  {name}: {} of {} fresh discard windows requiring a response",
        hot.len(),
        windows.seen
    );
    bench_cases(name, &hot, |c| {
        response_window(&c.view, c.id, &c.source).expect("captured discard source")
    });
}

/// Checks every value and the frozen corpus-v1 output fingerprint outside timing.
fn paired<I: Debug, O: Debug + PartialEq>(
    name: &'static str,
    cases: &[I],
    golden: u64,
    baseline: impl Fn(&I) -> O,
    query: impl Fn(&I) -> O,
) {
    let mut checksum = 0xcbf2_9ce4_8422_2325u64;
    for case in cases {
        let result = query(case);
        assert_eq!(result, baseline(case), "{name}, {case:?}");
        let frame = format!("{result:?}");
        for byte in (frame.len() as u64)
            .to_le_bytes()
            .into_iter()
            .chain(frame.bytes())
        {
            checksum = (checksum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    assert_eq!(checksum, golden, "{name} corpus-v1 output checksum");
    bench_cases(name, cases, query);
}

fn main() {
    if cfg!(debug_assertions) {
        eprintln!(
            "algorithm_perf measures optimized builds; use cargo bench --bench algorithm_perf"
        );
        return;
    }

    let hands = Corpus::new();
    let mut scoring = GameConfig::majsoul(GameMode::FourPlayer, GameLength::Hanchan).agari;
    scoring.open_tanyao = true;
    scoring.renhou_mangan = true;
    scoring.kokushi_rob_ankan = true;
    let agari = agari_cases(&scoring);
    println!("algorithm_perf suite v2; seed {SEED:016x}; {SAMPLES} samples; checksums from one untimed pass");
    // These input-only JSONL traces freeze the rules, walls and submitted choices.
    let mut full_windows = WindowCorpus::new(SEED ^ 3);
    let full_replay = ReplayCorpus::load(
        &[
            (
                "kan-riichi-pon",
                include_str!("fixtures/kan-riichi-pon.jsonl"),
            ),
            ("ron", include_str!("fixtures/ron.jsonl")),
        ],
        &mut full_windows,
    );
    let mut sanma_windows = WindowCorpus::new(SEED ^ 5);
    let sanma_replay = ReplayCorpus::load(
        &[("sanma", include_str!("fixtures/sanma.jsonl"))],
        &mut sanma_windows,
    );
    assert!(sanma_replay.traces[0].coverage.kita > 0);

    bench_cases("shanten_random_13", &hands.random_13, |c| {
        shanten(c, TileSet::FourPlayer)
    });
    let mut wide_sample_rng = SplitMix64(SEED ^ 4);
    let wide_sample: Vec<_> = (0..4096)
        .map(|_| random_counts(&mut wide_sample_rng, 13, TileSet::FourPlayer))
        .collect();
    bench_cases("shanten_random_13_wide", &wide_sample, |c| {
        shanten(c, TileSet::FourPlayer)
    });
    bench_cases("shanten_random_14", &hands.random_14, |c| {
        shanten(c, TileSet::FourPlayer)
    });
    bench_cases("shanten_tenpai", &hands.tenpai, |c| {
        shanten(c, TileSet::FourPlayer)
    });
    bench_cases("shanten_special", &hands.special, |c| {
        shanten(c, TileSet::FourPlayer)
    });
    bench_cases("shanten_short_1_4_7_10", &hands.short, |c| {
        shanten(c, TileSet::FourPlayer)
    });

    bench_cases("waits_mixed", &hands.mixed, waits);
    bench_cases("waits_tenpai_and_chinitsu", &hands.tenpai, waits);
    bench_cases("wait_kinds_from_waits_mixed", &hands.mixed, wait_tile_bits);
    bench_cases("ukeire_random_13", &hands.random_13, |c| {
        ukeire(c, TileSet::FourPlayer)
    });
    // Full passes remain affordable on the pre-optimization implementation.
    bench_cases("improvements_random_13", &hands.random_13[..8], |c| {
        improvements(c, TileSet::FourPlayer)
    });
    bench_cases("improvements_tenpai_13", &hands.tenpai[..8], |c| {
        improvements(c, TileSet::FourPlayer)
    });
    bench_cases("discard_14_baseline", &hands.random_14[..32], discard_rows);

    bench_cases("decompose_hand", &agari, |c| {
        decompose_hand(&c.counts, c.win.tile_type())
    });
    bench_cases("agari_info", &agari, |c| c.evaluate(&scoring));
    bench_cases("agari_info_base_points", &agari, |c| {
        c.evaluate(&scoring).map(|info| info.base_points())
    });
    bench_cases("agari_info_can_agari", &agari, |c| {
        baseline_can_agari(c, &scoring)
    });

    paired(
        "wait_mask_mixed",
        &hands.mixed,
        0x7bd5_5391_c9b3_2629,
        wait_tile_bits,
        |c| wait_mask(c).bits(),
    );
    // These pairs compare equal results through APIs that share the mask implementation.
    paired(
        "ukeire_mask_random_13",
        &hands.random_13,
        0xe73d_9b9e_3235_f495,
        |c| ukeire(c, TileSet::FourPlayer),
        |c| ukeire_mask(c, TileSet::FourPlayer).to_bool_array(),
    );
    paired(
        "improvements_mask_random_13",
        &hands.random_13[..8],
        0xa41f_621f_0395_e09d,
        |c| improvements(c, TileSet::FourPlayer),
        |c| improvements_mask(c, TileSet::FourPlayer).to_bool_array(),
    );
    paired(
        "improvements_mask_tenpai_13",
        &hands.tenpai[..8],
        0x0de8_ed07_5d8a_f1f3,
        |c| improvements(c, TileSet::FourPlayer),
        |c| improvements_mask(c, TileSet::FourPlayer).to_bool_array(),
    );
    paired(
        "discard_14_analysis",
        &hands.random_14[..32],
        0x50a4_4186_6739_6194,
        discard_rows,
        |c| analysis_rows(c, TileSet::FourPlayer),
    );
    paired(
        "agari_base_points",
        &agari,
        0xd60d_9da8_37af_0f7c,
        |c| c.evaluate(&scoring).map(|info| info.base_points()),
        |c| c.query(&scoring, agari_base_points),
    );
    paired(
        "can_agari",
        &agari,
        0x2dca_47c5_7fde_3cd3,
        |c| baseline_can_agari(c, &scoring),
        |c| c.query(&scoring, can_agari),
    );

    bench_sanma_and_improvements();
    bench_response_windows("response_window_hot", &full_windows);
    bench_response_windows("response_window_hot_sanma", &sanma_windows);
    bench_replay("engine_replay", full_replay);
    bench_replay("engine_replay_sanma", sanma_replay);
}
