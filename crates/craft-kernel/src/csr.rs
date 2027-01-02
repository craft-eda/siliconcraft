//! Deterministic CSR builder, in parallel. The table type is [`craft_db::Csr`].

use std::sync::atomic::{AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_db::Csr;
use rayon::prelude::*;

use crate::codes;
use crate::reduce::GRAIN;
use crate::rows::{cost_ranges, for_ranges_mut, map_range};
use crate::scan::exclusive_scan;

/// Builds a table of `rows` rows from `(row, item)` pairs.
///
/// Items keep their input order within a row. The result is the same at any thread count.
/// A counting sort: serial below [`GRAIN`] pairs, in parallel above with 8 bytes per pair and 4
/// per row more, at any thread count.
///
/// # Errors
///
/// `KRN0006` when a pair names a row `>= rows`. `KRN0007` when there are more than
/// `u32::MAX` pairs, so the offsets would overflow.
pub fn csr_from_pairs<T: Copy + Send + Sync>(
    rows: usize,
    pairs: &[(u32, T)],
) -> Result<Csr<T>, Diagnostic> {
    debug_assert!(
        !crate::pool::is_serial(),
        "`csr_from_pairs` is not one of the blocks a `serial` scope covers"
    );
    if u32::try_from(pairs.len()).is_err() {
        return Err(Diagnostic::new(
            codes::LIMIT,
            format!("{} pairs do not fit the u32 offsets", pairs.len()),
        ));
    }
    if let Some(i) = pairs
        .par_iter()
        .position_first(|&(r, _)| r as usize >= rows)
    {
        return Err(Diagnostic::new(
            codes::INVALID,
            format!(
                "pair {i} names row {} but there are {rows} rows",
                pairs[i].0
            ),
        ));
    }
    if pairs.len() < GRAIN {
        // A counting sort on the calling thread: places the items at the cursor of their row.
        let mut counts = vec![0_u32; rows];
        for &(r, _) in pairs {
            counts[r as usize] += 1;
        }
        let offsets = exclusive_scan(&counts).ok_or_else(|| {
            Diagnostic::new(codes::LIMIT, "row counts do not fit the u32 offsets")
        })?;
        let Some(&(_, first)) = pairs.first() else {
            return Ok(Csr {
                offsets,
                items: Vec::new(),
            });
        };
        let mut next: Vec<u32> = offsets[..rows].to_vec();
        let mut items = vec![first; pairs.len()];
        for &(r, t) in pairs {
            let at = &mut next[r as usize];
            items[*at as usize] = t;
            *at += 1;
        }
        return Ok(Csr { offsets, items });
    }
    // The counts: integer additions in any order give the same totals.
    let counts: Vec<AtomicU32> = map_range(rows, |_| AtomicU32::new(0));
    pairs.par_chunks(GRAIN).for_each(|c| {
        for &(r, _) in c {
            counts[r as usize].fetch_add(1, Ordering::Relaxed);
        }
    });
    let counts: Vec<u32> = counts.into_par_iter().map(AtomicU32::into_inner).collect();
    let offsets = exclusive_scan(&counts)
        .ok_or_else(|| Diagnostic::new(codes::LIMIT, "row counts do not fit the u32 offsets"))?;
    drop(counts);
    // A counting sort in parallel. Each pair takes a place in its row from an atomic cursor, so
    // which place depends on the timing; then every row sorts its input positions, which puts
    // them back in input order and makes the table the same at any thread count. Rows are cut by
    // cost. Positions fit `u32`, checked above.
    let cursor: Vec<AtomicU32> = map_range(rows, |r| AtomicU32::new(offsets[r]));
    let placed: Vec<AtomicU32> = map_range(pairs.len(), |_| AtomicU32::new(0));
    pairs.par_chunks(GRAIN).enumerate().for_each(|(k, chunk)| {
        for (j, &(r, _)) in chunk.iter().enumerate() {
            let at = cursor[r as usize].fetch_add(1, Ordering::Relaxed);
            placed[at as usize].store(
                u32::try_from(k * GRAIN + j).unwrap_or(u32::MAX),
                Ordering::Relaxed,
            );
        }
    });
    drop(cursor);
    let mut order: Vec<u32> = placed.into_par_iter().map(AtomicU32::into_inner).collect();
    let cuts = cost_ranges(&offsets);
    let mut bounds: Vec<usize> = cuts.iter().map(|c| offsets[c.start] as usize).collect();
    bounds.push(order.len());
    for_ranges_mut(&mut order, &bounds, |t, slice| {
        let base = offsets[cuts[t].start] as usize;
        for r in cuts[t].clone() {
            slice[offsets[r] as usize - base..offsets[r + 1] as usize - base].sort_unstable();
        }
    });
    let items = map_range(order.len(), |k| pairs[order[k] as usize].1);
    Ok(Csr { offsets, items })
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::manual_is_multiple_of,
    clippy::needless_range_loop,
    clippy::needless_for_each,
    clippy::assert_is_empty,
    reason = "test data stays small"
)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use craft_core::id::PinId;
    use craft_core::rng::step;
    use craft_db::{Db, MasterRef};
    use proptest::prelude::*;

    #[test]
    fn csr_matches_db() {
        let mut db = Db::new();
        let mut txn = db.begin();
        let m = txn.add_module("top");
        let master = MasterRef::Module(m);
        let i0 = txn.add_inst(craft_db::ROOT_SCOPE, "u0", m, master).unwrap();
        let i1 = txn.add_inst(craft_db::ROOT_SCOPE, "u1", m, master).unwrap();
        let n0 = txn.add_net(craft_db::ROOT_SCOPE, "n0", m).unwrap();
        let n1 = txn.add_net(craft_db::ROOT_SCOPE, "n1", m).unwrap();
        let conn = |txn: &mut craft_db::Txn<'_>, inst, port: &str, net| {
            let p = txn.add_pin(inst, port).unwrap();
            txn.connect(p, net).unwrap();
        };
        conn(&mut txn, i0, "a", Some(n0));
        conn(&mut txn, i0, "b", Some(n1));
        conn(&mut txn, i1, "a", Some(n0));
        conn(&mut txn, i1, "b", Some(n0));
        conn(&mut txn, i0, "c", None);
        let dead = txn.add_inst(craft_db::ROOT_SCOPE, "u2", m, master).unwrap();
        conn(&mut txn, dead, "a", Some(n1));
        conn(&mut txn, dead, "b", Some(n0));
        txn.delete_inst(dead).unwrap();
        let _ = txn.commit("build");
        let design = db.snapshot().design;
        let pairs: Vec<(u32, PinId)> = (0..design.pins.len())
            .filter(|&p| {
                *design.pins.alive.get(p) && design.insts.is_alive(*design.pins.inst.get(p))
            })
            .filter_map(|p| design.pins.net.get(p).map(|n| (n.raw(), PinId::new(p))))
            .collect();
        let want = design.net_pins();
        let got: craft_db::Csr<PinId> = csr_from_pairs(design.nets.len() as usize, &pairs).unwrap();
        assert_eq!(got.rows(), want.rows());
        assert_eq!(got.rows(), 2);
        for r in 0..want.rows() {
            assert_eq!(got.row(r), want.row(r));
        }
        assert_eq!(got.items.len(), 4);
    }

    #[test]
    fn a_large_table_keeps_the_input_order_in_each_row_at_any_thread_count() {
        let mut s = 21_u64;
        let rows = 3_000;
        let pairs: Vec<(u32, u32)> = (0..200_000_u32)
            .map(|i| {
                let x = step(&mut s);
                // One row is much longer than the others.
                let r = if x % 8 == 0 { 0 } else { x % rows };
                (u32::try_from(r).unwrap(), i)
            })
            .collect();
        let rows = usize::try_from(rows).unwrap();
        let got = determinism_check(|| {
            let c = csr_from_pairs(rows, &pairs).unwrap();
            (c.offsets, c.items)
        });
        let mut want: Vec<Vec<u32>> = vec![Vec::new(); rows];
        for &(r, i) in &pairs {
            want[r as usize].push(i);
        }
        assert_eq!(got.1, want.concat());
        for r in 0..rows {
            assert_eq!(got.0[r + 1] - got.0[r], want[r].len() as u32);
        }
    }

    #[test]
    fn csr_bad_row() {
        let err = csr_from_pairs(5, &[(0_u32, 1_u8), (5, 2)]).unwrap_err();
        assert_eq!(err.code().as_str(), "KRN0006");
        assert!(csr_from_pairs(6, &[(0_u32, 1_u8), (5, 2)]).is_ok());
    }

    #[test]
    fn csr_empty_rows() {
        let csr = csr_from_pairs::<u8>(3, &[]).unwrap();
        assert_eq!(csr.offsets, vec![0, 0, 0, 0]);
        assert_eq!(csr.rows(), 3);
    }

    #[test]
    fn csr_is_thread_invariant() {
        let mut s = 5_u64;
        #[allow(clippy::cast_possible_truncation)]
        let pairs: Vec<(u32, u32)> = (0..200_000_u32)
            .map(|i| ((step(&mut s) % 1_000) as u32, i))
            .collect();
        let csr = determinism_check(|| csr_from_pairs(1_000, &pairs).unwrap());
        for r in 0..csr.rows() {
            assert!(csr.row(r).windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn csr_row_spans_chunks() {
        // One row longer than several grains, so equal rows span many chunks.
        let n = u32::try_from(crate::reduce::GRAIN * 5 + 7).unwrap();
        let pairs: Vec<(u32, u32)> = (0..n).map(|i| (u32::from(i >= n - 3) + 1, i)).collect();
        let csr = determinism_check(|| csr_from_pairs(4, &pairs).unwrap());
        assert_eq!(csr.offsets, vec![0, 0, n - 3, n, n]);
    }

    #[test]
    fn csr_reports_lowest_bad_row() {
        let pairs: Vec<(u32, u32)> = (0..50_000_u32)
            .map(|i| {
                (
                    if i == 9_000 || i == 40_000 {
                        99
                    } else {
                        i % 10
                    },
                    i,
                )
            })
            .collect();
        let msg = determinism_check(|| csr_from_pairs(10, &pairs).unwrap_err().message);
        assert!(msg.starts_with("pair 9000 "), "{msg}");
    }

    proptest! {
        #![proptest_config(ProptestConfig::default())]
        #[test]
        fn csr_matches_serial(rows in 1_usize..200, len in 0_usize..5_000, seed in any::<u64>()) {
            let mut s = seed;
            #[allow(clippy::cast_possible_truncation)]
            let pairs: Vec<(u32, PinId)> = (0..len)
                .map(|i| ((step(&mut s) % rows as u64) as u32, PinId::new(i as u32)))
                .collect();
            let got = csr_from_pairs(rows, &pairs).unwrap();
            let want = craft_db::Csr::from_pairs(rows, || {
                pairs.iter().map(|&(r, p)| (r as usize, p))
            });
            prop_assert_eq!(got.rows(), want.rows());
            for r in 0..rows {
                prop_assert_eq!(got.row(r), want.row(r));
            }
        }
    }
}
