//! `util_qsort` of `util/ucbqsort.c`: the portable quicksort that CUDD ships so that the
//! order of variables in reordering is reproducible.
//!
//! Port of CUDD 3.0.0 (the Berkeley qsort, copyright (c) 1994-1998 The Regents of the Univ. of
//! California, and CUDD, copyright (c) 1995-2004, Regents of the University of Colorado).
//! BSD-3-Clause, see `LICENSE-CUDD`.
//!
//! The C code works on bytes with an element size; here the unit is one element.

/// `THRESH`: the insertion sort threshold.
const THRESH: isize = 4;
/// `MTHRESH`: where we stop finding a better median.
const MTHRESH: isize = 6;

/// `util_qsort`: sorts `a` with the comparison `cmp`, which returns a negative, zero or
/// positive number as `compar` does in C. The sort is not stable.
pub(crate) fn util_qsort<T: Copy>(a: &mut [T], cmp: impl Fn(&T, &T) -> i64) {
    let n = a.len() as isize;
    if n <= 1 {
        return;
    }
    let hi: isize;
    if n >= THRESH {
        qst(a, 0, n, &cmp);
        hi = THRESH;
    } else {
        hi = n;
    }
    // First put smallest element, which must be in the first THRESH, in the first position
    // as a sentinel.
    let mut j: isize = 0;
    let mut lo: isize = 0;
    loop {
        lo += 1;
        if lo >= hi {
            break;
        }
        if cmp(&a[j as usize], &a[lo as usize]) > 0 {
            j = lo;
        }
    }
    if j != 0 {
        a.swap(0, j as usize);
    }
    // With our sentinel in place, we now run the following hyper-fast insertion sort.
    let mut min: isize = 0;
    loop {
        min += 1;
        if min >= n {
            break;
        }
        let mut h = min;
        loop {
            h -= 1;
            if cmp(&a[h as usize], &a[min as usize]) <= 0 {
                break;
            }
        }
        h += 1;
        if h != min {
            let v = a[min as usize];
            let mut k = min;
            while k > h {
                a[k as usize] = a[(k - 1) as usize];
                k -= 1;
            }
            a[h as usize] = v;
        }
    }
}

/// `qst`: does a quicksort on `a[base..max]`. First find the median element (of the first,
/// last and middle element), then the usual partitioning, then the smaller partition by
/// recursion and the larger by iteration; partitions below `THRESH` are left to the
/// insertion sort of the caller.
fn qst<T: Copy>(a: &mut [T], base: isize, max: isize, cmp: &impl Fn(&T, &T) -> i64) {
    let (mut base, mut max) = (base, max);
    let c = |a: &[T], x: isize, y: isize| cmp(&a[x as usize], &a[y as usize]);
    let mut lo = max - base; // number of elements
    loop {
        let mut mid = base + (lo >> 1);
        let i0 = mid;
        if lo >= MTHRESH {
            let jj = base;
            let mut j = if c(a, jj, i0) > 0 { jj } else { i0 };
            let tmp = max - 1;
            if c(a, j, tmp) > 0 {
                // switch to first loser
                j = if j == jj { i0 } else { jj };
                if c(a, j, tmp) < 0 {
                    j = tmp;
                }
            }
            if j != i0 {
                a.swap(i0 as usize, j as usize);
            }
        }
        // Semi-standard quicksort partitioning/swapping.
        let mut i = base;
        let mut j = max - 1;
        loop {
            while i < mid && c(a, i, mid) <= 0 {
                i += 1;
            }
            let mut swapped = false;
            while j > mid {
                if c(a, mid, j) <= 0 {
                    j -= 1;
                    continue;
                }
                let tmp = i + 1; // value of i after swap
                let jj;
                if i == mid {
                    // j <-> mid, new mid is j
                    mid = j;
                    jj = j;
                } else {
                    // i <-> j
                    jj = j;
                    j -= 1;
                }
                a.swap(i as usize, jj as usize);
                i = tmp;
                swapped = true;
                break;
            }
            if swapped {
                continue;
            }
            if i == mid {
                break;
            }
            // i <-> mid, new mid is i
            let jj = mid;
            let tmp = i;
            mid = i; // value of i after swap
            j -= 1;
            a.swap(i as usize, jj as usize);
            i = tmp;
        }
        // Look at sizes of the two partitions, do the smaller one first by recursion, then do
        // the larger one by making sure lo is its size, base and max are updated correctly,
        // and branching back. But only repeat if the partition is of at least size THRESH.
        let j = mid;
        let i = j + 1;
        lo = j - base;
        let hi = max - i;
        if lo <= hi {
            if lo >= THRESH {
                qst(a, base, j, cmp);
            }
            base = i;
            lo = hi;
        } else {
            if hi >= THRESH {
                qst(a, i, max, cmp);
            }
            max = j;
        }
        if lo < THRESH {
            break;
        }
    }
}
