//! The trigram index of the filter of the hierarchy: for every run of three bytes of a lower-case
//! instance or module name, the nodes whose names hold it (an inverted index of trigrams, the
//! technique of indexed regular expression search, Cox 2012), and for every ASCII letter and digit
//! the nodes whose names hold it. It only narrows: the candidates of a glob or an exact name are
//! the nodes that hold every trigram of its literal runs, those of a fuzzy pattern the nodes that
//! hold each of its letters and digits (a fuzzy match holds every character of the pattern), and
//! the hierarchy index matches them (`HierIndex::matched`, with the matchers of `craft_core`); this
//! file matches nothing itself. A node with a name that is not ASCII is a candidate of every fuzzy
//! pattern, since the case folding of the matcher is not the lower case of the index there.
//!
//! Built once with the hierarchy index. Nodes are read in parallel chunks, each giving its sorted
//! (trigram, node) pairs; the pairs are sorted in parallel and their duplicates dropped on ranges
//! cut where the pair changes, so the index is the same at any thread count. Serial parts: the
//! concatenation of the chunk parts and the pass that lays the pairs out as postings, copies of
//! the pairs, small next to the sort. Memory: 4 bytes per pair (a node and a trigram, letter or
//! digit it holds) and 8 per distinct key; the build
//! peak is about three times the pairs (the chunk parts, their concatenation and the deduplicated
//! copy).

/// Nodes per task of the build.
const CHUNK: usize = 4096;
/// Sorted pairs per task of the deduplication.
const DEDUP_RANGE: usize = 64 * 1024;

/// The trigrams of the names of the nodes and the nodes that hold each.
#[derive(Debug, Default)]
pub struct Trigrams {
    /// The distinct trigrams, ascending (three bytes in the low 24 bits).
    keys: Vec<u32>,
    /// Where the nodes of each trigram start in `nodes`; one more entry for the end.
    start: Vec<u32>,
    /// The nodes of each trigram, ascending.
    nodes: Vec<u32>,
}

fn key(w: &[u8]) -> u32 {
    u32::from(w[0]) << 16 | u32::from(w[1]) << 8 | u32::from(w[2])
}

/// The key of one ASCII letter or digit (above every trigram).
fn one(b: u8) -> u32 {
    1 << 24 | u32::from(b)
}

/// The key of the nodes with a name that is not ASCII.
const NOT_ASCII: u32 = 2 << 24;

/// The keys of the letters and digits of `s`, as the index holds them (lower case).
fn singles(s: &str) -> impl Iterator<Item = u32> + '_ {
    s.bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(|b| one(b.to_ascii_lowercase()))
}

/// The sorted nodes of every list of `lists` (sorted each), the shortest walked first.
fn all_of(mut lists: Vec<&[u32]>) -> Option<Vec<u32>> {
    lists.sort_by_key(|l| l.len());
    let (first, rest) = lists.split_first()?;
    let mut out = first.to_vec();
    for l in rest {
        if out.is_empty() {
            break;
        }
        out.retain(|x| l.binary_search(x).is_ok());
    }
    Some(out)
}

fn dedup(sorted: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::with_capacity(sorted.len());
    for &p in sorted {
        if out.last() != Some(&p) {
            out.push(p);
        }
    }
    out
}

impl Trigrams {
    /// The index of the nodes `0..names.len()`, each with its names `names[i]` (lower case).
    #[must_use]
    pub fn build(names: &[[&str; 2]]) -> Trigrams {
        let n = names.len();
        let chunks = n.div_ceil(CHUNK);
        let parts = craft_kernel::map_range(chunks, |c| {
            let lo = c * CHUNK;
            let mut out: Vec<(u32, u32)> = Vec::new();
            for (i, pair) in names.iter().enumerate().take(n.min(lo + CHUNK)).skip(lo) {
                let node = u32::try_from(i).unwrap_or(u32::MAX);
                for s in pair {
                    out.extend(s.as_bytes().windows(3).map(|w| (key(w), node)));
                    out.extend(singles(s).map(|k| (k, node)));
                    if !s.is_ascii() {
                        out.push((NOT_ASCII, node));
                    }
                }
            }
            out.sort_unstable();
            out.dedup();
            out
        });
        let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(parts.iter().map(Vec::len).sum());
        for p in parts {
            pairs.extend(p);
        }
        craft_kernel::sort_by_key(&mut pairs, |p| *p);
        // Ranges cut where the pair changes, so equal pairs are in one range.
        let mut cuts = vec![0];
        let mut at = DEDUP_RANGE;
        while at < pairs.len() {
            while at < pairs.len() && pairs[at - 1] == pairs[at] {
                at += 1;
            }
            if at < pairs.len() {
                cuts.push(at);
            }
            at += DEDUP_RANGE;
        }
        cuts.push(pairs.len());
        let parts =
            craft_kernel::map_range(cuts.len() - 1, |i| dedup(&pairs[cuts[i]..cuts[i + 1]]));
        let mut t = Trigrams::default();
        t.nodes.reserve(parts.iter().map(Vec::len).sum());
        for (k, node) in parts.into_iter().flatten() {
            if t.keys.last() != Some(&k) {
                t.keys.push(k);
                t.start
                    .push(u32::try_from(t.nodes.len()).unwrap_or(u32::MAX));
            }
            t.nodes.push(node);
        }
        t.start
            .push(u32::try_from(t.nodes.len()).unwrap_or(u32::MAX));
        t
    }

    /// The bytes the index holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        4 * (self.keys.len() + self.start.len() + self.nodes.len())
    }

    /// The nodes of trigram `k`, ascending.
    fn postings(&self, k: u32) -> &[u32] {
        match self.keys.binary_search(&k) {
            Ok(i) => &self.nodes[self.start[i] as usize..self.start[i + 1] as usize],
            Err(_) => &[],
        }
    }

    /// The nodes that can match the glob `pat`: those that hold every trigram of its literal runs
    /// (the text between `*` and `?`), ascending; none when the glob has no run of three bytes.
    #[must_use]
    pub fn candidates(&self, pat: &str) -> Option<Vec<u32>> {
        let mut keys: Vec<u32> = pat
            .split(['*', '?'])
            .flat_map(|run| run.as_bytes().windows(3).map(key))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        all_of(keys.iter().map(|k| self.postings(*k)).collect())
    }

    /// The nodes that can match the fuzzy pattern `pat`: those that hold each ASCII letter and
    /// digit of it (case ignored), and those with a name that is not ASCII, ascending; none when
    /// the pattern has no letter or digit.
    #[must_use]
    pub fn fuzzy_candidates(&self, pat: &str) -> Option<Vec<u32>> {
        let mut keys: Vec<u32> = singles(pat).collect();
        keys.sort_unstable();
        keys.dedup();
        let hold = all_of(keys.iter().map(|k| self.postings(*k)).collect())?;
        let other = self.postings(NOT_ASCII);
        let mut out = Vec::with_capacity(hold.len() + other.len());
        let (mut i, mut j) = (0, 0);
        while i < hold.len() || j < other.len() {
            let a = hold.get(i).copied().unwrap_or(u32::MAX);
            let b = other.get(j).copied().unwrap_or(u32::MAX);
            out.push(a.min(b));
            i += usize::from(a <= b);
            j += usize::from(b <= a);
        }
        Some(out)
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "test names are a few thousand"
)]
mod tests {
    use super::*;
    use craft_core::names::glob;

    fn names() -> Vec<[&'static str; 2]> {
        vec![
            ["cva6", "cva6"],
            ["gen_cache_wt.i_cache_subsystem", "wt_cache_subsystem"],
            ["ex_stage_i", "ex_stage"],
            ["i_mult", "mult"],
            ["i_div", "serdiv"],
            ["issue_stage_i", "issue_stage"],
            ["ab", "x"],
        ]
    }

    fn scan(names: &[[&str; 2]], pat: &str) -> Vec<u32> {
        (0..names.len() as u32)
            .filter(|&i| names[i as usize].iter().any(|s| glob(pat, s)))
            .collect()
    }

    /// The candidates of the index hold every match of a scan of every name, for globs with and
    /// without trigrams, with `?`, across the instance and the module name, and none.
    #[test]
    fn the_candidates_hold_the_matches_of_a_full_scan() {
        let n = names();
        let t = Trigrams::build(&n);
        for pat in [
            "*stage*",
            "*cache*",
            "*div*",
            "*i_*",
            "*a*",
            "*?ul*",
            "*_st?ge_*",
            "*zzz*",
            "ex*",
            "*mult",
            "*",
            "*ab*",
            "*serdiv*",
            "*wt_cache_subsystem*",
            "*e_wt.i*",
        ] {
            let all: Vec<u32> = (0..n.len() as u32).collect();
            let c = t.candidates(pat).unwrap_or(all);
            for m in scan(&n, pat) {
                assert!(c.contains(&m), "{pat}: {m} is a candidate");
            }
        }
        assert_eq!(
            t.candidates("*a*"),
            None,
            "no trigram: every node is matched"
        );
        assert_eq!(t.candidates("*zzz*"), Some(vec![]));
        let c = t.candidates("*stage*").unwrap();
        assert_eq!(c, vec![2, 5], "only the nodes that hold every trigram");
    }

    /// The fuzzy candidates hold every node the shared matcher matches (on the instance or the
    /// module name, smart case, and names that are not ASCII) and leave out nodes without one of
    /// the letters of the pattern.
    #[test]
    fn the_fuzzy_candidates_hold_the_matches_of_a_full_scan() {
        let mut n = names();
        n.push(["Ünit_x", "ü_mod"]);
        n.push(["EX_Stg", "Big"]);
        // The index is built from the lower-case names, as the hierarchy index builds it.
        let lc: Vec<[String; 2]> = n
            .iter()
            .map(|p| [p[0].to_lowercase(), p[1].to_lowercase()])
            .collect();
        let t = Trigrams::build(
            &lc.iter()
                .map(|p| [p[0].as_str(), p[1].as_str()])
                .collect::<Vec<_>>(),
        );
        for pat in [
            "exst", "exstg", "EXst", "cache", "wtc", "mlt", "sdv", "iss", "ab", "x", "ün", "Ü",
            "_", "s1", "zz",
        ] {
            let mut f = craft_core::fuzzy::Fuzzy::new(pat).unwrap();
            let all: Vec<u32> = (0..n.len() as u32).collect();
            let c = t.fuzzy_candidates(pat).unwrap_or(all);
            for (i, pair) in n.iter().enumerate() {
                if pair.iter().any(|s| f.score(s).is_some()) {
                    assert!(c.contains(&(i as u32)), "{pat}: {i} is a candidate");
                }
            }
        }
        // `exstg` needs a g: ex_stage_i and EX_Stg (and the name that is not ASCII), not
        // issue_stage_i, which has no x.
        assert_eq!(t.fuzzy_candidates("exstg"), Some(vec![2, 7, 8]));
        assert_eq!(t.fuzzy_candidates("_"), None, "no letter or digit");
    }

    /// The index does not depend on the thread count or on how the nodes fall in chunks.
    #[test]
    fn the_index_is_the_same_at_any_thread_count() {
        let owned: Vec<[String; 2]> = (0..20_000)
            .map(|i| [format!("u_{}_{}", i % 97, i), format!("mod_{}", i % 13)])
            .collect();
        let n: Vec<[&str; 2]> = owned
            .iter()
            .map(|p| [p[0].as_str(), p[1].as_str()])
            .collect();
        let one = craft_kernel::serial(|| Trigrams::build(&n));
        let many = Trigrams::build(&n);
        assert_eq!(one.keys, many.keys);
        assert_eq!(one.start, many.start);
        assert_eq!(one.nodes, many.nodes);
        let c = many.candidates("*_42_*").unwrap();
        for m in scan(&n, "*_42_*") {
            assert!(c.contains(&m));
        }
    }
}
