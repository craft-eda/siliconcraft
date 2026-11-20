//! A writer of FST files with several data sections, and the VCD of the same trace. No tool of
//! the shells writes a file with more than one section that is small enough to hold in a test,
//! so the file is built by hand from a list of changes: the sections, the time tables, the
//! chains of every signal (raw, or LZ4 literals), the frame, the blackouts, the variables that
//! share a signal and the signals whose chain is an alias of another chain.

/// One section of a trace: its first and last time and its changes in the order of the file.
#[derive(Clone, Debug)]
pub struct Sect {
    pub start: u64,
    pub end: u64,
    /// Times of the time table that have no change (a section with no change at all has some).
    pub extra_times: Vec<u64>,
    /// `(time, signal, characters most significant first)`.
    pub events: Vec<(u64, usize, String)>,
}

/// A trace: signals of the given widths, the values at the start of the file (the frame of the
/// first section), the sections and the dump events.
#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub widths: Vec<u32>,
    /// The frame: one string of `width` characters per signal.
    pub initial: Vec<String>,
    pub sections: Vec<Sect>,
    /// `(time, active)`: a dump on or off.
    pub dumps: Vec<(u64, bool)>,
    /// Chains are written as LZ4 blocks (of literals) and not raw.
    pub lz4: bool,
    /// Variables that share the signal `var_aliases[j]` (the handle of the variable); they come
    /// after the variables of the signals and are named `a{j}`.
    pub var_aliases: Vec<usize>,
    /// `(signal, target)`: the chain of `signal` in a section is an alias of the chain of
    /// `target` in the table of the section. Set by [`Trace::with_chain_aliases`], which gives
    /// the signal the changes of its target.
    pub chain_aliases: Vec<(usize, usize)>,
    /// The packing byte of the sections (0 is LZ4, `b'4'`). A test of the limits sets another.
    pub pack: u8,
    /// The length that every packed chain states for its values (with `lz4`); the true length
    /// when `None`.
    pub claim: Option<u64>,
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn lz4_literals(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = data.len();
    if n < 15 {
        out.push((n as u8) << 4);
    } else {
        out.push(0xf0);
        let mut rest = n - 15;
        while rest >= 255 {
            out.push(255);
            rest -= 255;
        }
        out.push(rest as u8);
    }
    out.extend_from_slice(data);
    out
}

const RCV: &[u8; 8] = b"xzhuwl-?";

impl Trace {
    /// The name of signal `i`.
    pub fn name(i: usize) -> String {
        format!("s{i}")
    }

    /// The name of the variable `j` that shares a signal.
    pub fn alias_name(j: usize) -> String {
        format!("a{j}")
    }

    /// The same trace with signal `sig` an alias of the chain of `target` (`(sig, target)`
    /// pairs): the signal gets the values at the start and every change of its target, so the
    /// trace is the same trace as a VCD and as a file with no aliases, and the table of a
    /// section says that the chain is the target's.
    pub fn with_chain_aliases(&self, pairs: &[(usize, usize)]) -> Trace {
        let mut t = self.clone();
        for &(sig, target) in pairs {
            assert_eq!(
                self.widths[sig], self.widths[target],
                "an alias has the width"
            );
            let value = t.initial[target].clone();
            t.initial[sig] = value;
            for sect in &mut t.sections {
                // The change of the alias follows the change of its target, so the order of the
                // events in time stays.
                let mut events = Vec::with_capacity(sect.events.len());
                for e in sect.events.iter().filter(|e| e.1 != sig) {
                    events.push(e.clone());
                    if e.1 == target {
                        events.push((e.0, sig, e.2.clone()));
                    }
                }
                sect.events = events;
            }
        }
        t.chain_aliases = pairs.to_vec();
        t
    }

    fn times(s: &Sect) -> Vec<u64> {
        let mut t: Vec<u64> = s
            .events
            .iter()
            .map(|e| e.0)
            .chain(s.extra_times.iter().copied())
            .collect();
        t.sort_unstable();
        t.dedup();
        t
    }

    /// The chain of signal `sig` in the section: the bytes after the leading 0 that says the
    /// chain is not packed.
    fn chain(&self, s: &Sect, times: &[u64], sig: usize) -> Option<Vec<u8>> {
        if self.chain_aliases.iter().any(|a| a.0 == sig) {
            return None;
        }
        let mut out = Vec::new();
        let mut prev = 0usize;
        let mut any = false;
        for (t, i, chars) in &s.events {
            if *i != sig {
                continue;
            }
            any = true;
            let at = times.binary_search(t).expect("the time is in the table");
            let delta = (at - prev) as u64;
            prev = at;
            let w = self.widths[sig] as usize;
            assert_eq!(chars.len(), w, "a value of signal {sig}");
            if w == 1 {
                let c = chars.as_bytes()[0];
                match c {
                    b'0' | b'1' => varint((delta << 2) | (u64::from(c - b'0') << 1), &mut out),
                    other => {
                        let idx = RCV.iter().position(|&r| r == other).expect("value char");
                        varint((delta << 4) | ((idx as u64) << 1) | 1, &mut out);
                    }
                }
            } else {
                varint((delta << 1) | 1, &mut out);
                out.extend_from_slice(chars.as_bytes());
            }
        }
        any.then_some(out)
    }

    fn section(&self, s: &Sect, first: bool) -> Vec<u8> {
        let times = Self::times(s);
        let n = self.widths.len();
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(&0u64.to_be_bytes()); // the length, set at the end
        b.extend_from_slice(&s.start.to_be_bytes());
        b.extend_from_slice(&s.end.to_be_bytes());
        b.extend_from_slice(&0u64.to_be_bytes()); // memory
        // The frame.
        let frame: Vec<u8> = if first {
            self.initial.iter().flat_map(|v| v.bytes()).collect()
        } else {
            Vec::new()
        };
        varint(frame.len() as u64, &mut b);
        varint(frame.len() as u64, &mut b);
        varint(n as u64, &mut b);
        b.extend_from_slice(&frame);
        varint(n as u64, &mut b);
        b.push(if self.pack == 0 { b'4' } else { self.pack });
        // The chains: offset 1 is the first byte after the pack type.
        let mut data: Vec<u8> = Vec::new();
        let mut table: Vec<u8> = Vec::new();
        let mut skip = 0u64;
        let mut prev_len = 1u64;
        for sig in 0..n {
            // A signal whose chain is an alias: the table says where the chain is, and the
            // changes are the target's.
            let alias = self
                .chain_aliases
                .iter()
                .find(|a| a.0 == sig)
                .filter(|a| self.chain(s, &times, a.1).is_some());
            if let Some(&(_, target)) = alias {
                if skip > 0 {
                    varint(skip << 1, &mut table);
                    skip = 0;
                }
                varint(0, &mut table);
                varint(target as u64 + 1, &mut table);
                continue;
            }
            match self.chain(s, &times, sig) {
                None => skip += 1,
                Some(c) => {
                    if skip > 0 {
                        varint(skip << 1, &mut table);
                        skip = 0;
                    }
                    varint((prev_len << 1) | 1, &mut table);
                    // A raw chain has the number 0 before its bytes, a packed one the length
                    // of its bytes and then an LZ4 block.
                    let mut packed = Vec::new();
                    if self.lz4 {
                        varint(self.claim.unwrap_or(c.len() as u64), &mut packed);
                        packed.extend(lz4_literals(&c));
                    } else {
                        packed.push(0);
                        packed.extend_from_slice(&c);
                    }
                    prev_len = packed.len() as u64;
                    data.extend_from_slice(&packed);
                }
            }
        }
        b.extend_from_slice(&data);
        b.extend_from_slice(&table);
        b.extend_from_slice(&(table.len() as u64).to_be_bytes());
        // The time table: the first time and then the steps, raw.
        let mut tt = Vec::new();
        let mut last = 0u64;
        for &t in &times {
            varint(t - last, &mut tt);
            last = t;
        }
        b.extend_from_slice(&tt);
        b.extend_from_slice(&(tt.len() as u64).to_be_bytes());
        b.extend_from_slice(&(tt.len() as u64).to_be_bytes());
        b.extend_from_slice(&(times.len() as u64).to_be_bytes());
        let len = b.len() as u64;
        b[..8].copy_from_slice(&len.to_be_bytes());
        let mut out = vec![1u8];
        out.extend_from_slice(&b);
        out
    }

    /// The FST file.
    pub fn fst(&self) -> Vec<u8> {
        let end = self.sections.iter().map(|s| s.end).max().unwrap_or(0);
        let mut f = vec![0u8];
        f.extend_from_slice(&329u64.to_be_bytes());
        f.extend_from_slice(&0u64.to_be_bytes()); // start
        f.extend_from_slice(&end.to_be_bytes());
        f.extend_from_slice(&std::f64::consts::E.to_le_bytes());
        f.extend_from_slice(&[0u8; 8 * 5]);
        f.push((-9i8).cast_unsigned());
        f.extend_from_slice(&[0u8; 128 + 119]);
        f.push(0);
        f.extend_from_slice(&0u64.to_be_bytes());
        for (i, s) in self.sections.iter().enumerate() {
            f.extend(self.section(s, i == 0));
        }
        if !self.dumps.is_empty() {
            let mut p = Vec::new();
            varint(self.dumps.len() as u64, &mut p);
            let mut last = 0u64;
            for &(t, active) in &self.dumps {
                p.push(u8::from(active));
                varint(t - last, &mut p);
                last = t;
            }
            f.push(2);
            f.extend_from_slice(&(8 + p.len() as u64).to_be_bytes());
            f.extend_from_slice(&p);
        }
        let mut g = Vec::new();
        for &w in &self.widths {
            varint(u64::from(w), &mut g);
        }
        f.push(3);
        f.extend_from_slice(&(24 + g.len() as u64).to_be_bytes());
        f.extend_from_slice(&(g.len() as u64).to_be_bytes());
        f.extend_from_slice(&(self.widths.len() as u64).to_be_bytes());
        f.extend_from_slice(&g);
        // The hierarchy: a scope and one variable per signal.
        let mut h = vec![254u8, 0];
        h.extend_from_slice(b"top\0\0");
        for (i, &w) in self.widths.iter().enumerate() {
            h.extend_from_slice(&[16, 0]);
            h.extend_from_slice(Self::name(i).as_bytes());
            h.push(0);
            varint(u64::from(w), &mut h);
            varint(0, &mut h);
        }
        for (j, &target) in self.var_aliases.iter().enumerate() {
            h.extend_from_slice(&[16, 0]);
            h.extend_from_slice(Self::alias_name(j).as_bytes());
            h.push(0);
            varint(u64::from(self.widths[target]), &mut h);
            varint(target as u64 + 1, &mut h);
        }
        h.push(255);
        let packed = lz4_literals(&h);
        f.push(6);
        f.extend_from_slice(&(16 + packed.len() as u64).to_be_bytes());
        f.extend_from_slice(&(h.len() as u64).to_be_bytes());
        f.extend_from_slice(&packed);
        f
    }

    /// The VCD of the same trace: the values at the start, every change, the dump events.
    pub fn vcd(&self) -> String {
        let mut o = String::from("$timescale 1 ns $end\n$scope module top $end\n");
        for (i, &w) in self.widths.iter().enumerate() {
            o.push_str(&format!("$var wire {w} v{i} {} $end\n", Self::name(i)));
        }
        for (j, &target) in self.var_aliases.iter().enumerate() {
            let w = self.widths[target];
            o.push_str(&format!(
                "$var wire {w} v{target} {} $end\n",
                Self::alias_name(j)
            ));
        }
        o.push_str("$upscope $end\n$enddefinitions $end\n");
        let value = |sig: usize, chars: &str| -> String {
            if self.widths[sig] == 1 {
                format!("{chars}v{sig}\n")
            } else {
                format!("b{chars} v{sig}\n")
            }
        };
        // Every event with its place in the file, so that the order is that of the file.
        let mut rows: Vec<(u64, u8, String)> = Vec::new();
        for (sig, v) in self.initial.iter().enumerate() {
            rows.push((self.sections[0].start, 0, value(sig, v)));
        }
        for s in &self.sections {
            for (t, sig, chars) in &s.events {
                rows.push((*t, 1, value(*sig, chars)));
            }
        }
        let mut i = 0usize;
        let mut cur: Option<u64> = None;
        let mut dumps = self.dumps.iter().peekable();
        // A dump on goes before the changes of its time and a dump off after them.
        let emit_dump = |o: &mut String, active: bool| {
            o.push_str(if active {
                "$dumpon\n$end\n"
            } else {
                "$dumpoff\n$end\n"
            });
        };
        while i < rows.len() {
            let t = rows[i].0;
            while let Some(&&(dt, active)) = dumps.peek() {
                if dt < t || (dt == t && active) {
                    if cur != Some(dt) {
                        o.push_str(&format!("#{dt}\n"));
                        cur = Some(dt);
                    }
                    emit_dump(&mut o, active);
                    dumps.next();
                } else {
                    break;
                }
            }
            if cur != Some(t) {
                o.push_str(&format!("#{t}\n"));
                cur = Some(t);
            }
            o.push_str(&rows[i].2);
            i += 1;
        }
        for &(dt, active) in dumps {
            if cur != Some(dt) {
                o.push_str(&format!("#{dt}\n"));
                cur = Some(dt);
            }
            emit_dump(&mut o, active);
        }
        let end = self.sections.iter().map(|s| s.end).max().unwrap_or(0);
        if cur != Some(end) {
            o.push_str(&format!("#{end}\n"));
        }
        o
    }

    /// The same trace in one section.
    pub fn one_section(&self) -> Trace {
        let mut t = self.clone();
        let start = self.sections[0].start;
        let end = self.sections.iter().map(|s| s.end).max().unwrap_or(0);
        t.sections = vec![Sect {
            start,
            end,
            extra_times: self
                .sections
                .iter()
                .flat_map(|s| s.extra_times.iter().copied())
                .collect(),
            events: self
                .sections
                .iter()
                .flat_map(|s| s.events.iter().cloned())
                .collect(),
        }];
        t
    }
}

/// A trace of `widths.len()` signals: signal 0 is the clock, the others change at the edges
/// with a probability, sometimes twice at one time and sometimes to X or Z, from a fixed
/// generator. The events are cut into `cuts` sections of about equal size; the first section
/// starts before the first change (so it has a frame), and a cut that falls inside one time
/// puts the rest of the time's changes in the next section.
pub fn generated(widths: &[u32], steps: u64, cuts: usize, seed: u64) -> Trace {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state >> 33
    };
    let value = |bits: usize, r: &mut dyn FnMut() -> u64| -> String {
        (0..bits)
            .map(|_| match r() % 23 {
                0 => 'x',
                1 => 'z',
                n if n % 2 == 0 => '1',
                _ => '0',
            })
            .collect()
    };
    let initial: Vec<String> = widths
        .iter()
        .map(|&w| value(w as usize, &mut next))
        .collect();
    let mut events: Vec<(u64, usize, String)> = Vec::new();
    let mut clock = false;
    for step in 1..=steps {
        let t = 5 * step;
        clock = !clock;
        events.push((t, 0, if clock { "1".into() } else { "0".into() }));
        for (sig, &w) in widths.iter().enumerate().skip(1) {
            match next() % 7 {
                0 | 1 => events.push((t, sig, value(w as usize, &mut next))),
                2 => {
                    // Two changes at one time.
                    events.push((t, sig, value(w as usize, &mut next)));
                    events.push((t, sig, value(w as usize, &mut next)));
                }
                _ => {}
            }
        }
    }
    let per = events.len().div_ceil(cuts.max(1));
    let mut sections = Vec::new();
    let mut from = 0usize;
    while from < events.len() {
        let to = (from + per).min(events.len());
        let group = events[from..to].to_vec();
        let start = if sections.is_empty() { 0 } else { group[0].0 };
        let end = group.last().map_or(start, |e| e.0);
        sections.push(Sect {
            start,
            end,
            extra_times: Vec::new(),
            events: group,
        });
        from = to;
    }
    Trace {
        widths: widths.to_vec(),
        initial,
        sections,
        ..Trace::default()
    }
}

/// A trace of a clock (signal 0, toggling at every step) and signals of the given widths that
/// change `changes[sig]` times each (the first steps), to a value of random 0 and 1: chains of
/// `changes * (1 + width)` bytes, to put chains apart or past the limit of a read. One section.
pub fn wide(widths: &[u32], changes: &[usize], steps: u64, seed: u64) -> Trace {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state >> 33
    };
    let mut events: Vec<(u64, usize, String)> = Vec::new();
    let mut clock = false;
    for step in 1..=steps {
        let t = 5 * step;
        clock = !clock;
        events.push((t, 0, if clock { "1".into() } else { "0".into() }));
        for (sig, &w) in widths.iter().enumerate().skip(1) {
            if (step as usize) <= changes[sig] {
                let v: String = (0..w)
                    .map(|_| if next() % 2 == 0 { '0' } else { '1' })
                    .collect();
                events.push((t, sig, v));
            }
        }
    }
    let end = 5 * steps;
    Trace {
        widths: widths.to_vec(),
        initial: widths.iter().map(|&w| "0".repeat(w as usize)).collect(),
        sections: vec![Sect {
            start: 0,
            end,
            extra_times: Vec::new(),
            events,
        }],
        ..Trace::default()
    }
}
