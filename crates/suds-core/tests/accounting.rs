//! Tests of the reference calculation of the arena's accounting, for the
//! task accounting-model of records/plans/reconciled-measurement.md. They
//! check every small extent exhaustively, permute the operations, and compare
//! seeded random operations with a second calculation that counts bytes.

#[path = "support/accounting.rs"]
mod accounting;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use accounting::{
    Allocation, Bounds, Conflict, Contribution, Domain, Equivalence, Error, Extent, Namespace,
    ObjectId, Observation, Reference, Stamp,
};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

fn id(namespace: u64, inode: u64) -> ObjectId {
    ObjectId {
        namespace: Namespace(namespace),
        inode,
    }
}

fn stamp(seconds: i64) -> Stamp {
    Stamp {
        seconds,
        nanoseconds: 0,
    }
}

fn allocation(domain: u64) -> Allocation {
    Allocation {
        domain: Domain(domain),
        unshared_bytes: 0,
        extents: Vec::new(),
        equivalence: None,
        unestablished_bytes: 0,
    }
}

fn object(id: ObjectId, allocation: Allocation) -> Contribution {
    Contribution::Object(Observation {
        id,
        changed: stamp(1),
        allocation,
    })
}

fn alone(id: ObjectId, bytes: u64) -> Contribution {
    object(
        id,
        Allocation {
            unshared_bytes: bytes,
            ..allocation(0)
        },
    )
}

fn mapped(id: ObjectId, domain: u64, extents: &[(u64, u64)]) -> Contribution {
    let extents = extents
        .iter()
        .map(|(start, length)| Extent {
            start: *start,
            length: *length,
        })
        .collect();
    object(
        id,
        Allocation {
            extents,
            ..allocation(domain)
        },
    )
}

fn cloned(id: ObjectId, domain: u64, group: u64, bytes: u64) -> Contribution {
    object(
        id,
        Allocation {
            equivalence: Some(Equivalence { group, bytes }),
            ..allocation(domain)
        },
    )
}

fn open(id: ObjectId, domain: u64, bytes: u64) -> Contribution {
    object(
        id,
        Allocation {
            unestablished_bytes: bytes,
            ..allocation(domain)
        },
    )
}

fn unshared(bytes: u64) -> Contribution {
    Contribution::Unshared { bytes }
}

fn holding(units: &[(&[u8], &[Contribution])]) -> Reference {
    let mut reference = Reference::new();
    for (key, contributions) in units {
        reference.insert(key, contributions).unwrap();
    }
    reference
}

fn bounds(units: &[(&[u8], &[Contribution])]) -> (u64, Option<u64>) {
    let bounds = holding(units).bounds().unwrap();
    (bounds.lower_bytes, bounds.upper_bytes)
}

/// What a second calculation holds of one object: its stamp, its domain, its
/// unshared bytes, each mapped byte, its equivalence, and its open bytes.
type Form = (Stamp, u64, u64, BTreeSet<u64>, Option<(u64, u64)>, u64);

/// The bounds by a second calculation, which marks single bytes and sums in
/// 128 bits, or the least identity whose observations disagree.
fn expected(
    units: &BTreeMap<Vec<u8>, Vec<Contribution>>,
) -> Result<(u128, Option<u128>), ObjectId> {
    let mut forms: HashMap<ObjectId, Form> = HashMap::new();
    let mut disagree: BTreeSet<ObjectId> = BTreeSet::new();
    let mut unshared = 0_u128;
    let mut estimated = 0_u128;
    let mut sums: HashMap<u64, u128> = HashMap::new();
    let mut largest: HashMap<u64, u64> = HashMap::new();
    for contribution in units.values().flatten() {
        match contribution {
            Contribution::Unshared { bytes } => unshared += u128::from(*bytes),
            Contribution::Estimated { bytes } => estimated += u128::from(*bytes),
            Contribution::Unestablished {
                domain,
                bytes,
                largest: greatest,
            } => {
                *sums.entry(domain.0).or_default() += u128::from(*bytes);
                let held = largest.entry(domain.0).or_default();
                *held = (*held).max(*greatest);
            }
            Contribution::Object(observation) => {
                let allocation = &observation.allocation;
                let mut marked = BTreeSet::new();
                for extent in &allocation.extents {
                    marked.extend(extent.start..extent.start + extent.length);
                }
                let form: Form = (
                    observation.changed,
                    allocation.domain.0,
                    allocation.unshared_bytes,
                    marked,
                    allocation.equivalence.map(|held| (held.group, held.bytes)),
                    allocation.unestablished_bytes,
                );
                if let Some(held) = forms.get(&observation.id) {
                    if *held != form {
                        disagree.insert(observation.id);
                    }
                } else {
                    forms.insert(observation.id, form);
                }
            }
        }
    }
    if let Some(least) = disagree.first() {
        return Err(*least);
    }
    let mut marked: HashMap<u64, BTreeSet<u64>> = HashMap::new();
    let mut groups: HashMap<(u64, u64), Vec<u64>> = HashMap::new();
    for (_, domain, alone, bytes, equivalence, open) in forms.into_values() {
        unshared += u128::from(alone);
        marked.entry(domain).or_default().extend(bytes);
        if let Some((group, held)) = equivalence {
            groups.entry((domain, group)).or_default().push(held);
        }
        *sums.entry(domain).or_default() += u128::from(open);
        let greatest = largest.entry(domain).or_default();
        *greatest = (*greatest).max(open);
    }
    let mut established: HashMap<u64, (u128, u128)> = HashMap::new();
    for (domain, bytes) in &marked {
        let count = bytes.len() as u128;
        established.insert(*domain, (count, count));
    }
    for ((domain, _), members) in &groups {
        let greatest = *members.iter().max().unwrap();
        let sum: u128 = members.iter().map(|held| u128::from(*held)).sum();
        let agree = members.iter().all(|held| *held == greatest);
        let entry = established.entry(*domain).or_default();
        entry.0 += u128::from(greatest);
        entry.1 += if agree { u128::from(greatest) } else { sum };
    }
    let domains: BTreeSet<u64> = established.keys().chain(sums.keys()).copied().collect();
    let (mut lower, mut upper) = (unshared, unshared);
    for domain in domains {
        let (least, most) = established.get(&domain).copied().unwrap_or_default();
        let greatest = u128::from(largest.get(&domain).copied().unwrap_or(0));
        lower += least.max(greatest);
        upper += most + sums.get(&domain).copied().unwrap_or(0);
    }
    Ok((lower, (estimated == 0).then_some(upper)))
}

/// Compares the reference with the second calculation on the same units.
fn agrees(reference: &Reference, units: &BTreeMap<Vec<u8>, Vec<Contribution>>) -> bool {
    match (reference.bounds(), expected(units)) {
        (Ok(bounds), Ok((lower, upper))) => {
            u128::from(bounds.lower_bytes) == lower && bounds.upper_bytes.map(u128::from) == upper
        }
        (Err(Error::Conflict { id }), Err(least)) => id == least,
        _ => false,
    }
}

/// A sequence of numbers from one seed, by the SplitMix64 step.
struct Sequence(u64);

impl Sequence {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        mixed ^ (mixed >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

/// One of two states of each of twelve objects, so that two units meet in
/// one object often and disagree on it sometimes.
fn observed(sequence: &mut Sequence) -> Contribution {
    let (namespace, inode) = (sequence.below(2), sequence.below(6));
    let state = if sequence.below(8) == 0 { 2 } else { 1 };
    let mut form = Sequence(namespace * 6 + inode + state * 100);
    let extents = (0..form.below(3))
        .map(|_| Extent {
            start: form.below(10),
            length: 1 + form.below(4),
        })
        .collect();
    Contribution::Object(Observation {
        id: id(namespace, inode),
        changed: stamp(i64::try_from(state).unwrap()),
        allocation: Allocation {
            domain: Domain(form.below(2)),
            unshared_bytes: form.below(5),
            extents,
            equivalence: (form.below(2) == 0).then(|| Equivalence {
                group: form.below(2),
                bytes: 1 + form.below(3),
            }),
            unestablished_bytes: form.below(3) * form.below(4),
        },
    })
}

fn contributions(sequence: &mut Sequence) -> Vec<Contribution> {
    (0..sequence.below(4))
        .map(|_| match sequence.below(12) {
            0 => unshared(sequence.below(9)),
            1 => {
                let largest = sequence.below(5);
                Contribution::Unestablished {
                    domain: Domain(sequence.below(2)),
                    bytes: largest * (1 + sequence.below(3)),
                    largest,
                }
            }
            2 if sequence.below(6) == 0 => Contribution::Estimated {
                bytes: 1 + sequence.below(7),
            },
            _ => observed(sequence),
        })
        .collect()
}

/// Every order of `items`.
fn orders<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for index in 0..items.len() {
        let mut rest = items.to_vec();
        let first = rest.remove(index);
        for mut order in orders(&rest) {
            order.insert(0, first.clone());
            all.push(order);
        }
    }
    all
}

#[test]
fn every_triple_of_small_extents_counts_each_byte_once() {
    let mut extents = Vec::new();
    for start in 0..6_u64 {
        for length in 1..=6 - start {
            extents.push((start, length));
        }
    }
    for first in &extents {
        for second in &extents {
            for third in &extents {
                let mut marked = BTreeSet::new();
                for (start, length) in [first, second, third] {
                    marked.extend(*start..*start + *length);
                }
                let figures = bounds(&[
                    (b"a", &[mapped(id(0, 1), 0, &[*first, *second])]),
                    (b"b", &[mapped(id(0, 2), 0, &[*third])]),
                ]);
                let count = marked.len() as u64;
                assert_eq!(figures, (count, Some(count)));
            }
        }
    }
}

#[test]
fn two_files_of_open_sharing_bound_the_usage_from_both_sides() {
    let figures = bounds(&[
        (b"a", &[open(id(0, 1), 0, 100 * MIB)]),
        (b"b", &[open(id(0, 2), 0, 100 * MIB)]),
    ]);
    assert_eq!(figures, (100 * MIB, Some(200 * MIB)));
}

#[test]
fn open_bytes_raise_the_lower_bound_only_beyond_the_established_bytes() {
    let within = [mapped(id(0, 1), 0, &[(0, 50)]), open(id(0, 2), 0, 30)];
    assert_eq!(bounds(&[(b"a", &within)]), (50, Some(80)));
    let beyond = [mapped(id(0, 1), 0, &[(0, 50)]), open(id(0, 2), 0, 70)];
    assert_eq!(bounds(&[(b"a", &beyond)]), (70, Some(120)));
    let apart = [mapped(id(0, 1), 0, &[(0, 50)]), open(id(0, 2), 1, 30)];
    assert_eq!(bounds(&[(b"a", &apart)]), (80, Some(80)));
}

#[test]
fn a_sum_of_small_objects_keeps_its_largest_as_the_lower_bound() {
    let pooled = Contribution::Unestablished {
        domain: Domain(0),
        bytes: 900,
        largest: 16,
    };
    assert_eq!(
        bounds(&[(b"a", std::slice::from_ref(&pooled))]),
        (16, Some(900))
    );
    assert_eq!(bounds(&[(b"a", &[pooled, unshared(40)])]), (56, Some(940)));
}

#[test]
fn the_members_of_one_group_count_their_allocation_once() {
    let whole = 6 * GIB;
    let figures = bounds(&[
        (b"a", &[cloned(id(0, 1), 0, 7, whole)]),
        (b"b", &[cloned(id(0, 2), 0, 7, whole)]),
        (b"c", &[cloned(id(0, 3), 0, 8, 1)]),
    ]);
    assert_eq!(figures, (whole + 1, Some(whole + 1)));
}

#[test]
fn members_of_unequal_size_leave_their_group_between_two_bounds() {
    let figures = bounds(&[
        (b"a", &[cloned(id(0, 1), 0, 7, 100)]),
        (b"b", &[cloned(id(0, 2), 0, 7, 50)]),
    ]);
    assert_eq!(figures, (100, Some(150)));
}

#[test]
fn one_group_number_in_two_domains_names_two_allocations() {
    let stated = [cloned(id(0, 1), 0, 7, 100), cloned(id(1, 1), 1, 7, 100)];
    assert_eq!(bounds(&[(b"a", &stated)]), (200, Some(200)));
}

#[test]
fn one_inode_number_in_two_namespaces_names_two_objects() {
    let stated = [alone(id(0, 5), 10), alone(id(1, 5), 20)];
    assert_eq!(bounds(&[(b"a", &stated)]), (30, Some(30)));
}

#[test]
fn two_namespaces_of_one_domain_share_an_extent() {
    let figures = bounds(&[
        (b"a", &[mapped(id(0, 5), 0, &[(0, 60)])]),
        (b"b", &[mapped(id(1, 5), 0, &[(20, 60)])]),
    ]);
    assert_eq!(figures, (80, Some(80)));
}

#[test]
fn an_object_with_several_links_counts_once_until_its_last_unit_leaves() {
    let link = alone(id(0, 9), 40);
    let mut reference = holding(&[
        (b"a", &[link.clone(), link.clone()]),
        (b"b", std::slice::from_ref(&link)),
    ]);
    assert_eq!(reference.bounds().unwrap().exact(), Some(40));
    reference.remove(b"a").unwrap();
    assert_eq!(reference.bounds().unwrap().exact(), Some(40));
    reference.remove(b"b").unwrap();
    assert_eq!(reference.bounds().unwrap().exact(), Some(0));
}

#[test]
fn a_clone_that_diverges_changes_only_its_own_unit() {
    let mut reference = holding(&[
        (b"a", &[cloned(id(0, 1), 0, 7, 100)]),
        (b"b", &[cloned(id(0, 2), 0, 7, 100)]),
    ]);
    assert_eq!(reference.bounds().unwrap().exact(), Some(100));
    reference.replace(b"b", &[open(id(0, 2), 0, 120)]).unwrap();
    let bounds = reference.bounds().unwrap();
    assert_eq!((bounds.lower_bytes, bounds.upper_bytes), (120, Some(220)));
}

#[test]
fn observations_that_disagree_yield_no_bounds_and_name_their_units() {
    let fresh = mapped(id(0, 3), 0, &[(0, 10)]);
    let stale = mapped(id(0, 3), 0, &[(0, 20)]);
    let mut reference = holding(&[
        (b"a", std::slice::from_ref(&fresh)),
        (b"b", &[stale]),
        (b"c", &[fresh.clone(), unshared(5)]),
        (b"d", &[unshared(7)]),
    ]);
    assert_eq!(reference.bounds(), Err(Error::Conflict { id: id(0, 3) }));
    assert_eq!(
        reference.conflicts().unwrap(),
        vec![Conflict {
            id: id(0, 3),
            units: vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()],
        }]
    );
    reference.replace(b"b", &[fresh]).unwrap();
    assert!(reference.conflicts().unwrap().is_empty());
    assert_eq!(reference.bounds().unwrap().exact(), Some(22));
}

#[test]
fn an_equal_allocation_with_another_stamp_is_another_state() {
    let Contribution::Object(mut later) = mapped(id(0, 3), 0, &[(0, 10)]) else {
        unreachable!()
    };
    later.changed = stamp(2);
    let reference = holding(&[
        (b"a", &[mapped(id(0, 3), 0, &[(0, 10)])]),
        (b"b", &[Contribution::Object(later)]),
    ]);
    assert_eq!(reference.bounds(), Err(Error::Conflict { id: id(0, 3) }));
}

#[test]
fn two_splits_of_the_same_bytes_agree() {
    let figures = bounds(&[
        (b"a", &[mapped(id(0, 3), 0, &[(0, 4), (4, 6)])]),
        (b"b", &[mapped(id(0, 3), 0, &[(0, 10)])]),
    ]);
    assert_eq!(figures, (10, Some(10)));
}

#[test]
fn the_least_identity_names_a_conflict_before_an_overflow() {
    let reference = holding(&[
        (b"a", &[unshared(u64::MAX), unshared(1)]),
        (b"b", &[open(id(1, 1), 0, 1), open(id(0, 2), 0, 1)]),
        (b"c", &[open(id(1, 1), 0, 2), open(id(0, 2), 0, 2)]),
    ]);
    assert_eq!(reference.bounds(), Err(Error::Conflict { id: id(0, 2) }));
}

#[test]
fn an_estimate_leaves_a_lower_bound_and_no_upper_bound() {
    let stated = [unshared(10), Contribution::Estimated { bytes: 4 }];
    let bounds = holding(&[(b"a", &stated)]).bounds().unwrap();
    let held = Bounds {
        lower_bytes: 10,
        upper_bytes: None,
        estimated_bytes: 4,
    };
    assert_eq!(bounds, held);
    assert_eq!(bounds.exact(), None);
}

#[test]
fn every_order_of_insertion_and_replacement_gives_one_result() {
    let mut sequence = Sequence(7);
    let units: Vec<(Vec<u8>, Vec<Contribution>, Vec<Contribution>)> = (0..5_u8)
        .map(|index| {
            (
                vec![b'u', index],
                contributions(&mut sequence),
                vec![unshared(u64::from(index)), cloned(id(0, 50), 0, 3, 9)],
            )
        })
        .collect();
    let mut results = BTreeSet::new();
    for order in orders(&units) {
        let mut reference = Reference::new();
        for (key, first, _) in &order {
            reference.insert(key, first).unwrap();
        }
        for (key, _, second) in order.iter().rev() {
            reference.replace(key, second).unwrap();
        }
        let bounds = reference.bounds().unwrap();
        results.insert((bounds.lower_bytes, bounds.upper_bytes));
    }
    assert_eq!(results.len(), 1);
    assert_eq!(results.first(), Some(&(19, Some(19))));
}

#[test]
fn seeded_sequences_match_the_second_calculation_after_each_operation() {
    let (mut conflicts, mut bounded, mut exact) = (0_u32, 0_u32, 0_u32);
    for seed in 0..200_u64 {
        let mut sequence = Sequence(seed);
        let mut reference = Reference::new();
        let mut units: BTreeMap<Vec<u8>, Vec<Contribution>> = BTreeMap::new();
        for _ in 0..120 {
            let key = vec![b'u', u8::try_from(sequence.below(6)).unwrap()];
            if sequence.below(3) == 0 {
                let outcome = reference.remove(&key);
                assert_eq!(outcome.is_ok(), units.remove(&key).is_some());
            } else {
                let stated = contributions(&mut sequence);
                if units.contains_key(&key) {
                    reference.replace(&key, &stated).unwrap();
                } else {
                    reference.insert(&key, &stated).unwrap();
                }
                units.insert(key, stated);
            }
            assert!(agrees(&reference, &units), "seed {seed}");
            match reference.bounds() {
                Err(_) => conflicts += 1,
                Ok(bounds) if bounds.exact().is_some() => exact += 1,
                Ok(_) => bounded += 1,
            }
        }
    }
    assert!(conflicts > 500, "{conflicts} conflicts");
    assert!(bounded > 500, "{bounded} bounded results");
    assert!(exact > 500, "{exact} exact results");
}

#[test]
fn a_replayed_replacement_changes_nothing() {
    let stated = [mapped(id(0, 1), 0, &[(0, 9)]), open(id(0, 2), 0, 3)];
    let mut reference = holding(&[(b"a", &stated)]);
    let before = reference.bounds().unwrap();
    reference.replace(b"a", &stated).unwrap();
    reference.replace(b"a", &stated).unwrap();
    assert_eq!(reference.bounds().unwrap(), before);
    assert_eq!(reference.unit_count(), 1);
}

#[test]
fn a_key_may_hold_bytes_that_are_no_text() {
    let key: &[u8] = &[0xFF, b'/', 0xFE];
    let mut reference = holding(&[(key, &[unshared(3)])]);
    assert!(reference.contains(key));
    reference.remove(key).unwrap();
    assert!(!reference.contains(key));
}

#[test]
fn sums_beyond_a_u64_yield_no_bounds() {
    let cases: [Vec<Contribution>; 5] = [
        vec![unshared(u64::MAX), unshared(1)],
        vec![open(id(0, 1), 0, u64::MAX), open(id(0, 2), 0, 1)],
        vec![cloned(id(0, 1), 0, 1, u64::MAX), cloned(id(0, 2), 0, 2, 1)],
        vec![cloned(id(0, 1), 0, 1, u64::MAX), cloned(id(0, 2), 0, 1, 1)],
        vec![
            Contribution::Estimated { bytes: u64::MAX },
            Contribution::Estimated { bytes: 1 },
        ],
    ];
    for stated in cases {
        let outcome = holding(&[(b"a", &stated)]).bounds();
        assert_eq!(outcome, Err(Error::Overflow), "{stated:?}");
    }
    let edge = [mapped(id(0, 1), 0, &[(u64::MAX - 1, 1)])];
    assert_eq!(bounds(&[(b"a", &edge)]), (1, Some(1)));
}

#[test]
fn malformed_operations_change_nothing() {
    let mut reference = holding(&[(b"a", &[unshared(1)])]);
    let held = reference.clone();
    let domain = Domain(4);
    assert_eq!(reference.insert(b"", &[]), Err(Error::EmptyKey));
    assert_eq!(reference.replace(b"", &[]), Err(Error::EmptyKey));
    assert_eq!(reference.remove(b""), Err(Error::EmptyKey));
    assert_eq!(reference.insert(b"a", &[]), Err(Error::DuplicateUnit));
    assert_eq!(reference.replace(b"b", &[]), Err(Error::MissingUnit));
    assert_eq!(reference.remove(b"b"), Err(Error::MissingUnit));
    assert_eq!(
        reference.replace(b"a", &[mapped(id(0, 1), 4, &[(3, 0)])]),
        Err(Error::EmptyExtent { domain, start: 3 })
    );
    let start = u64::MAX;
    assert_eq!(
        reference.replace(b"a", &[mapped(id(0, 1), 4, &[(start, 1)])]),
        Err(Error::ExtentOverflow { domain, start })
    );
    assert_eq!(
        reference.replace(b"a", &[cloned(id(0, 1), 4, 7, 0)]),
        Err(Error::EmptyEquivalence { domain, group: 7 })
    );
    for (bytes, largest) in [(4, 5), (4, 0), (0, 1)] {
        let pooled = Contribution::Unestablished {
            domain,
            bytes,
            largest,
        };
        assert_eq!(
            reference.replace(b"a", &[pooled]),
            Err(Error::Largest { bytes, largest })
        );
    }
    assert_eq!(reference, held);
    reference.insert(b"b", &[]).unwrap();
    assert_eq!(reference.unit_count(), 2);
}

/// Prints what the reference costs on inventories up to the baseline's
/// size. Run it in the release profile with `--ignored --nocapture`.
#[test]
#[ignore = "a measurement, which asserts nothing"]
fn the_cost_of_the_bounds_on_a_large_inventory() {
    let sizes: Vec<u64> = match std::env::var("SUDS_ACCOUNTING_OBJECTS") {
        Ok(objects) => vec![objects.parse().unwrap()],
        Err(_) => vec![300_000, 3_000_000],
    };
    for objects in sizes {
        let units = 1_000_u64;
        let mut sequence = Sequence(objects);
        let started = Instant::now();
        let mut reference = Reference::new();
        for unit in 0..units {
            let stated: Vec<Contribution> = (0..objects / units)
                .map(|index| {
                    let inode = unit * (objects / units) + index;
                    let start = sequence.below(1 << 40);
                    let extents = [(start, 1 << 16), (start + GIB, 1 << 16)];
                    match index % 3 {
                        0 => mapped(id(0, inode), 0, &extents),
                        1 => cloned(id(0, inode), 0, sequence.below(objects / 6), MIB),
                        _ => open(id(0, inode), 0, 1 << 15),
                    }
                })
                .collect();
            reference.insert(&unit.to_be_bytes(), &stated).unwrap();
        }
        let built = started.elapsed();
        let started = Instant::now();
        let bounds = reference.bounds().unwrap();
        let derived = started.elapsed();
        println!("{objects} objects, {units} units: built {built:?}, derived {derived:?}");
        println!("{bounds:?}");
    }
}
