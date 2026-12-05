//! Tests of the pure accounting model, for the task oracle of
//! records/plans/reconciled-measurement.md. They check every small interval
//! exhaustively, permute the operations, and compare seeded random
//! operations with a reference that counts single bytes.

use std::collections::{BTreeMap, HashMap, HashSet};

use suds_core::accounting::{Aggregate, Contribution, Error, Model, ObjectId};

/// The units that a test applies beside the model, by their keys.
type Units = BTreeMap<String, Vec<Contribution>>;

fn range(space: u64, start: u64, length: u64) -> Contribution {
    Contribution::Range {
        space,
        start,
        length,
    }
}

fn object(filesystem: u64, inode: u64, bytes: u64) -> Contribution {
    Contribution::Object {
        id: ObjectId { filesystem, inode },
        bytes,
    }
}

fn exclusive(bytes: u64) -> Contribution {
    Contribution::Exclusive { bytes }
}

fn unknown(bytes: u64) -> Contribution {
    Contribution::Unknown { bytes }
}

/// The aggregate by a second method, which shares no step with the model.
/// The method marks every byte of every range in a set and sums in 128
/// bits, so it serves small coordinates alone.
fn reference(units: &Units) -> Result<Aggregate, Error> {
    let mut exclusive_bytes = 0_u128;
    let mut unknown_bytes = 0_u128;
    let mut sizes: HashMap<ObjectId, HashSet<u64>> = HashMap::new();
    let mut covered: HashSet<(u64, u64)> = HashSet::new();
    for contributions in units.values() {
        for contribution in contributions {
            match *contribution {
                Contribution::Exclusive { bytes } => exclusive_bytes += u128::from(bytes),
                Contribution::Unknown { bytes } => unknown_bytes += u128::from(bytes),
                Contribution::Object { id, bytes } => {
                    sizes.entry(id).or_default().insert(bytes);
                }
                Contribution::Range {
                    space,
                    start,
                    length,
                } => {
                    for offset in 0..length {
                        covered.insert((space, start + offset));
                    }
                }
            }
        }
    }
    let conflict = sizes
        .iter()
        .filter(|(_, seen)| seen.len() > 1)
        .map(|(id, _)| *id)
        .min();
    if let Some(id) = conflict {
        return Err(Error::ConflictingObject { id });
    }
    let object_bytes: u128 = sizes
        .values()
        .flat_map(|seen| seen.iter())
        .map(|bytes| u128::from(*bytes))
        .sum();
    let narrow = |bytes: u128| u64::try_from(bytes).map_err(|_| Error::Overflow);
    Ok(Aggregate {
        exclusive_bytes: narrow(exclusive_bytes)?,
        object_bytes: narrow(object_bytes)?,
        range_bytes: narrow(covered.len() as u128)?,
        unknown_bytes: narrow(unknown_bytes)?,
    })
}

/// A model that holds `units`, inserted in the order of their keys.
fn model_of(units: &Units) -> Model {
    let mut model = Model::new();
    for (key, contributions) in units {
        model.insert(key, contributions).unwrap();
    }
    model
}

/// Every range that lies within the first `width` bytes of a space.
fn intervals(width: u64) -> Vec<(u64, u64)> {
    let mut all = Vec::new();
    for start in 0..width {
        for length in 1..=width - start {
            all.push((start, length));
        }
    }
    all
}

/// The bytes of `interval`, one bit for each.
fn mask(interval: (u64, u64)) -> u32 {
    let (start, length) = interval;
    (((1_u64 << length) - 1) << start) as u32
}

/// Every order of the numbers below `count`.
fn orders(count: usize) -> Vec<Vec<usize>> {
    fn extend(prefix: &mut Vec<usize>, count: usize, all: &mut Vec<Vec<usize>>) {
        if prefix.len() == count {
            all.push(prefix.clone());
            return;
        }
        for next in 0..count {
            if !prefix.contains(&next) {
                prefix.push(next);
                extend(prefix, count, all);
                prefix.pop();
            }
        }
    }
    let mut all = Vec::new();
    extend(&mut Vec::new(), count, &mut all);
    all
}

/// A sequence of numbers that one seed fixes, by the SplitMix64 step.
struct Sequence(u64);

impl Sequence {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    /// A contribution of small coordinates. One object in four takes a
    /// second size, so some states hold a conflict.
    fn contribution(&mut self) -> Contribution {
        match self.below(4) {
            0 => exclusive(self.below(64)),
            1 => unknown(self.below(64)),
            2 => {
                let inode = self.below(6);
                let odd_size = u64::from(self.below(4) == 0);
                object(self.below(2), inode, 8 * (inode + 1) + odd_size)
            }
            _ => {
                let start = self.below(24);
                range(self.below(2), start, 1 + self.below(24 - start))
            }
        }
    }

    fn contributions(&mut self) -> Vec<Contribution> {
        let count = self.below(5);
        (0..count).map(|_| self.contribution()).collect()
    }
}

#[test]
fn every_triple_of_small_ranges_counts_its_union() {
    let all = intervals(6);
    assert_eq!(all.len(), 21);
    for first in &all {
        for second in &all {
            for third in &all {
                let ranges = [*first, *second, *third];
                let masks = ranges.map(mask);
                let mut apart = Model::new();
                for (index, (start, length)) in ranges.iter().enumerate() {
                    let key = format!("unit-{index}");
                    apart.insert(&key, &[range(1, *start, *length)]).unwrap();
                }
                let union = masks[0] | masks[1] | masks[2];
                assert_eq!(
                    apart.aggregate().unwrap().range_bytes,
                    u64::from(union.count_ones()),
                    "{ranges:?} in three units"
                );

                let together: Vec<Contribution> = ranges
                    .iter()
                    .map(|(start, length)| range(1, *start, *length))
                    .collect();
                let mut one = Model::new();
                one.insert("unit", &together).unwrap();
                assert_eq!(
                    one.aggregate().unwrap().range_bytes,
                    u64::from(union.count_ones()),
                    "{ranges:?} in one unit"
                );

                for removed in 0..3 {
                    let mut rest = apart.clone();
                    rest.remove(&format!("unit-{removed}")).unwrap();
                    let kept = (0..3)
                        .filter(|index| *index != removed)
                        .fold(0_u32, |bits, index| bits | masks[index]);
                    assert_eq!(
                        rest.aggregate().unwrap().range_bytes,
                        u64::from(kept.count_ones()),
                        "{ranges:?} without unit {removed}"
                    );
                }
            }
        }
    }
}

#[test]
fn ranges_of_two_spaces_never_merge() {
    let all = intervals(6);
    for first in &all {
        for second in &all {
            let mut model = Model::new();
            model.insert("a", &[range(1, first.0, first.1)]).unwrap();
            model.insert("b", &[range(2, second.0, second.1)]).unwrap();
            assert_eq!(
                model.aggregate().unwrap().range_bytes,
                first.1 + second.1,
                "{first:?} and {second:?}"
            );
        }
    }
}

/// Five units that share an object, share ranges, and hold bytes of their
/// own.
fn mixed_units() -> Vec<(String, Vec<Contribution>)> {
    vec![
        (
            "checkout-a".to_owned(),
            vec![exclusive(100), object(1, 7, 40), range(1, 0, 16)],
        ),
        (
            "checkout-b".to_owned(),
            vec![exclusive(30), object(1, 7, 40), range(1, 8, 16)],
        ),
        (
            "store".to_owned(),
            vec![object(1, 9, 5), object(2, 7, 11), range(2, 0, 4)],
        ),
        ("machine".to_owned(), vec![unknown(64), range(1, 30, 2)]),
        ("empty".to_owned(), Vec::new()),
    ]
}

#[test]
fn every_order_of_insertion_gives_one_aggregate() {
    let units = mixed_units();
    let expected = Aggregate {
        exclusive_bytes: 130,
        object_bytes: 56,
        range_bytes: 30,
        unknown_bytes: 64,
    };
    let sorted: Units = units.iter().cloned().collect();
    assert_eq!(reference(&sorted), Ok(expected));
    for order in orders(units.len()) {
        let mut model = Model::new();
        for index in &order {
            let (key, contributions) = &units[*index];
            model.insert(key, contributions).unwrap();
        }
        assert_eq!(model.aggregate(), Ok(expected), "{order:?}");
        assert_eq!(model, model_of(&sorted), "{order:?}");
        assert_eq!(model.aggregate().unwrap().established_bytes(), Ok(216));
    }
}

#[test]
fn every_order_of_replacement_and_removal_gives_one_aggregate() {
    let units = mixed_units();
    let stale = [exclusive(999), object(1, 7, 40), range(1, 0, 64)];
    let mut expected_units: Units = units.iter().cloned().collect();
    expected_units.remove("store");
    let expected = reference(&expected_units).unwrap();
    for order in orders(units.len()) {
        let mut model = Model::new();
        for (key, _) in &units {
            model.insert(key, &stale).unwrap();
        }
        for index in &order {
            let (key, contributions) = &units[*index];
            if key == "store" {
                model.remove(key).unwrap();
            } else {
                model.replace(key, contributions).unwrap();
            }
        }
        assert_eq!(model.aggregate(), Ok(expected), "{order:?}");
    }
}

#[test]
fn a_replayed_replacement_changes_nothing() {
    let units: Units = mixed_units().into_iter().collect();
    let mut model = model_of(&units);
    let before = model.clone();
    for (key, contributions) in &units {
        model.replace(key, contributions).unwrap();
        model.replace(key, contributions).unwrap();
    }
    assert_eq!(model, before);
    assert_eq!(model.aggregate(), before.aggregate());
}

#[test]
fn an_insertion_and_its_removal_restore_the_model() {
    let units: Units = mixed_units().into_iter().collect();
    let mut model = model_of(&units);
    let before = model.clone();
    let added = [exclusive(5), object(1, 7, 40), range(1, 4, 40)];
    model.insert("added", &added).unwrap();
    assert_ne!(model.aggregate(), before.aggregate());
    model.remove("added").unwrap();
    assert_eq!(model, before);

    model.replace("checkout-a", &added).unwrap();
    model.replace("checkout-a", &units["checkout-a"]).unwrap();
    assert_eq!(model, before);
}

#[test]
fn a_shared_contribution_leaves_with_its_last_reference() {
    let clone = [object(1, 7, 40), range(1, 0, 16)];
    for first_removed in ["first", "last"] {
        let mut model = Model::new();
        model.insert("first", &clone).unwrap();
        model.insert("last", &clone).unwrap();
        let shared = Aggregate {
            exclusive_bytes: 0,
            object_bytes: 40,
            range_bytes: 16,
            unknown_bytes: 0,
        };
        assert_eq!(model.aggregate(), Ok(shared));

        model.remove(first_removed).unwrap();
        assert_eq!(model.aggregate(), Ok(shared), "after {first_removed}");

        let other = if first_removed == "first" {
            "last"
        } else {
            "first"
        };
        model.remove(other).unwrap();
        let nothing = Aggregate {
            exclusive_bytes: 0,
            object_bytes: 0,
            range_bytes: 0,
            unknown_bytes: 0,
        };
        assert_eq!(model.aggregate(), Ok(nothing));
    }
}

#[test]
fn a_clone_that_diverges_keeps_the_bytes_that_stay_shared() {
    let mut model = Model::new();
    model.insert("source", &[range(1, 0, 16)]).unwrap();
    model.insert("clone", &[range(1, 0, 16)]).unwrap();
    assert_eq!(model.aggregate().unwrap().range_bytes, 16);

    let diverged = [range(1, 0, 8), range(1, 100, 8)];
    model.replace("clone", &diverged).unwrap();
    assert_eq!(model.aggregate().unwrap().range_bytes, 24);

    model.remove("source").unwrap();
    assert_eq!(model.aggregate().unwrap().range_bytes, 16);
}

#[test]
fn unknown_bytes_stay_apart_from_every_other_figure() {
    let mut model = Model::new();
    model.insert("a", &[exclusive(10), unknown(7)]).unwrap();
    model.insert("b", &[unknown(5)]).unwrap();
    let aggregate = model.aggregate().unwrap();
    assert_eq!(aggregate.exclusive_bytes, 10);
    assert_eq!(aggregate.unknown_bytes, 12);
    assert_eq!(aggregate.established_bytes(), Ok(10));
}

#[test]
fn an_object_counts_once_within_a_unit_and_across_units() {
    let mut model = Model::new();
    let twice = [object(1, 7, 40), object(1, 7, 40)];
    model.insert("a", &twice).unwrap();
    model.insert("b", &[object(1, 7, 40)]).unwrap();
    model.insert("c", &[object(2, 7, 40)]).unwrap();
    assert_eq!(model.aggregate().unwrap().object_bytes, 80);
}

#[test]
fn two_sizes_of_one_object_yield_no_aggregate() {
    let mut model = Model::new();
    model.insert("a", &[object(1, 9, 40)]).unwrap();
    model.insert("b", &[object(1, 9, 41)]).unwrap();
    model.insert("c", &[object(1, 3, 1)]).unwrap();
    model.insert("d", &[object(1, 3, 2)]).unwrap();
    let least = ObjectId {
        filesystem: 1,
        inode: 3,
    };
    assert_eq!(
        model.aggregate(),
        Err(Error::ConflictingObject { id: least })
    );

    model.replace("d", &[object(1, 3, 1)]).unwrap();
    let other = ObjectId {
        filesystem: 1,
        inode: 9,
    };
    assert_eq!(
        model.aggregate(),
        Err(Error::ConflictingObject { id: other })
    );

    model.replace("a", &[object(1, 9, 41)]).unwrap();
    assert_eq!(model.aggregate().unwrap().object_bytes, 42);
}

#[test]
fn a_conflict_takes_precedence_over_an_overflow() {
    let mut model = Model::new();
    let both = [exclusive(u64::MAX), object(1, 3, 1)];
    model.insert("a", &both).unwrap();
    model.insert("b", &[exclusive(1), object(1, 3, 2)]).unwrap();
    let id = ObjectId {
        filesystem: 1,
        inode: 3,
    };
    assert_eq!(model.aggregate(), Err(Error::ConflictingObject { id }));
}

#[test]
fn a_sum_beyond_a_u64_yields_no_aggregate() {
    let cases: [[Contribution; 2]; 4] = [
        [exclusive(u64::MAX), exclusive(1)],
        [unknown(u64::MAX), unknown(1)],
        [object(1, 1, u64::MAX), object(1, 2, 1)],
        [range(1, 0, u64::MAX), range(2, 0, 1)],
    ];
    for case in cases {
        let mut model = Model::new();
        model.insert("a", &case[..1]).unwrap();
        assert!(model.aggregate().is_ok(), "{case:?}");
        model.insert("b", &case[1..]).unwrap();
        assert_eq!(model.aggregate(), Err(Error::Overflow), "{case:?}");
        model.remove("b").unwrap();
        assert!(model.aggregate().is_ok(), "{case:?}");
    }
}

#[test]
fn the_established_bytes_refuse_a_sum_beyond_a_u64() {
    let mut model = Model::new();
    let large = [exclusive(u64::MAX), object(1, 1, 1), unknown(u64::MAX)];
    model.insert("a", &large).unwrap();
    let aggregate = model.aggregate().unwrap();
    assert_eq!(aggregate.established_bytes(), Err(Error::Overflow));
}

#[test]
fn the_last_bytes_of_a_space_count() {
    let mut model = Model::new();
    model.insert("a", &[range(1, u64::MAX - 4, 4)]).unwrap();
    model.insert("b", &[range(1, u64::MAX - 6, 4)]).unwrap();
    model.insert("c", &[range(1, 0, 1)]).unwrap();
    assert_eq!(model.aggregate().unwrap().range_bytes, 7);
}

#[test]
fn a_malformed_operation_changes_nothing() {
    let units: Units = mixed_units().into_iter().collect();
    let mut model = model_of(&units);
    let before = model.clone();
    let good = [exclusive(1)];

    assert_eq!(model.insert("", &good), Err(Error::EmptyKey));
    assert_eq!(model.replace("", &good), Err(Error::EmptyKey));
    assert_eq!(model.insert("store", &good), Err(Error::DuplicateUnit));
    assert_eq!(model.replace("absent", &good), Err(Error::MissingUnit));
    assert_eq!(model.remove("absent"), Err(Error::MissingUnit));
    assert_eq!(model.remove(""), Err(Error::MissingUnit));

    let empty = [exclusive(1), range(3, 9, 0)];
    let refused = Error::EmptyRange { space: 3, start: 9 };
    assert_eq!(model.insert("new", &empty), Err(refused));
    assert_eq!(model.replace("store", &empty), Err(refused));

    let beyond = [range(3, u64::MAX, 1)];
    let refused = Error::RangeOverflow {
        space: 3,
        start: u64::MAX,
        length: 1,
    };
    assert_eq!(model.insert("new", &beyond), Err(refused));
    assert_eq!(model.replace("store", &beyond), Err(refused));
    let beyond = [range(3, 2, u64::MAX)];
    assert!(model.insert("new", &beyond).is_err());

    assert_eq!(model, before);
    assert!(!model.contains("new"));
    assert_eq!(model.unit_count(), units.len());
}

#[test]
fn a_unit_without_contributions_differs_from_an_absent_unit() {
    let mut model = Model::new();
    model.insert("empty", &[]).unwrap();
    assert!(model.contains("empty"));
    assert_eq!(model.unit_count(), 1);
    assert_eq!(model.insert("empty", &[]), Err(Error::DuplicateUnit));
    model.replace("empty", &[exclusive(3)]).unwrap();
    assert_eq!(model.aggregate().unwrap().exclusive_bytes, 3);
}

#[test]
fn seeded_random_operations_match_the_reference() {
    let keys = ["a", "b", "c", "d", "e", "f"];
    let mut conflicts = 0_u32;
    let mut aggregates = 0_u32;
    for seed in 0..200_u64 {
        let mut sequence = Sequence(seed);
        let mut model = Model::new();
        let mut units = Units::new();
        for step in 0..120 {
            let key = keys[sequence.below(keys.len() as u64) as usize];
            let held = units.contains_key(key);
            match sequence.below(3) {
                0 => {
                    let contributions = sequence.contributions();
                    let result = model.insert(key, &contributions);
                    if held {
                        assert_eq!(result, Err(Error::DuplicateUnit));
                    } else {
                        assert_eq!(result, Ok(()));
                        units.insert(key.to_owned(), contributions);
                    }
                }
                1 => {
                    let contributions = sequence.contributions();
                    let result = model.replace(key, &contributions);
                    if held {
                        assert_eq!(result, Ok(()));
                        units.insert(key.to_owned(), contributions);
                    } else {
                        assert_eq!(result, Err(Error::MissingUnit));
                    }
                }
                _ => {
                    let result = model.remove(key);
                    if held {
                        assert_eq!(result, Ok(()));
                        units.remove(key);
                    } else {
                        assert_eq!(result, Err(Error::MissingUnit));
                    }
                }
            }
            let expected = reference(&units);
            assert_eq!(model.aggregate(), expected, "seed {seed}, step {step}");
            assert_eq!(model, model_of(&units), "seed {seed}, step {step}");
            match expected {
                Ok(_) => aggregates += 1,
                Err(_) => conflicts += 1,
            }
        }
    }
    assert!(conflicts > 500, "{conflicts} states held a conflict");
    assert!(aggregates > 1_000, "{aggregates} states held an aggregate");
}
