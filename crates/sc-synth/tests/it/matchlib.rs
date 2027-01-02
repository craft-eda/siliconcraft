//! The usable library: NPN classes, matches, `dont_use` from the Liberty flag and the knob, the
//! sequential, three-state and tie indexes, and the area estimate.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; f and g are functions, k the variable count, t a transform"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use craft_api::diag::{API0003, Diagnostic, Severity};
use craft_api::knob::{KnobValue, KnobValues};
use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId};
use craft_db::library::{
    DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection,
    PinUse, SeqKind, Symmetry,
};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::codes::{SYN0301, SYN0302, SYN0303, SYN0304, SYN0305};
use sc_synth::matchlib::npn::{self, Transform, apply, canonical, mask};
use sc_synth::{DontUse, Match, MatchLib, usable};

// ---- a small deterministic generator --------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn random_transform(r: &mut Rng, k: u8) -> Transform {
    let mut t = Transform::identity();
    let kk = usize::from(k);
    for i in (1..kk).rev() {
        let j = usize::try_from(r.below(i as u64 + 1)).unwrap();
        t.perm.swap(i, j);
    }
    t.in_neg = u8::try_from(r.below(1 << k)).unwrap();
    t.out_neg = r.below(2) == 1;
    t
}

// ---- NPN classes ----------------------------------------------------------------------------

fn find(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x];
    }
    x
}

/// The classes of the functions of `k` variables by union-find over the generators of the NPN
/// group (swap two neighbouring inputs, negate an input, negate the output), each applied by
/// the definition. This does not use `canonical`.
fn orbits(k: u8) -> Vec<usize> {
    let n = 1usize << (1u32 << k);
    let mut parent: Vec<usize> = (0..n).collect();
    let mut gens = Vec::new();
    for i in 0..usize::from(k) {
        if i + 1 < usize::from(k) {
            let mut t = Transform::identity();
            t.perm.swap(i, i + 1);
            gens.push(t);
        }
        let mut t = Transform::identity();
        t.in_neg = 1 << i;
        gens.push(t);
    }
    let mut t = Transform::identity();
    t.out_neg = true;
    gens.push(t);
    for f in 0..n {
        for g in &gens {
            let h = usize::try_from(apply(f as u64, k, g)).unwrap();
            let (a, b) = (find(&mut parent, f), find(&mut parent, h));
            if a != b {
                parent[a.max(b)] = a.min(b);
            }
        }
    }
    (0..n).map(|f| find(&mut parent, f)).collect()
}

#[test]
fn npn_classes_of_2_input_functions() {
    // [BurchLong92] section 2: functions are NPN-equivalent when negating inputs, permuting
    // inputs and negating the output turn one into the other. The 16 functions of two inputs
    // fall into four classes: the constants, the single-input functions and their negations,
    // the AND-like functions (one or three rows set) and the XOR-like functions.
    let mut classes: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for f in 0..16u64 {
        classes.entry(canonical(f, 2).0).or_default().push(f);
    }
    let mut members: Vec<Vec<u64>> = classes.into_values().collect();
    members.sort();
    assert_eq!(
        members,
        vec![
            vec![0b0000, 0b1111],
            vec![
                0b0001, 0b0010, 0b0100, 0b0111, 0b1000, 0b1011, 0b1101, 0b1110
            ],
            vec![0b0011, 0b0101, 0b1010, 0b1100],
            vec![0b0110, 0b1001],
        ]
    );
}

#[test]
fn npn_classes_equal_the_orbits_of_the_group() {
    for k in 1..=4u8 {
        let orbit = orbits(k);
        let n = 1u64 << (1u32 << k);
        let mut by_canon: BTreeMap<u64, BTreeSet<usize>> = BTreeMap::new();
        for f in 0..n {
            by_canon
                .entry(canonical(f, k).0)
                .or_default()
                .insert(orbit[usize::try_from(f).unwrap()]);
        }
        // Two functions share a canonical form exactly when they share an orbit.
        let mut seen = BTreeSet::new();
        for (c, o) in &by_canon {
            assert_eq!(o.len(), 1, "k = {k}: canonical {c} spans several orbits");
            assert!(
                seen.insert(*o.iter().next().unwrap()),
                "k = {k}: orbit split"
            );
        }
        let orbits_n: BTreeSet<_> = orbit.iter().collect();
        assert_eq!(by_canon.len(), orbits_n.len(), "k = {k}");
    }
}

#[test]
fn npn_canonical_is_invariant() {
    let mut r = Rng(1992);
    for case in 0..1000 {
        let k = u8::try_from(1 + r.below(6)).unwrap();
        let f = r.next() & mask(k);
        let t = random_transform(&mut r, k);
        let g = apply(f, k, &t);
        let (cf, tf) = canonical(f, k);
        let (cg, tg) = canonical(g, k);
        assert_eq!(cf, cg, "case {case}: k = {k}, f = {f:#x}, t = {t:?}");
        assert_eq!(apply(f, k, &tf), cf, "case {case}");
        assert_eq!(apply(g, k, &tg), cg, "case {case}");
    }
}

#[test]
fn npn_canonical_separates_classes() {
    // A mutation guard: functions of different classes must not share a form. AND2 and XOR2
    // differ, and so do the 3-input AND and the 3-input majority.
    assert_ne!(canonical(0b1000, 2).0, canonical(0b0110, 2).0);
    assert_ne!(canonical(0x80, 3).0, canonical(0xE8, 3).0);
    assert_eq!(canonical(0x80, 3).0, canonical(0xFE, 3).0, "AND3 and OR3");
    assert_eq!(npn::mask(2), 0xF);
}

// ---- libraries ------------------------------------------------------------------------------

pub(crate) fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        thresholds: craft_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

pub(crate) fn master(name: &str, area: f64, pins: Vec<MasterPin>) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// A combinational cell: inputs `A`, `B`, ..., output `Y` with function `bits`.
pub(crate) fn comb(name: &str, area: f64, k: u8, bits: u64) -> Master {
    let mut pins: Vec<MasterPin> = (0..k)
        .map(|i| pin(&char::from(b'A' + i).to_string(), PinDirection::Input, None))
        .collect();
    let vars = (0..u16::from(k)).map(FnVar::Pin).collect();
    pins.push(pin(
        "Y",
        PinDirection::Output,
        Some(Function::TruthTable { vars, bits }),
    ));
    master(name, area, pins)
}

fn flagged(mut m: Master) -> Master {
    m.dont_use = true;
    m
}

fn tie_cell(name: &str, area: f64) -> Master {
    let c = |v: u64| {
        Some(Function::TruthTable {
            vars: Vec::new(),
            bits: v,
        })
    };
    master(
        name,
        area,
        vec![
            pin("HI", PinDirection::Output, c(1)),
            pin("LO", PinDirection::Output, c(0)),
        ],
    )
}

fn tri_state_cell(name: &str, area: f64) -> Master {
    let mut z = pin(
        "Z",
        PinDirection::Output,
        Some(Function::TruthTable {
            vars: vec![FnVar::Pin(0)],
            bits: 0b10,
        }),
    );
    z.three_state = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(1)],
        bits: 0b01,
    });
    master(
        name,
        area,
        vec![
            pin("A", PinDirection::Input, None),
            pin("TE", PinDirection::Input, None),
            z,
        ],
    )
}

fn libset(mut masters: Vec<Master>) -> LibSet {
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "built".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "built.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

pub(crate) const AND2: u64 = 0b1000;
pub(crate) const NAND2: u64 = 0b0111;
pub(crate) const NOR2: u64 = 0b0001;
pub(crate) const OR2: u64 = 0b1110;
pub(crate) const XOR2: u64 = 0b0110;
const XNOR2: u64 = 0b1001;
const INV: u64 = 0b01;
const BUF: u64 = 0b10;

/// A library with the cells every test needs and a few more.
fn base_cells() -> Vec<Master> {
    vec![
        comb("inv_1", 3.0, 1, INV),
        comb("inv_2", 4.0, 1, INV),
        comb("buf_1", 4.0, 1, BUF),
        comb("nand2_1", 4.0, 2, NAND2),
        comb("nor2_1", 4.0, 2, NOR2),
        comb("and2_1", 6.0, 2, AND2),
        comb("or2_1", 6.0, 2, OR2),
        comb("xor2_1", 9.0, 2, XOR2),
        comb("xnor2_1", 9.0, 2, XNOR2),
        // AOI21: !((A & B) | C), rows with bit0 = A, bit1 = B, bit2 = C.
        comb("aoi21_1", 5.0, 3, 0b0000_0111),
    ]
}

pub(crate) fn built(extra: Vec<Master>) -> LibSet {
    let mut v = base_cells();
    v.extend(extra);
    libset(v)
}

pub(crate) fn lib(libs: &LibSet, d: &DontUse) -> MatchLib {
    MatchLib::new(libs, d).unwrap()
}

pub(crate) fn name(libs: &LibSet, c: LibCellId) -> &str {
    &libs.master(c).name
}

pub(crate) fn names(libs: &LibSet, m: &[Match]) -> Vec<String> {
    m.iter().map(|m| name(libs, m.cell).to_owned()).collect()
}

/// The value of a match at the leaf row `w`, by the documentation of `Match`.
fn eval_match(cell_bits: u64, k: u8, m: &Match, w: u32) -> u64 {
    let mut idx = 0u32;
    for i in 0..usize::from(k) {
        let leaf = (w >> m.perm[i]) & 1;
        let neg = u32::from((m.in_neg >> i) & 1);
        idx |= (leaf ^ neg) << i;
    }
    ((cell_bits >> idx) & 1) ^ u64::from(m.out_neg)
}

fn bits_of(libs: &LibSet, c: LibCellId) -> (u8, u64) {
    let m = libs.master(c);
    let out = m
        .pins
        .iter()
        .find(|p| p.direction == PinDirection::Output)
        .unwrap();
    let Some(Function::TruthTable { vars, bits }) = &out.function else {
        panic!("{} has no truth table", m.name)
    };
    (
        u8::try_from(vars.len()).unwrap(),
        *bits & mask(u8::try_from(vars.len()).unwrap()),
    )
}

/// Every `(cell, transform)` that makes `cell` equal `f` by the definition of `Match`, found by
/// trying all of them.
fn brute_force(libs: &LibSet, f: u64, k: u8, cells: &[LibCellId]) -> BTreeSet<LibCellId> {
    let mut out = BTreeSet::new();
    for &c in cells {
        let (ck, cb) = bits_of(libs, c);
        if ck != k {
            continue;
        }
        let mut perm: Vec<u8> = (0..k).collect();
        let mut found = false;
        permute(&mut perm, 0, &mut |p| {
            for neg in 0..(1u8 << k) {
                for o in [false, true] {
                    let mut m = Match {
                        cell: c,
                        perm: [0, 1, 2, 3, 4, 5],
                        in_neg: neg,
                        out_neg: o,
                        area: 0.0,
                    };
                    m.perm[..p.len()].copy_from_slice(p);
                    if (0..(1u32 << k)).all(|w| eval_match(cb, k, &m, w) == (f >> w) & 1) {
                        found = true;
                    }
                }
            }
        });
        if found {
            out.insert(c);
        }
    }
    out
}

fn permute(p: &mut Vec<u8>, i: usize, f: &mut impl FnMut(&[u8])) {
    if i == p.len() {
        f(p);
        return;
    }
    for j in i..p.len() {
        p.swap(i, j);
        permute(p, i + 1, f);
        p.swap(i, j);
    }
}

#[test]
fn matches_reproduce_the_target_and_find_every_cell() {
    let libs = built(vec![]);
    let ml = lib(&libs, &DontUse::none());
    let all: Vec<LibCellId> = (0..libs.cell_count()).map(LibCellId::new).collect();
    for k in 1..=3u8 {
        for f in 0..(1u64 << (1u32 << k)) {
            let got = ml.matches(f, k);
            for m in &got {
                let (ck, cb) = bits_of(&libs, m.cell);
                assert_eq!(ck, k);
                for w in 0..(1u32 << k) {
                    assert_eq!(
                        eval_match(cb, k, m, w),
                        (f >> w) & 1,
                        "k = {k}, f = {f:#x}, cell {}, row {w}",
                        name(&libs, m.cell)
                    );
                }
                assert_eq!(m.area, libs.master(m.cell).area_um2.unwrap());
            }
            let found: BTreeSet<_> = got.iter().map(|m| m.cell).collect();
            assert_eq!(found, brute_force(&libs, f, k, &all), "k = {k}, f = {f:#x}");
        }
    }
}

#[test]
fn matches_are_sorted_by_area_then_cell_id() {
    let libs = built(vec![
        comb("nand2_2", 4.0, 2, NAND2),
        comb("and2_0", 3.5, 2, AND2),
        comb("nor2_9", 8.0, 2, NOR2),
    ]);
    let ml = lib(&libs, &DontUse::none());
    let got = ml.matches(NAND2, 2);
    // and2_0 3.5, then nand2_1 and nand2_2 and nor2_1 at 4.0 by cell ID, then or2_1 and
    // and2_1 at 6.0, then nor2_9.
    assert_eq!(
        names(&libs, &got),
        [
            "and2_0", "nand2_1", "nand2_2", "nor2_1", "and2_1", "or2_1", "nor2_9"
        ]
    );
    // The same cells for every member of the class.
    let again: BTreeSet<_> = ml.matches(AND2, 2).iter().map(|m| m.cell).collect();
    assert_eq!(again, got.iter().map(|m| m.cell).collect());
    assert_eq!(ml.matches(0b0000, 2).len(), 0);
    assert_eq!(ml.matches(AND2, 0).len(), 0);
    assert_eq!(ml.matches(AND2, 7).len(), 0);
}

#[test]
fn two_builds_agree() {
    let libs = built(vec![comb("nand2_2", 4.0, 2, NAND2)]);
    let a = lib(&libs, &DontUse::none());
    let b = lib(&libs, &DontUse::none());
    assert_eq!(a.matchable(), b.matchable());
    for f in 0..256u64 {
        assert_eq!(a.matches(f, 3), b.matches(f, 3));
    }
    assert_eq!(a.estimate(), b.estimate());
}

// ---- dont_use -------------------------------------------------------------------------------

#[test]
fn liberty_dont_use_flag_honoured() {
    let libs = built(vec![
        flagged(comb("nand2_0", 2.0, 2, NAND2)),
        comb("nand2_2", 5.0, 2, NAND2),
    ]);
    let ml = lib(&libs, &DontUse::none());
    let got = names(&libs, &ml.matches(NAND2, 2));
    assert!(!got.iter().any(|n| n == "nand2_0"), "{got:?}");
    assert_eq!(got[0], "nand2_1", "the smallest usable cell comes first");
    assert!(!ml.matchable().iter().any(|c| name(&libs, *c) == "nand2_0"));
    // The flag makes `usable` false by itself.
    let id = libs.cell("nand2_0").unwrap();
    assert!(!usable(libs.master(id), &DontUse::none()));
    // An unflagged copy is matched.
    let libs = built(vec![comb("nand2_0", 2.0, 2, NAND2)]);
    let ml = lib(&libs, &DontUse::none());
    assert_eq!(names(&libs, &ml.matches(NAND2, 2))[0], "nand2_0");
}

#[test]
fn knob_patterns_keep_cells_out() {
    let libs = built(vec![
        comb("nand2_2", 5.0, 2, NAND2),
        comb("nand2_16", 5.5, 2, NAND2),
        comb("nand2b_1", 5.5, 2, 0b1011),
    ]);
    let pats = |p: &[&str]| DontUse::new(&p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    // `?` stands for exactly one character: nand2_1 and nand2_2, not nand2_16 or nand2b_1.
    let d = pats(&["nand2_?"]).unwrap();
    let ml = lib(&libs, &d);
    let got = names(&libs, &ml.matches(NAND2, 2));
    assert!(
        !got.iter().any(|n| n == "nand2_1" || n == "nand2_2"),
        "{got:?}"
    );
    assert!(got.iter().any(|n| n == "nand2_16"), "{got:?}");
    assert!(got.iter().any(|n| n == "nand2b_1"), "{got:?}");
    // `*` runs over any characters, also none.
    let d = pats(&["nand2*"]).unwrap();
    let got = names(&libs, &lib(&libs, &d).matches(NAND2, 2));
    assert!(!got.iter().any(|n| n.starts_with("nand2")), "{got:?}");
    // The pattern matches the whole name.
    let d = pats(&["nand2"]).unwrap();
    assert!(!d.matches("nand2_1"));
    assert!(d.matches("nand2"));
    // An escaped wildcard is a plain character.
    let d = pats(&["a\\*b"]).unwrap();
    assert!(d.matches("a*b") && !d.matches("axb"));
    // The knob and the flag together; either one alone keeps the cell out.
    let libs = built(vec![flagged(comb("nand2_0", 1.0, 2, NAND2))]);
    let d = pats(&["nand2_1"]).unwrap();
    let got = names(&libs, &lib(&libs, &d).matches(NAND2, 2));
    assert!(
        !got.iter().any(|n| n == "nand2_0" || n == "nand2_1"),
        "{got:?}"
    );
}

#[test]
fn invalid_patterns_are_syn0303() {
    let list = ["ok*", "", "tail\\", "fine\\*"].map(String::from);
    let diags = DontUse::new(&list).unwrap_err();
    assert_eq!(diags.len(), 2);
    for d in &diags {
        assert_eq!(*d.code(), SYN0303);
        assert_eq!(d.severity(), Severity::Error);
    }
    assert!(diags[0].message.contains("entry 1"), "{}", diags[0].message);
    assert!(diags[0].message.contains("empty"), "{}", diags[0].message);
    assert!(diags[1].message.contains("entry 2"), "{}", diags[1].message);
    assert!(diags[1].message.contains("tail\\"), "{}", diags[1].message);
    assert!(DontUse::new(&[]).is_ok());
}

#[test]
fn special_purpose_cells_are_not_usable() {
    use craft_db::library::SpecialRole;
    let roles = [
        SpecialRole::Isolation,
        SpecialRole::ClockIsolation,
        SpecialRole::LevelShifter(None),
        SpecialRole::AlwaysOn,
        SpecialRole::Retention(None),
        SpecialRole::Switch("fine_grain".to_owned()),
        SpecialRole::BackupSupply,
    ];
    for role in roles {
        let mut special = comb("nand2_0", 2.0, 2, NAND2);
        special.special = vec![role.clone()];
        let libs = built(vec![special]);
        let id = libs.cell("nand2_0").unwrap();
        let none = DontUse::none();
        assert!(!usable(libs.master(id), &none), "{role:?}");
        assert_eq!(
            sc_synth::matchlib::unusable_reason(libs.master(id), &none),
            Some(sc_synth::Reason::Special)
        );
        // Not matched, not indexed, and the pattern or the flag name the user's choice first.
        let ml = lib(&libs, &none);
        let got = names(&libs, &ml.matches(NAND2, 2));
        assert!(!got.iter().any(|n| n == "nand2_0"), "{got:?}");
        assert!(ml.excluded(NAND2, 2).iter().any(|e| e.name == "nand2_0"));
        let d = DontUse::new(&["nand2_0".to_owned()]).unwrap();
        assert_eq!(
            sc_synth::matchlib::unusable_reason(libs.master(id), &d),
            Some(sc_synth::Reason::Pattern)
        );
        // A cell of the RTL stays, with the note.
        let n = none.fixed_cell_note(libs.master(id), "u7").unwrap();
        assert_eq!(*n.code(), SYN0305);
        assert_eq!(n.severity(), Severity::Note);
        assert!(
            n.message.contains("u7") && n.message.contains("special-purpose"),
            "{}",
            n.message
        );
    }
}

#[test]
fn fixed_cell_from_the_rtl_is_a_note() {
    let libs = built(vec![flagged(comb("nand2_0", 2.0, 2, NAND2))]);
    let d = DontUse::new(&["nor2_*".to_owned()]).unwrap();
    let note = |n: &str| d.fixed_cell_note(libs.master(libs.cell(n).unwrap()), "u_core/g1");
    let n = note("nand2_0").unwrap();
    assert_eq!(*n.code(), SYN0302);
    assert_eq!(n.severity(), Severity::Note);
    assert!(
        n.message.contains("u_core/g1") && n.message.contains("nand2_0"),
        "{}",
        n.message
    );
    assert!(
        n.message.contains("Liberty") || n.message.contains("dont_use"),
        "{}",
        n.message
    );
    let n = note("nor2_1").unwrap();
    assert!(n.message.contains("synth.dont_use"), "{}", n.message);
    assert!(note("nand2_1").is_none());
}

#[test]
fn missing_inverter_and_functions_are_errors() {
    let codes = |r: Result<MatchLib, Vec<Diagnostic>>| -> Vec<String> {
        r.unwrap_err()
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect()
    };
    // No inverter at all.
    let v: Vec<Master> = base_cells()
        .into_iter()
        .filter(|m| !m.name.starts_with("inv"))
        .collect();
    let libs = libset(v);
    let e = MatchLib::new(&libs, &DontUse::none()).unwrap_err();
    assert_eq!(e.len(), 1);
    assert_eq!(*e[0].code(), SYN0304);
    // The inverters are there but not usable: one by the flag, one by the knob.
    let mut v = base_cells();
    for m in &mut v {
        if m.name == "inv_1" {
            m.dont_use = true;
        }
    }
    let libs = libset(v);
    let d = DontUse::new(&["inv_2".to_owned()]).unwrap();
    assert_eq!(codes(MatchLib::new(&libs, &d)), ["SYN0304"]);
    assert!(MatchLib::new(&libs, &DontUse::none()).is_ok());
    // The smaller inverter wins when both are usable.
    let libs = libset(base_cells());
    let ml = lib(&libs, &DontUse::none());
    assert_eq!(name(&libs, ml.inverter().0), "inv_1");
    assert_eq!(ml.inverter().1, 3.0);
    // A library with only an XOR is accepted when it has an inverter.
    let v = vec![comb("xor2_1", 9.0, 2, XOR2), comb("inv_1", 3.0, 1, INV)];
    let ml = MatchLib::new(&libset(v), &DontUse::none()).unwrap();
    assert_eq!(ml.estimate().and2_um2, None);
    assert_eq!(ml.estimate().xor2_um2, Some(9.0));
    // No inverter: one error.
    let v = vec![comb("xor2_1", 9.0, 2, XOR2)];
    assert_eq!(
        codes(MatchLib::new(&libset(v), &DontUse::none())),
        ["SYN0304"]
    );
}

#[test]
fn a_function_nothing_covers_is_syn0301() {
    // No XOR or XNOR is usable: the library is accepted, the XOR price is missing and a
    // request for the function is SYN0301.
    let libs = built(vec![]);
    let d = DontUse::new(&["*xor*".to_owned(), "*xnor*".to_owned()]).unwrap();
    let ml = lib(&libs, &d);
    assert_eq!(ml.estimate().xor2_um2, None);
    assert_eq!(ml.estimate().and2_um2, Some(4.0));
    let e = ml.require(XOR2, 2).unwrap_err();
    assert_eq!(*e.code(), SYN0301);
    assert_eq!(e.severity(), Severity::Error);
    assert!(
        e.message.contains("0x6") && e.message.contains("2 inputs"),
        "{}",
        e.message
    );
    // Every phase of the function is refused alike, and a covered function passes.
    assert_eq!(*ml.require(XNOR2, 2).unwrap_err().code(), SYN0301);
    assert!(ml.require(NAND2, 2).is_ok());
    assert!(lib(&libs, &DontUse::none()).require(XOR2, 2).is_ok());
}

// ---- the area estimate ----------------------------------------------------------------------

#[test]
fn estimate_from_library() {
    let libs = built(vec![]);
    let e = lib(&libs, &DontUse::none()).estimate();
    // Any phase counts: nand2_1 and nor2_1 (4.0) beat and2_1 and or2_1 (6.0); xor2_1 and
    // xnor2_1 are both 9.0.
    assert_eq!(e.and2_um2, Some(4.0));
    assert_eq!(e.xor2_um2, Some(9.0));
    // A smaller XNOR sets the XOR price too.
    let libs = built(vec![comb("xnor2_0", 7.5, 2, XNOR2)]);
    assert_eq!(lib(&libs, &DontUse::none()).estimate().xor2_um2, Some(7.5));
    // The estimate follows dont_use: the flag and the knob move it up.
    let libs = built(vec![flagged(comb("and2_0", 2.0, 2, AND2))]);
    assert_eq!(lib(&libs, &DontUse::none()).estimate().and2_um2, Some(4.0));
    let libs = built(vec![comb("and2_0", 2.0, 2, AND2)]);
    assert_eq!(lib(&libs, &DontUse::none()).estimate().and2_um2, Some(2.0));
    let d = DontUse::new(&["and2_0".to_owned()]).unwrap();
    assert_eq!(lib(&libs, &d).estimate().and2_um2, Some(4.0));
    let d = DontUse::new(&[
        "nand2_*".to_owned(),
        "nor2_*".to_owned(),
        "and2_0".to_owned(),
    ])
    .unwrap();
    assert_eq!(lib(&libs, &d).estimate().and2_um2, Some(6.0));
    // No class left: no price, and the library is still accepted.
    let d = DontUse::new(&["x*".to_owned()]).unwrap();
    assert_eq!(lib(&libs, &d).estimate().xor2_um2, None);
}

// ---- sequential, three-state and tie cells --------------------------------------------------

#[test]
fn special_cells_are_indexed() {
    let libs = built(vec![
        tie_cell("tie_b", 4.0),
        tie_cell("tie_a", 3.0),
        flagged(tie_cell("tie_0", 1.0)),
        tri_state_cell("ebuf_2", 8.0),
        tri_state_cell("ebuf_1", 6.0),
    ]);
    let ml = lib(&libs, &DontUse::none());
    let tie_names: Vec<_> = ml.ties().iter().map(|t| name(&libs, t.cell)).collect();
    assert_eq!(tie_names, ["tie_a", "tie_b"]);
    let (c, p) = ml.tie(true).unwrap();
    assert_eq!(
        (name(&libs, c), libs.master(c).pins[p].name.as_str()),
        ("tie_a", "HI")
    );
    let (c, p) = ml.tie(false).unwrap();
    assert_eq!(
        (name(&libs, c), libs.master(c).pins[p].name.as_str()),
        ("tie_a", "LO")
    );
    let tri: Vec<_> = ml.tristates().iter().map(|t| name(&libs, t.cell)).collect();
    assert_eq!(tri, ["ebuf_1", "ebuf_2"]);
    // Neither kind is a match candidate.
    let matchable: Vec<_> = ml
        .matchable()
        .iter()
        .map(|c| name(&libs, *c).to_owned())
        .collect();
    assert!(
        !matchable
            .iter()
            .any(|n| n.starts_with("tie") || n.starts_with("ebuf"))
    );
    // The knob removes a tie cell and a three-state cell.
    let d = DontUse::new(&["tie_a".to_owned(), "ebuf_1".to_owned()]).unwrap();
    let ml = lib(&libs, &d);
    assert_eq!(name(&libs, ml.tie(false).unwrap().0), "tie_b");
    assert_eq!(ml.tristates().len(), 1);
    let d = DontUse::new(&["tie_?".to_owned()]).unwrap();
    assert!(lib(&libs, &d).tie(true).is_none());
}

// ---- sky130 ---------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

pub(crate) fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// The `dont_use` list of the reference script.
fn bench_dont_use() -> Vec<String> {
    let path = std::path::Path::new(crate::manifest_dir()).join("../../bench/reference/synth.toml");
    let t: toml::Table = std::fs::read_to_string(path).unwrap().parse().unwrap();
    t["library"]["sky130_hd"]["dont_use"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn dont_use_cell_is_never_matched() {
    let libs = sky130();
    let list = bench_dont_use();
    assert!(list.len() > 30);
    for n in &list {
        assert!(libs.cell(n).is_some(), "{n} is not in the library");
    }
    let base = lib(libs, &DontUse::none());
    let listed: BTreeSet<LibCellId> = list.iter().map(|n| libs.cell(n).unwrap()).collect();
    let before: BTreeSet<_> = base.matchable().into_iter().collect();
    // The test can fail: some listed cells are matchable without the list.
    let hit: Vec<_> = listed.intersection(&before).collect();
    assert!(!hit.is_empty(), "no listed cell is matchable at all");
    let d = DontUse::new(&list).unwrap();
    let ml = lib(libs, &d);
    let after: BTreeSet<_> = ml.matchable().into_iter().collect();
    assert!(after.is_disjoint(&listed));
    // Nothing else changed.
    let expect: BTreeSet<_> = before.difference(&listed).copied().collect();
    assert_eq!(after, expect);
    // Not through `matches` either, for every function of up to 3 inputs.
    for k in 1..=3u8 {
        for f in 0..(1u64 << (1u32 << k)) {
            for m in ml.matches(f, k) {
                assert!(!listed.contains(&m.cell), "{}", name(libs, m.cell));
            }
        }
    }
    // Patterns do the same as the names.
    let globs = ["sky130_fd_sc_hd__lpflow_*", "sky130_fd_sc_hd__probe*"].map(String::from);
    let g = lib(libs, &DontUse::new(&globs).unwrap());
    let gafter: BTreeSet<_> = g.matchable().into_iter().collect();
    assert!(gafter.is_disjoint(&listed));
    assert!(gafter.is_subset(&after));
    // The other special cells follow the same rule.
    for c in ml
        .flops()
        .iter()
        .map(|s| s.cell)
        .chain(ml.tristates().iter().map(|t| t.cell))
        .chain(ml.ties().iter().map(|t| t.cell))
    {
        assert!(!listed.contains(&c), "{}", name(libs, c));
    }
}

#[test]
fn sky130_classes_match_by_function() {
    let libs = sky130();
    let ml = lib(libs, &DontUse::none());
    // nand2 in every drive strength matches the NAND2 function and the AND2 function in
    // another phase.
    let got = names(libs, &ml.matches(NAND2, 2));
    for n in [
        "sky130_fd_sc_hd__nand2_1",
        "sky130_fd_sc_hd__and2_0",
        "sky130_fd_sc_hd__nor2_1",
    ] {
        assert!(got.iter().any(|g| g == n), "{n} missing in {got:?}");
    }
    // Full-adder and half-adder cells have two outputs and are not combinational candidates.
    for c in ml.matchable() {
        let n = name(libs, c);
        assert!(
            !n.contains("__fa_") && !n.contains("__ha_") && !n.contains("__conb"),
            "{n}"
        );
        assert!(libs.master(c).seq.is_none());
    }
    // Every candidate reproduces a random target built from it.
    let mut r = Rng(205);
    for c in ml.matchable().into_iter().step_by(7) {
        let (k, bits) = bits_of(libs, c);
        if k == 0 {
            continue;
        }
        let t = random_transform(&mut r, k);
        let f = apply(bits, k, &t);
        let got = ml.matches(f, k);
        let m = got
            .iter()
            .find(|m| m.cell == c)
            .unwrap_or_else(|| panic!("{} not found", name(libs, c)));
        for w in 0..(1u32 << k) {
            assert_eq!(
                eval_match(bits, k, m, w),
                (f >> w) & 1,
                "{} row {w}",
                name(libs, c)
            );
        }
    }
    // Inverter, ties, flops, latches and clock gates, three-state cells.
    let (inv, area) = ml.inverter();
    assert_eq!(bits_of(libs, inv), (1, INV));
    assert_eq!(libs.master(inv).area_um2, Some(area));
    assert!(ml.flops().iter().all(|s| s.seq.kind == SeqKind::Flop));
    assert!(ml.latches().iter().all(|s| s.seq.kind == SeqKind::Latch));
    assert!(
        ml.clock_gates()
            .iter()
            .all(|s| s.seq.kind == SeqKind::ClockGate && s.seq.clock_gate.is_some())
    );
    assert!(!ml.flops().is_empty() && !ml.latches().is_empty() && !ml.clock_gates().is_empty());
    for list in [ml.flops(), ml.latches(), ml.clock_gates()] {
        assert!(
            list.windows(2)
                .all(|w| (w[0].area, w[0].cell) <= (w[1].area, w[1].cell))
        );
    }
    assert_ne!(ml.tristates().len(), 0);
    let (c, p) = ml.tie(true).unwrap();
    assert_eq!(name(libs, c), "sky130_fd_sc_hd__conb_1");
    assert_eq!(libs.master(c).pins[p].name, "HI");
}

/// The smallest areas of a 2-input AND-like and XOR-like cell, found by scanning the truth
/// tables of the cells, without the classes, leaving out `skip` and the cells flagged.
fn scan_estimate(libs: &LibSet, skip: Option<LibCellId>) -> (Option<f64>, Option<f64>) {
    let mut and2: Option<f64> = None;
    let mut xor2: Option<f64> = None;
    let min = |a: Option<f64>, b: f64| Some(a.map_or(b, |a| a.min(b)));
    for i in 0..libs.cell_count() {
        let c = LibCellId::new(i);
        let m = libs.master(c);
        if Some(c) == skip || m.dont_use || m.seq.is_some() || m.class != MasterClass::Core {
            continue;
        }
        let outs = m
            .pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .count();
        let Some(Function::TruthTable { vars, bits }) = m
            .pins
            .iter()
            .find(|p| p.direction == PinDirection::Output)
            .and_then(|p| p.function.clone())
        else {
            continue;
        };
        if outs != 1 || vars.len() != 2 {
            continue;
        }
        let bits = bits & 0xF;
        let area = m.area_um2.unwrap();
        match bits.count_ones() {
            1 | 3 => and2 = min(and2, area),
            2 if bits == 0b0110 || bits == 0b1001 => xor2 = min(xor2, area),
            _ => {}
        }
    }
    (and2, xor2)
}

#[test]
fn estimate_matches_a_scan_of_the_library() {
    let libs = sky130();
    let (and2, xor2) = scan_estimate(libs, None);
    let e = lib(libs, &DontUse::none()).estimate();
    assert_eq!((e.and2_um2, e.xor2_um2), (and2, xor2));
    let (and2, xor2) = (and2.unwrap(), xor2.unwrap());
    assert!(and2 > 0.0 && xor2 > and2);
    // Each cell of the smallest area of the AND class and of the XOR class, once left out by
    // the knob, gives what a scan without that cell gives.
    for target in [and2, xor2] {
        let small = (0..libs.cell_count())
            .map(LibCellId::new)
            .find(|c| {
                libs.master(*c)
                    .area_um2
                    .is_some_and(|a| (a - target).abs() < 1e-9)
                    && bits_of_opt(libs, *c).is_some_and(|(k, b)| {
                        k == 2 && (matches!(b.count_ones(), 1 | 3) || b == 0b0110 || b == 0b1001)
                    })
            })
            .unwrap();
        let d = DontUse::new(&[libs.master(small).name.clone()]).unwrap();
        let e = lib(libs, &d).estimate();
        let (a, x) = scan_estimate(libs, Some(small));
        assert_eq!(
            (e.and2_um2, e.xor2_um2),
            (a, x),
            "without {}",
            name(libs, small)
        );
    }
    // All the XOR-like cells out: no price.
    let d = DontUse::new(&["*xor2_*".to_owned(), "*xnor2_*".to_owned()]).unwrap();
    assert_eq!(lib(libs, &d).estimate().xor2_um2, None);
}

fn bits_of_opt(libs: &LibSet, c: LibCellId) -> Option<(u8, u64)> {
    let m = libs.master(c);
    if m.seq.is_some() {
        return None;
    }
    let out = m
        .pins
        .iter()
        .find(|p| p.direction == PinDirection::Output)?;
    match &out.function {
        Some(Function::TruthTable { vars, bits }) if !vars.is_empty() => {
            let k = u8::try_from(vars.len()).ok()?;
            Some((k, bits & mask(k)))
        }
        _ => None,
    }
}

#[test]
fn the_knob_is_read_from_resolved_values() {
    let mut v = KnobValues::new();
    // Without the knob, or with another type, the read fails with API0003.
    let e = DontUse::from_knobs(&v).unwrap_err();
    assert_eq!(*e[0].code(), API0003);
    assert!(e[0].message.contains("synth.dont_use"), "{}", e[0].message);
    v.insert("synth.dont_use".into(), KnobValue::Str("a*".into()));
    assert_eq!(*DontUse::from_knobs(&v).unwrap_err()[0].code(), API0003);
    // A list is compiled, and an invalid entry is SYN0303.
    v.insert("synth.dont_use".into(), KnobValue::List(vec!["a*".into()]));
    let d = DontUse::from_knobs(&v).unwrap();
    assert!(d.matches("abc") && !d.matches("b"));
    v.insert(
        "synth.dont_use".into(),
        KnobValue::List(vec![String::new()]),
    );
    assert_eq!(*DontUse::from_knobs(&v).unwrap_err()[0].code(), SYN0303);
}

/// The sizes of the indexes of `sky130_fd_sc_hd` under the default configuration and under the
/// `DONT_USE_CELLS` list; `technology-mapping.md` quotes them.
#[test]
fn sky130_index_sizes() {
    let libs = sky130();
    let sizes = |ml: &MatchLib| {
        let cells = ml.matchable();
        let mut classes: [BTreeSet<u64>; 7] = Default::default();
        for c in &cells {
            let (k, bits) = bits_of(libs, *c);
            classes[usize::from(k)].insert(npn::canonical(bits, k).0);
        }
        let per_k: Vec<usize> = classes[1..].iter().map(BTreeSet::len).collect();
        (
            libs.cell_count(),
            cells.len(),
            per_k,
            ml.flops().len(),
            ml.latches().len(),
            ml.clock_gates().len(),
            ml.tristates().len(),
            ml.ties().len(),
        )
    };
    let ml = lib(libs, &DontUse::none());
    // Cells, candidates, classes for 1 to 6 inputs, flops, latches, clock gates, three-state
    // cells, tie cells. The 21 low-power combinational cells and the isolation latch that the
    // Liberty file marks with a special purpose are not among them.
    assert_eq!(
        sizes(&ml),
        (437, 296, vec![1, 2, 5, 4, 5, 2], 45, 17, 6, 13, 2)
    );
    assert_eq!(ml.inverter().1.to_bits(), 3.7536_f64.to_bits());
    assert_eq!(
        ml.estimate().and2_um2.map(f64::to_bits),
        Some(3.7536_f64.to_bits())
    );
    assert_eq!(
        ml.estimate().xor2_um2.map(f64::to_bits),
        Some(8.7584_f64.to_bits())
    );
    let listed = lib(libs, &DontUse::new(&bench_dont_use()).unwrap());
    assert_eq!(
        sizes(&listed),
        (437, 294, vec![1, 2, 5, 4, 5, 2], 45, 17, 6, 13, 2)
    );
}

// ---- flops with a complement output --------------------------------------------------------

#[test]
fn a_flop_has_a_twin_with_a_complement_output_when_it_costs_at_most_an_inverter() {
    let libs = sky130();
    let ml = lib(libs, &DontUse::none());
    let id = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
    let inv = ml.inverter().1;
    for (a, b) in [
        ("dfxtp_1", "dfxbp_1"),
        ("dfrtp_1", "dfrbp_1"),
        ("dfstp_1", "dfsbp_1"),
        ("edfxtp_1", "edfxbp_1"),
    ] {
        let t = ml
            .flop_twin(id(a))
            .unwrap_or_else(|| panic!("no twin of {a}"));
        assert_eq!(t.cell, id(b), "{a}");
        let m = libs.master(t.cell);
        assert_eq!(m.pins[usize::from(t.qn_pin)].name, "Q_N", "{a}");
        assert!(
            (t.extra_um2 - (ml.cell_area(id(b)).unwrap() - ml.cell_area(id(a)).unwrap())).abs()
                < 1e-9,
            "{a}"
        );
        assert!(
            t.extra_um2 <= inv + 1e-9,
            "{a}: {} against {inv}",
            t.extra_um2
        );
    }
    // The enable flop's twin costs less than an inverter.
    assert!(ml.flop_twin(id("edfxtp_1")).unwrap().extra_um2 < inv - 1.0);
    // A flop that has the complement output itself, and a flop with both a clear and a preset,
    // have none.
    for none in ["dfxbp_1", "dfbbp_1"] {
        assert!(ml.flop_twin(id(none)).is_none(), "{none}");
    }
}

#[test]
fn a_flop_twin_must_be_usable() {
    let libs = sky130();
    let d = DontUse::new(&["sky130_fd_sc_hd__dfxbp_1".to_owned()]).unwrap();
    let ml = lib(libs, &d);
    let a = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    assert!(ml.flop_twin(a).is_none());
}
