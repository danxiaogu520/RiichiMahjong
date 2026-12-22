use super::{CoreError, MeldRef, Tile};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscardKind {
    Tsumogiri,
    Tedashi,
    /// The source did not establish whether the discard was drawn this turn.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discard {
    pub tile: Tile,
    pub kind: DiscardKind,
    #[serde(deserialize_with = "Option::<MeldRef>::deserialize")]
    pub called_by: Option<MeldRef>,
}

/// A player's discard river. Called discards remain in place at their original indices.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Discard>")]
pub struct Discards(Vec<Discard>);

impl Discards {
    pub fn new(discards: Vec<Discard>) -> Result<Self, CoreError> {
        let mut history = Self(Vec::with_capacity(discards.len()));
        for discard in discards {
            history.push(discard)?;
        }
        Ok(history)
    }

    pub fn as_slice(&self) -> &[Discard] {
        &self.0
    }

    pub fn get(&self, discard_index: usize) -> Option<&Discard> {
        self.0.get(discard_index)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn push(&mut self, discard: Discard) -> Result<usize, CoreError> {
        if self.0.iter().any(|previous| previous.tile == discard.tile) {
            return Err(CoreError::DuplicateTile(discard.tile));
        }
        if let Some(meld_ref) = discard.called_by {
            self.check_meld_ref(meld_ref)?;
        }
        let discard_index = self.len();
        self.0.push(discard);
        Ok(discard_index)
    }

    pub fn mark_called(
        &mut self,
        discard_index: usize,
        meld_ref: MeldRef,
    ) -> Result<(), CoreError> {
        let discard = self
            .get(discard_index)
            .ok_or(CoreError::InvalidDiscardIndex(discard_index))?;
        if discard.called_by.is_some() {
            return Err(CoreError::DiscardAlreadyCalled(discard_index));
        }
        self.check_meld_ref(meld_ref)?;
        self.0[discard_index].called_by = Some(meld_ref);
        Ok(())
    }

    fn check_meld_ref(&self, meld_ref: MeldRef) -> Result<(), CoreError> {
        meld_ref.validate()?;
        if self
            .0
            .iter()
            .any(|discard| discard.called_by == Some(meld_ref))
        {
            Err(CoreError::MeldAlreadyReferenced(meld_ref))
        } else {
            Ok(())
        }
    }
}

impl TryFrom<Vec<Discard>> for Discards {
    type Error = CoreError;

    fn try_from(discards: Vec<Discard>) -> Result<Self, Self::Error> {
        Self::new(discards)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::{assert_round_trip, tile};
    use crate::core::{Seat, TileType};

    fn discard(copy: u8) -> Discard {
        Discard {
            tile: tile(TileType::PIN_5, copy),
            kind: DiscardKind::Tedashi,
            called_by: None,
        }
    }

    #[test]
    fn preserves_history_and_locks_the_called_reference() {
        let mut history = Discards::default();
        assert!(history.is_empty());
        let first = discard(2);
        let second = Discard {
            kind: DiscardKind::Tsumogiri,
            ..discard(0)
        };
        assert_eq!(history.push(first), Ok(0));
        assert_eq!(history.push(second), Ok(1));
        let reference = MeldRef::new(Seat::NORTH, 1).expect("valid reference");
        history.mark_called(0, reference).expect("first call");
        let before = history.clone();

        assert_eq!(
            history.mark_called(0, reference),
            Err(CoreError::DiscardAlreadyCalled(0))
        );
        assert_eq!(
            history.mark_called(1, reference),
            Err(CoreError::MeldAlreadyReferenced(reference))
        );
        assert_eq!(
            history.mark_called(2, reference),
            Err(CoreError::InvalidDiscardIndex(2))
        );
        assert_eq!(
            history.push(first),
            Err(CoreError::DuplicateTile(first.tile))
        );
        assert_eq!(history, before);
        assert_eq!(
            history.as_slice()[0],
            Discard {
                called_by: Some(reference),
                ..first
            }
        );
        assert_eq!(history.get(1), Some(&second));
        assert_round_trip(&history);
    }

    #[test]
    fn validates_references_on_push_and_update() {
        let invalid = MeldRef {
            seat: Seat::SOUTH,
            meld_index: 4,
        };
        let mut history = Discards::default();
        assert_eq!(
            history.push(Discard {
                called_by: Some(invalid),
                ..discard(0)
            }),
            Err(CoreError::InvalidMeldIndex(4))
        );
        assert!(history.is_empty());
        history.push(discard(0)).expect("valid discard");
        assert_eq!(
            history.mark_called(0, invalid),
            Err(CoreError::InvalidMeldIndex(4))
        );
        assert_eq!(history.get(0), Some(&discard(0)));
    }

    #[test]
    fn serde_rejects_bad_history_and_keeps_explicit_null() {
        let item = discard(0);
        let json = serde_json::to_string(&item).expect("serialize discard");
        assert_eq!(json, r#"{"tile":52,"kind":"tedashi","called_by":null}"#);
        assert_round_trip(&item);
        let repeated = serde_json::to_string(&[item, item]).expect("serialize repeated tile");
        assert!(serde_json::from_str::<Discards>(&repeated).is_err());

        for json in [
            r#"{"tile":0,"kind":"tedashi"}"#,
            r#"{"tile":0,"kind":"Tedashi","called_by":null}"#,
            r#"{"tile":0,"kind":"tedashi","called_by":{"seat":27,"meld_index":4}}"#,
            r#"{"tile":136,"kind":"tedashi","called_by":null}"#,
            r#"{"tile":0,"kind":"tedashi","called_by":null,"extra":1}"#,
        ] {
            assert!(serde_json::from_str::<Discard>(json).is_err(), "{json}");
        }
        let reference = MeldRef::new(Seat::WEST, 0).expect("valid reference");
        let same_source = [
            Discard {
                called_by: Some(reference),
                ..discard(0)
            },
            Discard {
                called_by: Some(reference),
                ..discard(1)
            },
        ];
        let json = serde_json::to_string(&same_source).expect("serialize conflicting references");
        assert!(serde_json::from_str::<Discards>(&json).is_err());
    }
}
