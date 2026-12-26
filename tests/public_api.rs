use riichi_mahjong::core::{GameMode, Seat};

#[test]
fn checked_shanten_preserves_complete_and_tenpai_values() {
    use riichi_mahjong::algorithm::{shanten, shanten_breakdown, try_shanten, TileCounts};
    use riichi_mahjong::core::TileSet;
    for set in [TileSet::ThreePlayer, TileSet::FourPlayer] {
        assert_eq!(try_shanten(&TileCounts::default(), set), None);
        for (text, expected) in [
            ("123p", None),
            ("123p4s", Some(0)),
            ("123p44s", Some(-1)),
            ("1122334455667p", Some(0)),
            ("19m19p19s12345677z", Some(-1)),
            ("123m4s", (set == TileSet::FourPlayer).then_some(0)),
        ] {
            let counts = text.parse().unwrap();
            assert_eq!(try_shanten(&counts, set), expected, "{set:?} {text}");
            assert_eq!(shanten(&counts, set), expected.unwrap_or(i8::MAX));
            assert_eq!(
                shanten_breakdown(&counts, set).map(|b| b.minimum()),
                expected
            );
        }
    }
}

#[test]
fn preset_iterators_match_the_existing_arrays_in_both_directions() {
    use riichi_mahjong::rules::{FourPlayerPreset, RulePreset, ThreePlayerPreset};
    let four = FourPlayerPreset::all();
    let three = ThreePlayerPreset::all();
    assert_eq!(four.len(), FourPlayerPreset::ALL.len());
    assert_eq!(three.len(), ThreePlayerPreset::ALL.len());
    assert!(four.eq(FourPlayerPreset::ALL));
    assert!(three.eq(ThreePlayerPreset::ALL));
    let presets = FourPlayerPreset::ALL
        .into_iter()
        .map(RulePreset::FourPlayer)
        .chain(
            ThreePlayerPreset::ALL
                .into_iter()
                .map(RulePreset::ThreePlayer),
        );
    assert!(RulePreset::all().eq(presets.clone()));
    assert!(RulePreset::all().rev().eq(presets.rev()));
}

#[test]
fn checked_seat_operations_validate_both_operands() {
    for mode in [GameMode::ThreePlayer, GameMode::FourPlayer] {
        for &seat in GameMode::FourPlayer.seats() {
            let active = mode.contains_seat(seat);
            assert_eq!(seat.try_next_in(mode), active.then(|| seat.next_in(mode)));
            assert_eq!(seat.try_prev_in(mode), active.then(|| seat.prev_in(mode)));
            assert_eq!(
                mode.try_opponents_in_order(seat),
                active.then(|| mode.opponents_in_order(seat))
            );
            for &other in GameMode::FourPlayer.seats() {
                let both = active && mode.contains_seat(other);
                assert_eq!(
                    seat.try_distance_from_in(other, mode),
                    both.then(|| seat.distance_from_in(other, mode))
                );
                assert_eq!(
                    seat.try_seat_wind_in(other, mode),
                    both.then(|| seat.seat_wind_in(other, mode))
                );
            }
        }
    }
}

#[test]
fn inactive_seats_never_wrap_to_valid_seats() {
    use std::panic::catch_unwind;
    let mode = GameMode::ThreePlayer;
    assert!(catch_unwind(|| Seat::NORTH.next_in(mode)).is_err());
    assert!(catch_unwind(|| Seat::NORTH.prev_in(mode)).is_err());
    assert!(catch_unwind(|| Seat::EAST.distance_from_in(Seat::NORTH, mode)).is_err());
    assert!(catch_unwind(|| Seat::NORTH.seat_wind_in(Seat::EAST, mode)).is_err());
    assert!(catch_unwind(|| mode.opponents_in_order(Seat::NORTH)).is_err());
}

#[cfg(feature = "runner")]
#[test]
fn runner_config_validates_without_a_runtime() {
    use riichi_mahjong::runner::{RunnerConfig, RunnerError};
    use tokio::sync::Semaphore;

    let defaults = RunnerConfig::default();
    assert_eq!(defaults.validate(), Ok(()));
    for capacity in [1, Semaphore::MAX_PERMITS] {
        let config = RunnerConfig {
            command_capacity: capacity,
            subscriber_capacity: capacity,
            storage_attempts: 1,
        };
        assert_eq!(config.validate(), Ok(()));
    }
    for capacity in [0, Semaphore::MAX_PERMITS + 1] {
        let command = RunnerConfig {
            command_capacity: capacity,
            ..defaults
        };
        let subscriber = RunnerConfig {
            subscriber_capacity: capacity,
            ..defaults
        };
        assert!(matches!(
            command.validate(),
            Err(RunnerError::InvalidConfig(_))
        ));
        assert!(matches!(
            subscriber.validate(),
            Err(RunnerError::InvalidConfig(_))
        ));
    }
    let no_attempts = RunnerConfig {
        storage_attempts: 0,
        ..defaults
    };
    assert!(matches!(
        no_attempts.validate(),
        Err(RunnerError::InvalidConfig(_))
    ));
}

#[cfg(feature = "record")]
mod records {
    use super::*;
    use riichi_mahjong::{
        core::TileType,
        engine::{GameChange, TrackerError},
        record::{Record, RecordError, VerificationError},
        rules::{GameConfig, GameLength},
        trace::{try_project_changes, EngineLog, LogError},
    };
    use std::error::Error;

    #[test]
    fn projection_checks_seats_even_without_an_opening() {
        let mode = GameMode::ThreePlayer;
        let reveal = [GameChange::DoraIndicatorRevealed {
            dora_indicator: TileType::EAST.with_copy(0).unwrap(),
        }];
        for batch in [&reveal[..], &[]] {
            assert_eq!(
                try_project_changes(batch, Seat::NORTH, mode),
                Err(LogError::InvalidSeat(Seat::NORTH))
            );
            assert_eq!(
                try_project_changes(batch, Seat::NORTH, GameMode::FourPlayer)
                    .unwrap()
                    .len(),
                batch.len()
            );
        }
        let private = [GameChange::FuritenChanged {
            seat: Seat::EAST,
            furiten: Default::default(),
        }];
        assert!(try_project_changes(&private, Seat::WEST, mode)
            .unwrap()
            .is_empty());
        assert_eq!(
            try_project_changes(&private, Seat::EAST, mode)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn record_errors_preserve_seat_position_and_sources() {
        let mut config = GameConfig::majsoul(GameMode::ThreePlayer, GameLength::Tonpuu);
        assert_eq!(
            Record::for_seat(config.clone(), Seat::NORTH),
            Err(RecordError::InvalidSeat(Seat::NORTH))
        );
        let record = Record::for_seat(config.clone(), Seat::WEST).unwrap();
        assert_eq!(
            record.project(Seat::SOUTH),
            Err(RecordError::InvalidSeat(Seat::SOUTH))
        );
        assert_eq!(
            record.view_at(1, Seat::WEST),
            Err(RecordError::PositionOutOfBounds {
                requested: 1,
                len: 0
            })
        );
        let failure = record.audit_verified(None).unwrap_err();
        assert!(matches!(failure, VerificationError::Inconclusive(_)));
        assert_eq!(failure.report(), Some(&record.audit(None).unwrap()));

        config.play.abortive_draw.four_riichi = true;
        let broken = Record::new(config.clone());
        for error in [
            broken.view_for(Seat::WEST).unwrap_err(),
            broken.audit(None).unwrap_err(),
        ] {
            assert!(matches!(
                error,
                RecordError::Tracker(TrackerError::InvalidRules(_))
            ));
            assert!(error.source().unwrap().is::<TrackerError>());
        }
        let error = EngineLog::new(config).to_record().unwrap_err();
        assert!(matches!(error, RecordError::Log(_)));
        assert!(error.source().unwrap().is::<LogError>());
    }
}
