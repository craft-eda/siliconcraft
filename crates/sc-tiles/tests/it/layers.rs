//! Technology layers: pins, obstructions, wires and vias on their own layers.

use std::sync::Arc;

use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::{FootprintId, LayerId, LibCellId, NetId};
use sc_db::library::{
    ClassSub, DelayKind, Direction, Footprint, Layer as LibLayer, LayerKind, Library, Master,
    MasterClass, MasterIo, MasterPin, PinDirection, PinThresholds, PinUse, Shape, Site, SiteClass,
    Symmetry, ViaDef,
};
use sc_db::route_tables::{RouteKind, RouteShape, RouteStatus, Seg, SegForm, Via, ViaRef};
use sc_db::txn::Txn;
use sc_db::{Db, Design, LibSet, LoadedLib, MasterRef, PlaceStatus};
use sc_tiles::{
    Archive, BuildOptions, Feature, Kind, Layer, Limits, TechDirection, TechKind, Tile, TileId,
    build, decode, encode, kind,
};

const MET1: u32 = 0;
const VIA1: u32 = 1;
const MET2: u32 = 2;
const VIA2: u32 = 3;
const MET3: u32 = 4;

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

fn lib_layer(name: &str, kind: LayerKind, dir: Option<Direction>) -> LibLayer {
    LibLayer {
        masks: None,
        name: name.into(),
        kind,
        direction: dir,
        pitch: Point { x: 340, y: 340 },
        offset: Point { x: 170, y: 170 },
        width: 140,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

fn shape(layer: u32, r: Rect) -> Shape {
    Shape {
        mask: None,
        layer: LayerId::new(layer),
        rect: r,
    }
}

/// A technology of three metals and two cut layers, a cell with pins on `met1` and `met2` and an
/// obstruction on `met1`, and one library via with an off-centre rectangle on each of its layers.
fn libset() -> LibSet {
    libset_with(1000, false)
}

/// The test library with `dbu` database units per micron, and with a second master `ZBLK` of
/// class block when `block` is set.
fn libset_with(dbu: u32, block: bool) -> LibSet {
    libset_full(dbu, block, false)
}

/// The test library with the block master and the masters of an I/O ring, after the cell (0) and
/// the block (1): `ZCORNER` (end cap, top left, 2), `ZCOVER` (3), `ZFILL` (pad spacer, 4),
/// `ZPADIN` (pad input, 5), `ZRING` (6) and `ZTAP` (plain end cap, 7).
fn io_libset() -> LibSet {
    libset_full(1000, true, true)
}

fn libset_full(dbu: u32, block: bool, io: bool) -> LibSet {
    let pin = |name: &str, shapes: Vec<Shape>| MasterPin {
        name: name.into(),
        direction: PinDirection::Input,
        use_: PinUse::Signal,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        function: None,
        three_state: None,
        shapes,
        thresholds: PinThresholds::default(),
        max_fanout: None,
        fanout_load: None,
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: Default::default(),
        power_down: None,
        low_power: Default::default(),
        pulse: Default::default(),
    };
    let cell = Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: "CELL".into(),
        class: MasterClass::Core,
        size: Point { x: 100, y: 200 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: None,
        dont_use: false,
        special: Vec::new(),
        has_liberty: false,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins: vec![
            pin(
                "A",
                vec![
                    shape(MET1, rect(10, 20, 30, 60)),
                    shape(MET2, rect(40, 20, 60, 60)),
                ],
            ),
            pin("B", vec![shape(MET2, rect(70, 100, 90, 140))]),
        ],
        obstructions: vec![shape(MET1, rect(5, 150, 95, 170))],
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: Default::default(),
    };
    let mut masters = vec![cell.clone()];
    let mut footprints = vec![Footprint {
        members: vec![LibCellId::new(0)],
    }];
    if block {
        masters.push(Master {
            name: "ZBLK".into(),
            class: MasterClass::Block,
            size: Point { x: 4000, y: 3000 },
            // One pin on met2 and an obstruction that covers the whole macro on met1, like the
            // memory macros of a library.
            pins: vec![pin("P", vec![shape(MET2, rect(100, 100, 300, 200))])],
            obstructions: vec![shape(MET1, rect(0, 0, 4000, 3000))],
            footprint: FootprintId::new(1),
            frame: sc_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: Default::default(),
            ..cell.clone()
        });
        footprints.push(Footprint {
            members: vec![LibCellId::new(1)],
        });
    }
    if io {
        let kinds = [
            (
                "ZCORNER",
                MasterClass::Endcap,
                Some(ClassSub::EndcapTopLeft),
            ),
            ("ZCOVER", MasterClass::Cover, None),
            ("ZFILL", MasterClass::Pad, Some(ClassSub::PadSpacer)),
            ("ZPADIN", MasterClass::Pad, Some(ClassSub::PadInput)),
            ("ZRING", MasterClass::Ring, None),
            ("ZTAP", MasterClass::Endcap, None),
        ];
        for (i, (name, class, sub)) in kinds.into_iter().enumerate() {
            masters.push(Master {
                name: name.into(),
                class,
                size: Point { x: 600, y: 1000 },
                pins: Vec::new(),
                obstructions: Vec::new(),
                footprint: FootprintId::new(i as u32 + 2),
                io: sub.map(|sub| MasterIo {
                    sub: Some(sub),
                    ..MasterIo::default()
                }),
                ..cell.clone()
            });
            footprints.push(Footprint {
                members: vec![LibCellId::new(i as u32 + 2)],
            });
        }
    }
    let mut route = sc_db::library::RouteRules::default();
    route.vias.push(ViaDef {
        name: "V1".into(),
        default: true,
        bottom: LayerId::new(MET1),
        cut: LayerId::new(VIA1),
        top: LayerId::new(MET2),
        shapes: vec![
            shape(MET1, rect(-70, -35, 130, 95)),
            shape(VIA1, rect(0, 0, 40, 40)),
            shape(MET2, rect(-35, -70, 95, 130)),
        ],
        r_kohm: None,
        generated: None,
    });
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        route,
        name: "t".into(),
        dbu_per_micron: dbu,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: vec![
            lib_layer("met1", LayerKind::Routing, Some(Direction::Horizontal)),
            lib_layer("via1", LayerKind::Cut, None),
            lib_layer("met2", LayerKind::Routing, Some(Direction::Vertical)),
            lib_layer("via2", LayerKind::Cut, None),
            lib_layer("met3", LayerKind::Routing, Some(Direction::Diag45)),
        ],
        sites: vec![Site {
            name: "unit".into(),
            class: SiteClass::Core,
            size: Point { x: 100, y: 200 },
            symmetry: Symmetry::default(),
        }],
        masters,
        families: Vec::new(),
        footprints,
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A design of one instance at (1000, 2000) with a pin `A`, a die of 20000 DBU and a net `n`;
/// `f` adds the routing.
fn design_with(f: impl FnOnce(&mut Txn<'_>, NetId)) -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let inst = t
        .add_inst(
            sc_db::ROOT_SCOPE,
            "u0",
            top,
            MasterRef::LibCell(LibCellId::new(0)),
        )
        .unwrap();
    t.add_pin(inst, "A").unwrap();
    t.place(
        inst,
        Point { x: 1000, y: 2000 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let net = t.add_net(sc_db::ROOT_SCOPE, "n", top).unwrap();
    f(&mut t, net);
    let _ = t.commit("d");
    db.snapshot().design
}

fn build_archive(d: &Design, opts: &BuildOptions) -> (Archive, sc_tiles::BuildReport) {
    let mut out = Vec::new();
    let report = build(d, &mut out, opts).unwrap();
    (Archive::from_bytes(out).unwrap(), report)
}

/// Every vector feature of a layer at the finest level, with its tile.
fn finest(a: &Archive, layer: Layer) -> Vec<(TileId, Feature)> {
    let zmax = a.meta().world.zmax;
    let mut v = Vec::new();
    for id in crate::build::tile_ids(a)
        .into_iter()
        .filter(|i| i.z == zmax)
    {
        let tile = crate::build::merged(a, id).unwrap();
        for (l, feats) in &tile.vectors {
            if *l == layer {
                v.extend(feats.iter().map(|f| (id, *f)));
            }
        }
    }
    v
}

fn rects(a: &Archive, layer: Layer) -> Vec<[i32; 4]> {
    let mut r: Vec<[i32; 4]> = finest(a, layer).iter().map(|f| f.1.rect).collect();
    r.sort_unstable();
    r.dedup();
    r
}

fn note(report: &sc_tiles::BuildReport, name: &str) -> u64 {
    report.notes.iter().find(|n| n.0 == name).map_or(0, |n| n.1)
}

fn seg(net: NetId, layer: u32, a: (i32, i32), b: (i32, i32), width: i32) -> Seg {
    Seg::wire(
        net,
        LayerId::new(layer),
        Point { x: a.0, y: a.1 },
        Point { x: b.0, y: b.1 },
        width,
    )
}

#[test]
fn layer_ids_roundtrip_with_tech_layers() {
    let f = |layer: Layer, object: u64, r: [i32; 4]| Feature {
        layer,
        object,
        rect: r,
    };
    let layers = [
        Layer::ROWS,
        Layer::on(Kind::Pins, 0),
        Layer::on(Kind::Wires, 1000),
        Layer::on(Kind::Vias, Layer::NONE - 1),
        Layer::on(Kind::IoPins, Layer::NONE),
        Layer::on(Kind::Obstructions, 7),
    ];
    let t = Tile {
        id: TileId { z: 3, x: 2, y: 1 },
        vectors: layers
            .iter()
            .map(|l| (*l, vec![f(*l, kind::object(kind::WIRE, 5), [1, 2, 30, 40])]))
            .collect(),
        rasters: Vec::new(),
        labels: Vec::new(),
    };
    let back = decode(&encode(&t), &Limits::default()).unwrap();
    assert_eq!(back, t);
    // The metadata of the archive lists the layers and the technology layers in order.
    let d = design_with(|t, net| {
        t.add_seg(seg(net, MET2, (3000, 4000), (3000, 6000), 140))
            .unwrap();
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let meta = a.meta();
    let names: Vec<&str> = meta.tech.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["met1", "via1", "met2", "via2", "met3"]);
    assert_eq!(meta.tech[0].kind, TechKind::Routing);
    assert_eq!(meta.tech[0].direction, TechDirection::Horizontal);
    assert_eq!(meta.tech[1].kind, TechKind::Cut);
    assert_eq!(meta.tech[2].direction, TechDirection::Vertical);
    assert_eq!(meta.tech[4].direction, TechDirection::None);
    assert!(meta.layers.contains(&Layer::on(Kind::Wires, MET2 as u16)));
    assert!(meta.layers.contains(&Layer::on(Kind::Pins, MET1 as u16)));
    assert!(meta.layers.contains(&Layer::INSTANCES));
    // The JSON carries the table for a client.
    let json = meta.to_json();
    assert!(json.contains("\"tech_layers\":[{\"index\":0,\"name\":\"met1\",\"kind\":\"routing\",\"direction\":\"horizontal\"}"), "{json}");
    // A layer count that does not fit its section is malformed, never a panic.
    let mut out = Vec::new();
    build(&d, &mut out, &BuildOptions::default()).unwrap();
    out[128] = 0xff;
    out[129] = 0xff;
    assert!(Archive::from_bytes(out).is_err());
}

/// The notes of a build are part of the archive: a reader has what the builder said, in the
/// metadata of a client too, and a design with other notes is other content.
#[test]
fn an_archive_keeps_the_notes_of_its_build() {
    let virtual_wires = |n: i32| {
        design_with(|t, net| {
            for i in 0..n {
                let mut s = seg(net, MET2, (3000, 4000 + i), (3000, 6000 + i), 0);
                s.form = sc_db::SegForm::Virtual;
                t.add_seg(s).unwrap();
            }
        })
    };
    let (one, report) = build_archive(&virtual_wires(1), &BuildOptions::default());
    let said: Vec<(String, String)> = report
        .diagnostics()
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    assert!(
        said.contains(&(
            "TIL0112".to_owned(),
            "1 virtual segment has no metal and are not drawn".to_owned()
        )),
        "{said:?}"
    );
    let kept: Vec<(String, String)> = one
        .meta()
        .notes
        .iter()
        .map(|n| (n.code.clone(), n.text.clone()))
        .collect();
    assert_eq!(kept, said);
    let again: Vec<_> = one
        .meta()
        .notes
        .iter()
        .filter_map(sc_tiles::Note::diagnostic)
        .collect();
    assert_eq!(again, report.diagnostics());
    let client = sc_tiles::route::parse_meta(&one.meta().to_json()).unwrap();
    assert_eq!(client.notes, one.meta().notes);
    assert_eq!(client, sc_tiles::route::ClientMeta::of(one.meta()));
    let (two, _) = build_archive(&virtual_wires(2), &BuildOptions::default());
    assert_ne!(one.meta().content_id, two.meta().content_id);

    // A code this program does not have, and a count that does not fit, are malformed.
    let mut out = Vec::new();
    build(&virtual_wires(1), &mut out, &BuildOptions::default()).unwrap();
    let at = out
        .windows(7)
        .position(|w| w == b"TIL0112")
        .expect("the code is in the file");
    let mut bad = out.clone();
    bad[at + 3] = b'9';
    assert!(Archive::from_bytes(bad).is_err());
    let first = out.windows(3).position(|w| w == b"TIL").unwrap();
    out[first - 1] = 0xff;
    assert!(Archive::from_bytes(out).is_err());
}

/// Text with quotes, backslashes and the brackets of JSON reaches a client as it is.
#[test]
fn a_client_reads_the_text_of_a_note_as_it_is() {
    let (a, _) = build_archive(&design_with(|_, _| {}), &BuildOptions::default());
    let mut meta = a.meta().clone();
    meta.notes = [r#"a "b" \c ]}"#, "", "\"text\":"]
        .iter()
        .map(|t| sc_tiles::Note {
            code: "TIL0101".to_owned(),
            text: (*t).to_owned(),
        })
        .collect();
    let client = sc_tiles::route::parse_meta(&meta.to_json()).unwrap();
    assert_eq!(client.notes, meta.notes);
}

#[test]
fn pins_go_to_their_technology_layer() {
    let d = design_with(|_, _| {});
    let (a, _) = build_archive(&d, &BuildOptions::default());
    // The cell is at (1000, 2000), north: pin A has a shape on met1 and one on met2.
    let m1 = finest(&a, Layer::on(Kind::Pins, MET1 as u16));
    let m2 = finest(&a, Layer::on(Kind::Pins, MET2 as u16));
    assert_eq!(m1.len(), 1, "{m1:?}");
    assert_eq!(m2.len(), 1, "{m2:?}");
    assert_eq!(m1[0].1.rect, [1010, 2020, 1030, 2060]);
    assert_eq!(m2[0].1.rect, [1040, 2020, 1060, 2060]);
    let pin = kind::object(kind::PIN, 0);
    assert_eq!((m1[0].1.object, m2[0].1.object), (pin, pin));
    // Pin B is not connected, so it has no row and no shape; nothing is on another layer.
    assert!(finest(&a, Layer::on(Kind::Pins, VIA1 as u16)).is_empty());
    // The obstruction of the cell is on met1, objectless.
    let obs = finest(&a, Layer::on(Kind::Obstructions, MET1 as u16));
    assert_eq!(obs.len(), 1);
    assert_eq!(obs[0].1.rect, [1005, 2150, 1095, 2170]);
    assert_eq!(obs[0].1.object, kind::object(kind::OBSTRUCTION, 0));
}

#[test]
fn wires_expand_by_width_and_extensions() {
    let d = design_with(|t, net| {
        // Regular, default extension: half the width past each end.
        t.add_seg(seg(net, MET1, (1000, 5000), (3000, 5000), 140))
            .unwrap();
        // Explicit extensions (0 past a, 200 past b), drawn from b to a.
        let mut s = seg(net, MET1, (3000, 7000), (1000, 7000), 140);
        s.ext_a = Some(200);
        s.ext_b = Some(0);
        t.add_seg(s).unwrap();
        // A vertical special wire: default extension 0, odd width splits 100 and 101.
        let mut s = seg(net, MET2, (7000, 1000), (7000, 4000), 201);
        s.kind = RouteKind::Special;
        s.shape = RouteShape::Stripe;
        s.status = RouteStatus::Fixed;
        t.add_seg(s).unwrap();
        // A vertical regular wire with the default extension.
        t.add_seg(seg(net, MET2, (9000, 1000), (9000, 4000), 140))
            .unwrap();
        // A rectangle is itself.
        let mut s = seg(net, MET3, (100, 100), (300, 400), 0);
        s.form = SegForm::Rect;
        t.add_seg(s).unwrap();
        // A virtual connection has no metal.
        let mut s = seg(net, MET3, (100, 100), (300, 100), 0);
        s.form = SegForm::Virtual;
        t.add_seg(s).unwrap();
    });
    let (a, report) = build_archive(&d, &BuildOptions::default());
    let w = |tech: u32| rects(&a, Layer::on(Kind::Wires, tech as u16));
    assert_eq!(w(MET1), [[930, 4930, 3070, 5070], [1000, 6930, 3200, 7070]]);
    assert_eq!(w(MET2), [[8930, 930, 9070, 4070]]);
    // Special wiring is its own kind, with its own layer.
    assert_eq!(
        rects(&a, Layer::on(Kind::SpecialWires, MET2 as u16)),
        [[6900, 1000, 7101, 4000]]
    );
    assert_eq!(w(MET3), [[100, 100, 300, 400]]);
    assert_eq!(note(&report, "virtual_segments"), 1);
    // Special wires and regular wires carry different object kinds, with the net as the row.
    let kinds_of = |k: Kind| -> Vec<u64> {
        finest(&a, Layer::on(k, MET2 as u16))
            .iter()
            .map(|f| f.1.object >> 56)
            .collect()
    };
    assert_eq!(kinds_of(Kind::Wires), [kind::WIRE]);
    assert_eq!(kinds_of(Kind::SpecialWires), [kind::SPECIAL_WIRE]);
    for k in [Kind::Wires, Kind::SpecialWires] {
        assert!(
            finest(&a, Layer::on(k, MET2 as u16))
                .iter()
                .all(|f| f.1.object & 0xffff_ffff == 0)
        );
    }
}

#[test]
fn routing_without_a_library_builds_with_layers_named_by_index() {
    // No library set is loaded, so any layer is accepted by the database.
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let net = t.add_net(sc_db::ROOT_SCOPE, "n", top).unwrap();
    t.add_seg(seg(net, 3, (1000, 1000), (3000, 1000), 140))
        .unwrap();
    t.add_seg(seg(net, 1, (1000, 2000), (3000, 2000), 140))
        .unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, report) = build_archive(&d, &BuildOptions::default());
    assert_eq!(note(&report, "unknown_layer_shapes"), 2);
    let names: Vec<(&str, TechKind)> = a
        .meta()
        .tech
        .iter()
        .map(|t| (t.name.as_str(), t.kind))
        .collect();
    assert_eq!(
        names,
        [
            ("L0", TechKind::Other),
            ("L1", TechKind::Other),
            ("L2", TechKind::Other),
            ("L3", TechKind::Other)
        ]
    );
    assert_eq!(
        rects(&a, Layer::on(Kind::Wires, 3)),
        [[930, 930, 3070, 1070]]
    );
    // The note has its code.
    assert!(
        report
            .diagnostics()
            .iter()
            .any(|d| d.code().as_str() == "TIL0113")
    );
}

fn via_def(t: &mut Txn<'_>) -> sc_core::id::ViaDefId {
    t.add_via_def(
        "DV",
        LayerId::new(MET2),
        LayerId::new(VIA2),
        LayerId::new(MET3),
        vec![
            sc_db::library::Shape::unmasked(LayerId::new(MET2), rect(-50, -20, 150, 20)),
            sc_db::library::Shape::unmasked(LayerId::new(VIA2), rect(0, -10, 20, 10)),
            sc_db::library::Shape::unmasked(LayerId::new(MET3), rect(-20, -50, 20, 150)),
        ],
        None,
    )
    .unwrap()
}

#[test]
fn vias_expand_per_layer_with_orientation() {
    // The library via has the off-centre rectangle (-70, -35, 130, 95) on met1.
    let expect: [(Orient, [i32; 4]); 8] = [
        (Orient::N, [-70, -35, 130, 95]),
        (Orient::S, [-130, -95, 70, 35]),
        (Orient::W, [-95, -70, 35, 130]),
        (Orient::E, [-35, -130, 95, 70]),
        (Orient::FN, [-130, -35, 70, 95]),
        (Orient::FS, [-70, -95, 130, 35]),
        (Orient::FW, [-35, -70, 95, 130]),
        (Orient::FE, [-95, -130, 35, 70]),
    ];
    for (orient, want) in expect {
        let d = design_with(|t, net| {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Lib(0),
                at: Point { x: 5000, y: 6000 },
                orient,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        });
        let (a, report) = build_archive(&d, &BuildOptions::default());
        let at = |r: [i32; 4]| [r[0] + 5000, r[1] + 6000, r[2] + 5000, r[3] + 6000];
        assert_eq!(
            rects(&a, Layer::on(Kind::ViaBelow, VIA1 as u16)),
            [at(want)],
            "{orient:?}"
        );
        // The cut is on the cut layer and the enclosures are in its group, below and above.
        assert_eq!(
            rects(&a, Layer::on(Kind::Vias, VIA1 as u16)).len(),
            1,
            "{orient:?}"
        );
        assert_eq!(
            rects(&a, Layer::on(Kind::ViaAbove, VIA1 as u16)).len(),
            1,
            "{orient:?}"
        );
        // Nothing of a via is left on a metal layer.
        for metal in [MET1, MET2, MET3] {
            for k in [Kind::Vias, Kind::ViaBelow, Kind::ViaAbove] {
                assert!(rects(&a, Layer::on(k, metal as u16)).is_empty());
            }
        }
        assert_eq!(note(&report, "via_enclosures_off_the_cut"), 0);
        assert_eq!(note(&report, "vias_without_shapes"), 0);
        let object = finest(&a, Layer::on(Kind::Vias, VIA1 as u16))[0].1.object;
        assert_eq!(object >> 56, kind::VIA);
    }
    // The cut: (0, 0, 40, 40) turned by W about the origin is (-40, 0, 0, 40).
    let d = design_with(|t, net| {
        t.add_via(Via {
            mask: sc_core::mask::ViaMask::NONE,
            net,
            via: ViaRef::Lib(0),
            at: Point { x: 5000, y: 6000 },
            orient: Orient::W,
            kind: RouteKind::Special,
            status: RouteStatus::Fixed,
            shape: RouteShape::Stripe,
        })
        .unwrap();
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    assert_eq!(
        rects(&a, Layer::on(Kind::SpecialVias, VIA1 as u16)),
        [[4960, 6000, 5000, 6040]]
    );
    assert_eq!(
        finest(&a, Layer::on(Kind::SpecialVias, VIA1 as u16))[0]
            .1
            .object
            >> 56,
        kind::SPECIAL_VIA
    );
    assert!(rects(&a, Layer::on(Kind::Vias, VIA1 as u16)).is_empty());
    // A design via definition puts its rectangles on its own layers, and a via whose
    // definition has no rectangle is counted, not drawn.
    let d = design_with(|t, net| {
        let def = via_def(t);
        t.add_via(Via {
            mask: sc_core::mask::ViaMask::NONE,
            net,
            via: ViaRef::Design(def),
            at: Point { x: 8000, y: 8000 },
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        })
        .unwrap();
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    assert_eq!(
        rects(&a, Layer::on(Kind::ViaBelow, VIA2 as u16)),
        [[7950, 7980, 8150, 8020]]
    );
    assert_eq!(
        rects(&a, Layer::on(Kind::Vias, VIA2 as u16)),
        [[8000, 7990, 8020, 8010]]
    );
    assert_eq!(
        rects(&a, Layer::on(Kind::ViaAbove, VIA2 as u16)),
        [[7980, 7950, 8020, 8150]]
    );
}

#[test]
fn dense_wires_deepen_zmax_instead_of_raster() {
    // 400 short wires side by side in one corner of the die: with a cap of 60 features a tile of
    // the instance based finest level is over it, so the finest level goes deeper.
    let d = design_with(|t, net| {
        for i in 0..20 {
            for j in 0..20 {
                let (x, y) = (200 + i * 150, 200 + j * 150);
                t.add_seg(seg(net, MET1, (x, y), (x + 100, y), 40)).unwrap();
            }
        }
    });
    let opts = BuildOptions {
        feature_cap: 60,
        ..BuildOptions::default()
    };
    let (a, report) = build_archive(&d, &opts);
    assert!(
        a.meta().world.zmax > report.zmax_start,
        "{} {}",
        a.meta().world.zmax,
        report.zmax_start
    );
    assert_eq!(
        note(&report, "zmax_deepened_by"),
        u64::from(a.meta().world.zmax - report.zmax_start)
    );
    assert_eq!(note(&report, "zmax_tiles_over_feature_cap"), 0);
    // 400 wires in a tile and a cap of 60: the ratio says two levels, and they come in one step.
    assert_eq!(a.meta().world.zmax - report.zmax_start, 2);
    assert_eq!(report.deepen_steps, 1);
    // At the finest level every wire is a vector and no tile holds a raster of the layer.
    let layer = Layer::on(Kind::Wires, MET1 as u16);
    assert_eq!(rects(&a, layer).len(), 400);
    for id in crate::build::tile_ids(&a)
        .into_iter()
        .filter(|i| i.z == a.meta().world.zmax)
    {
        let tile = crate::build::merged(&a, id).unwrap();
        assert!(!tile.rasters.iter().any(|(l, _)| *l == layer), "{id:?}");
        let n = tile
            .vectors
            .iter()
            .filter(|(l, _)| *l == layer)
            .map(|(_, f)| f.len())
            .sum::<usize>();
        assert!(n <= 60, "{id:?} holds {n}");
    }
    // The same design with the default cap needs no deepening.
    let (b, report) = build_archive(&d, &BuildOptions::default());
    assert_eq!(b.meta().world.zmax, report.zmax_start);
    assert_eq!(note(&report, "zmax_deepened_by"), 0);
}

fn routed() -> Design {
    design_with(|t, net| {
        for i in 0..30 {
            t.add_seg(seg(
                net,
                MET1,
                (500 + i * 100, 3000),
                (500 + i * 100 + 80, 3000),
                140,
            ))
            .unwrap();
            t.add_seg(seg(
                net,
                MET2,
                (700 + i * 90, 5000),
                (700 + i * 90, 5400),
                140,
            ))
            .unwrap();
        }
        let mut s = seg(net, MET3, (0, 10_000), (20_000, 10_000), 400);
        s.kind = RouteKind::Special;
        t.add_seg(s).unwrap();
        for i in 0..10 {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Lib(0),
                at: Point {
                    x: 800 + i * 300,
                    y: 3000,
                },
                orient: if i % 2 == 0 { Orient::N } else { Orient::FW },
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    })
}

#[test]
fn deterministic_at_1_and_4_threads_on_a_routed_design() {
    let d = routed();
    let bytes = |threads: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let mut out = Vec::new();
        pool.install(|| build(&d, &mut out, &BuildOptions::default()).unwrap());
        out
    };
    let one = bytes(1);
    let four = bytes(4);
    assert_eq!(one, four);
    let a = Archive::from_bytes(one).unwrap();
    // The typical sizes are in the bytes above; they are also real numbers, the same at 1 and
    // 4 threads, for every layer.
    let b = Archive::from_bytes(four).unwrap();
    assert_eq!(a.meta().layer_sizes, b.meta().layer_sizes);
    assert_eq!(a.meta().layer_counts, b.meta().layer_counts);
    assert_eq!(a.meta().group_bytes, b.meta().group_bytes);
    assert!(a.meta().layer_sizes.iter().all(|s| s[0] > 0 && s[1] > 0));
    assert!(a.meta().layers.iter().any(|l| l.kind == Kind::Wires));
    assert!(a.meta().layers.iter().any(|l| l.kind == Kind::Vias));
    // The wide special stripe crosses tiles: it is in every tile it touches at the finest level.
    let stripe = finest(&a, Layer::on(Kind::SpecialWires, MET3 as u16));
    assert!(stripe.len() > 1, "{}", stripe.len());
}

fn group_blob(a: &Archive, id: TileId, group: u16) -> Option<Tile> {
    a.get(id, group)
        .map(|b| decode(b, &Limits::default()).unwrap())
}

#[test]
fn group_names_round_trip_and_only_one_spelling_is_a_group() {
    use sc_tiles::{PLACEMENT, group_name, parse_group};
    assert_eq!(group_name(PLACEMENT), "p");
    assert_eq!(group_name(0), "0");
    assert_eq!(group_name(12), "12");
    for g in [0, 1, 12, 4000, PLACEMENT - 1, PLACEMENT] {
        assert_eq!(parse_group(&group_name(g)), Some(g));
    }
    for bad in ["", "P", "-1", "01", "+1", "65535", "p0", "1 ", "x", "99999"] {
        assert_eq!(parse_group(bad), None, "{bad:?}");
    }
}

#[test]
fn a_tile_is_one_blob_per_group() {
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let meta = a.meta();
    // The groups present: the placement layers and the technology layers with content.
    assert!(meta.groups.contains(&sc_tiles::PLACEMENT));
    for tech in [MET1 as u16, MET2 as u16, MET3 as u16] {
        assert!(meta.groups.contains(&tech), "{:?}", meta.groups);
    }
    assert!(!meta.groups.contains(&(VIA2 as u16)));
    let zmax = meta.world.zmax;
    for (id, group) in a.ids().filter(|(i, _)| i.z == zmax) {
        let tile = group_blob(&a, id, group).unwrap();
        let layers: Vec<Layer> = tile
            .vectors
            .iter()
            .map(|v| v.0)
            .chain(tile.rasters.iter().map(|r| r.0))
            .collect();
        assert!(!layers.is_empty() || !tile.labels.is_empty());
        for l in layers {
            // A blob holds the layers of its group and no other.
            assert_eq!(l.group(), group, "{id:?} group {group}: {l:?}");
        }
        if group != sc_tiles::PLACEMENT {
            assert!(tile.labels.is_empty());
        }
    }
    // The cell, its label and the I/O pins are placement; its pin shapes are on met1 and met2.
    let placement: Vec<Tile> = a
        .ids()
        .filter(|(_, g)| *g == sc_tiles::PLACEMENT)
        .filter_map(|(i, g)| group_blob(&a, i, g))
        .collect();
    assert!(placement.iter().any(|t| !t.labels.is_empty()));
    assert!(
        placement
            .iter()
            .all(|t| t.vectors.iter().all(|v| v.0.kind != Kind::Wires))
    );
    // A group that has nothing in a tile has no blob there.
    let any = a.ids().next().unwrap().0;
    assert!(a.get(any, 4000).is_none());
}

#[test]
fn every_blob_has_its_own_hash_and_the_content_id_covers_all_of_them() {
    let base = routed();
    let (a, _) = build_archive(&base, &BuildOptions::default());
    // One wire on met2 grows by a DBU: only the met2 blobs it lies in change.
    let changed = design_with(|t, net| {
        for i in 0..30 {
            t.add_seg(seg(
                net,
                MET1,
                (500 + i * 100, 3000),
                (500 + i * 100 + 80, 3000),
                140,
            ))
            .unwrap();
            let end = if i == 7 { 5401 } else { 5400 };
            t.add_seg(seg(
                net,
                MET2,
                (700 + i * 90, 5000),
                (700 + i * 90, end),
                140,
            ))
            .unwrap();
        }
        let mut s = seg(net, MET3, (0, 10_000), (20_000, 10_000), 400);
        s.kind = RouteKind::Special;
        t.add_seg(s).unwrap();
        for i in 0..10 {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Lib(0),
                at: Point {
                    x: 800 + i * 300,
                    y: 3000,
                },
                orient: if i % 2 == 0 { Orient::N } else { Orient::FW },
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    });
    let (b, _) = build_archive(&changed, &BuildOptions::default());
    assert_ne!(a.meta().content_id, b.meta().content_id);
    let (mut differing_groups, mut same_groups) = (std::collections::BTreeSet::new(), 0);
    for (id, g) in a.ids() {
        if a.hash(id, g) == b.hash(id, g) {
            same_groups += 1;
        } else {
            differing_groups.insert(g);
        }
    }
    assert_eq!(
        differing_groups.into_iter().collect::<Vec<_>>(),
        [MET2 as u16]
    );
    assert!(same_groups > 0);
}

#[test]
fn a_batch_body_is_the_frames_of_the_single_blobs() {
    use sc_tiles::frames::{HEADER, decode_frames, encode_frame, groups_list, parse_groups};
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let groups: Vec<u16> = {
        let mut g = a.meta().groups.clone();
        g.sort_unstable();
        g
    };
    assert!(groups.len() > 2, "{groups:?}");
    let mut full = 0;
    let mut empty = 0;
    for id in a
        .ids()
        .map(|(i, _)| i)
        .collect::<std::collections::BTreeSet<_>>()
    {
        let (body, etag) = sc_tiles::serve::batch_parts(&a, id, &groups);
        // The same as the frames of the single blobs, one after the other.
        let mut expect = Vec::new();
        for g in &groups {
            encode_frame(&mut expect, *g, a.get(id, *g).zip(a.hash(id, *g)));
        }
        assert_eq!(body, expect);
        let got = decode_frames(&body, &groups).unwrap();
        for (g, blob) in groups.iter().zip(&got) {
            assert_eq!(*blob, a.get(id, *g), "{id:?} group {g}");
            if blob.is_some() {
                full += 1;
            } else {
                empty += 1;
            }
        }
        // The tag follows the blobs asked for: one group fewer is another tag.
        let (_, one) = sc_tiles::serve::batch_parts(&a, id, &groups[..1]);
        assert_ne!(one, etag);
        assert_eq!(sc_tiles::serve::batch_parts(&a, id, &groups).1, etag);
        // An empty blob is marked, with no bytes.
        let min = groups.len() * HEADER;
        assert!(body.len() >= min);
    }
    assert!(full > 0 && empty > 0, "{full} {empty}");
    // The list that names the groups parses back to them.
    let list = groups_list(&groups);
    assert_eq!(parse_groups(&list, &groups), Some(groups.clone()));
}

#[test]
fn a_malformed_group_list_or_batch_body_is_refused() {
    use sc_tiles::frames::{decode_frames, encode_frame, parse_groups};
    let known = [0u16, 2, 4, sc_tiles::PLACEMENT];
    assert_eq!(
        parse_groups("0,4,p", &known),
        Some(vec![0, 4, sc_tiles::PLACEMENT])
    );
    assert_eq!(parse_groups("2", &known), Some(vec![2]));
    for bad in [
        "",
        ",",
        "4,0",
        "0,0",
        "1",
        "0,,2",
        "0,2,",
        "p,0",
        "00",
        "x",
        "0,2,4,p,p",
        "65535",
    ] {
        assert_eq!(parse_groups(bad, &known), None, "{bad:?}");
    }
    // More groups than the pyramid has.
    assert_eq!(parse_groups("0,2,4,p", &known).map(|v| v.len()), Some(4));
    assert_eq!(parse_groups("0,2,4,p,7", &known), None);

    let mut ok = Vec::new();
    encode_frame(&mut ok, 0, Some((b"abc", [7; 16])));
    encode_frame(&mut ok, 2, None);
    assert_eq!(
        decode_frames(&ok, &[0, 2]).unwrap(),
        vec![Some(&b"abc"[..]), None]
    );
    // Cut short at every length, and bytes after the end.
    for n in 0..ok.len() {
        assert!(decode_frames(&ok[..n], &[0, 2]).is_err(), "{n}");
    }
    let mut more = ok.clone();
    more.push(0);
    assert!(decode_frames(&more, &[0, 2]).unwrap_err().contains("after"));
    // Another group than asked, in the wrong order, an unknown status, an empty frame with a
    // length, and a length larger than the body (also u32::MAX) never read out of bounds.
    assert!(
        decode_frames(&ok, &[2, 0])
            .unwrap_err()
            .contains("expected")
    );
    let mut bad = ok.clone();
    bad[2] = 9;
    assert!(
        decode_frames(&bad, &[0, 2])
            .unwrap_err()
            .contains("status 9")
    );
    let mut bad = ok.clone();
    bad[2] = 0;
    assert!(decode_frames(&bad, &[0, 2]).is_err());
    let mut bad = ok.clone();
    bad[3..7].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_frames(&bad, &[0, 2]).unwrap_err().contains("short"));
    // A request for many groups against a short body allocates nothing by the count.
    let many: Vec<u16> = (0..60_000).collect();
    assert!(decode_frames(&ok, &many).is_err());
}

#[test]
fn the_client_meta_of_the_json_carries_cut_layers_and_the_kinds_per_layer() {
    use sc_tiles::route::{ClientMeta, parse_meta};
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let direct = ClientMeta::of(a.meta());
    let parsed = parse_meta(&a.meta().to_json()).unwrap();
    assert_eq!(parsed, direct);
    // The via layers are cut layers, the metals are not.
    assert!(direct.tech_cut[VIA1 as usize] && !direct.tech_cut[MET1 as usize]);
    assert_eq!(direct.tech_cut.len(), direct.tech.len());
    assert_eq!(direct.tech_dir.len(), direct.tech.len());
    assert!(direct.tech_routing[MET1 as usize] && !direct.tech_routing[VIA1 as usize]);
    // The library says met1 runs along x and met2 along y.
    assert_eq!(direct.tech_dir[MET1 as usize], TechDirection::Horizontal);
    assert_eq!(direct.tech_dir[MET2 as usize], TechDirection::Vertical);
    assert_eq!(direct.tech_dir[VIA1 as usize], TechDirection::None);
    // Wires on met1, vias on the via layer and on the metals it encloses.
    assert!(direct.tech_kinds.contains(&(MET1 as u16, Kind::Wires)));
    assert!(direct.tech_kinds.contains(&(VIA1 as u16, Kind::Vias)));
    assert!(direct.tech_kinds.contains(&(VIA1 as u16, Kind::ViaBelow)));
    assert!(direct.tech_kinds.contains(&(VIA1 as u16, Kind::ViaAbove)));
    assert!(!direct.tech_kinds.contains(&(MET1 as u16, Kind::Rows)));
    assert!(direct.tech_kinds.windows(2).all(|w| w[0] < w[1]));
    // Every layer of the meta carries its typical size, and a size is a DBU count, not zero.
    assert_eq!(direct.sizes.len(), a.meta().layers.len());
    assert!(
        direct.sizes.iter().all(|s| s.2[0] > 0 && s.2[1] > 0),
        "{:?}",
        direct.sizes
    );
    // A server that sends nonsense gives nothing, not a panic.
    let bad = a.meta().to_json().replace(
        "\"layers\":[",
        "\"layers\":[{\"kind\":\"wires\",\"tech\":x},{\"kind\":\"zz\"},",
    );
    assert!(parse_meta(&bad).is_none());
}

#[test]
fn deepening_stops_at_the_entry_budget_and_says_so() {
    // 12 long wires 400 DBU apart: a tile of the row holds several of them, a deeper level
    // separates them, but each wire is then many entries, far over four per rectangle.
    let d = design_with(|t, net| {
        for j in 0..12 {
            t.add_seg(seg(
                net,
                MET1,
                (0, 1000 + j * 400),
                (40_000, 1000 + j * 400),
                20,
            ))
            .unwrap();
        }
    });
    let opts = BuildOptions {
        feature_cap: 2,
        min_entry_budget: 1,
    };
    let (a, report) = build_archive(&d, &opts);
    assert_eq!(a.meta().world.zmax, report.zmax_start);
    assert_eq!(report.deepen_steps, 0);
    assert!(
        note(&report, "zmax_budget_stop") > 4 * 13,
        "{:?}",
        report.notes
    );
    // Nothing is cut: every wire is a vector and the tiles over the cap are reported.
    assert_eq!(rects(&a, Layer::on(Kind::Wires, MET1 as u16)).len(), 12);
    assert!(note(&report, "zmax_tiles_over_feature_cap") > 0);
    let codes: Vec<String> = report
        .diagnostics()
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert!(codes.contains(&"TIL0117".to_owned()), "{codes:?}");
    assert!(codes.contains(&"TIL0111".to_owned()), "{codes:?}");
    // With room for the entries the same design deepens.
    let (b, report) = build_archive(
        &d,
        &BuildOptions {
            feature_cap: 2,
            min_entry_budget: 1 << 24,
        },
    );
    assert!(
        b.meta().world.zmax > report.zmax_start,
        "{:?}",
        report.notes
    );
    assert_eq!(note(&report, "zmax_budget_stop"), 0);
}

#[test]
fn a_via_with_no_definition_is_its_own_note() {
    // The library is gone when the tiles are built: the library via does not exist.
    let mut d = design_with(|t, net| {
        t.add_via(Via {
            mask: sc_core::mask::ViaMask::NONE,
            net,
            via: ViaRef::Lib(0),
            at: Point { x: 1000, y: 1000 },
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        })
        .unwrap();
    });
    d.libs = None;
    let (_, report) = build_archive(&d, &BuildOptions::default());
    assert_eq!(note(&report, "vias_without_definition"), 1);
    assert_eq!(note(&report, "vias_without_shapes"), 0);
    let codes: Vec<String> = report
        .diagnostics()
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert!(codes.contains(&"TIL0116".to_owned()), "{codes:?}");
    assert!(!codes.contains(&"TIL0114".to_owned()), "{codes:?}");
}

/// A dense routed corner of 300,000 wires that deepens the finest level; run by hand for the
/// time and the peak memory (`cargo nextest run -p sc-tiles --run-ignored only dense_corner`).
#[test]
#[ignore = "a measurement, not a check"]
fn dense_corner_deepens_in_few_steps_within_the_budget() {
    let d = design_with(|t, net| {
        for i in 0..600 {
            for j in 0..500 {
                let (x, y) = (200 + i * 30, 200 + j * 30);
                t.add_seg(seg(net, MET1, (x, y), (x + 20, y), 10)).unwrap();
            }
        }
    });
    let start = std::time::Instant::now();
    let opts = BuildOptions {
        feature_cap: 2_000,
        ..BuildOptions::default()
    };
    let (a, report) = build_archive(&d, &opts);
    eprintln!(
        "zmax {} -> {} in {} step(s), {} s, {} entries budget stop {}",
        report.zmax_start,
        a.meta().world.zmax,
        report.deepen_steps,
        start.elapsed().as_secs_f64(),
        a.meta().tile_count,
        note(&report, "zmax_budget_stop")
    );
    assert!(a.meta().world.zmax > report.zmax_start);
    assert!(report.deepen_steps <= 2, "{}", report.deepen_steps);
}

#[test]
fn a_via_definition_without_exact_rectangles_is_the_note_of_vias_without_shapes() {
    let d = design_with(|t, net| {
        // A generated via with a cut pattern has no exact rectangles.
        let p = |x, y| Point { x, y };
        let params = sc_db::library::ViaParams {
            rule: "R".into(),
            cut_size: p(20, 20),
            cut_spacing: p(20, 20),
            enc_bottom: p(10, 10),
            enc_top: p(10, 10),
            rows: 2,
            cols: 2,
            origin: p(0, 0),
            offset_bottom: p(0, 0),
            offset_top: p(0, 0),
            pattern: Some("1_0 0_1".into()),
        };
        let def = t
            .add_via_def(
                "PATTERN",
                LayerId::new(MET2),
                LayerId::new(VIA2),
                LayerId::new(MET3),
                Vec::new(),
                Some(&params),
            )
            .unwrap();
        for i in 0..3 {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Design(def),
                at: Point {
                    x: 1000 + i * 100,
                    y: 1000,
                },
                orient: Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    });
    let (_, report) = build_archive(&d, &BuildOptions::default());
    assert_eq!(note(&report, "vias_without_shapes"), 3);
    assert_eq!(note(&report, "vias_without_definition"), 0);
    let diags = report.diagnostics();
    let codes: Vec<&str> = diags.iter().map(|d| d.code().as_str()).collect();
    assert!(codes.contains(&"TIL0114"), "{codes:?}");
    assert!(!codes.contains(&"TIL0116"), "{codes:?}");
}

#[test]
fn table_notes_name_the_layer_and_the_fallback() {
    use sc_tiles::route::ClientMeta;
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let meta = ClientMeta::of(a.meta());
    let text = |m: &ClientMeta| -> Vec<(String, String)> {
        m.table_notes()
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect()
    };
    // The test library gives met3 a diagonal direction: the table has no direction for it.
    let notes = text(&meta);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "TIL0119");
    assert!(
        notes[0].1.contains("met3") && notes[0].1.contains("dotted"),
        "{notes:?}"
    );
    // Arrays shorter than the layer list: one note with the counts and the fallback.
    let mut short = meta.clone();
    short.tech_dir.clear();
    short.tech_cut.truncate(2);
    let notes = text(&short);
    let t = notes.iter().find(|n| n.0 == "TIL0118").expect("TIL0118");
    assert!(
        t.1.contains(&format!(
            "2 cut flags and 0 directions for {} layers",
            meta.tech.len()
        )),
        "{}",
        t.1
    );
    assert!(t.1.contains("device layer"), "{}", t.1);
    // A cut layer with no metal before it.
    let first_cut = ClientMeta {
        tech: vec!["licon".into(), "li1".into()],
        tech_cut: vec![true, false],
        tech_routing: vec![false, true],
        tech_dir: vec![TechDirection::None, TechDirection::Vertical],
        ..meta.clone()
    };
    let notes = text(&first_cut);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "TIL0120");
    assert!(
        notes[0].1.contains("licon") && notes[0].1.contains("neutral"),
        "{notes:?}"
    );
    // A complete table has no note.
    let ok = ClientMeta {
        tech: vec!["m1".into(), "v1".into()],
        tech_cut: vec![false, true],
        tech_routing: vec![true, false],
        tech_dir: vec![TechDirection::Horizontal, TechDirection::None],
        ..meta
    };
    assert!(text(&ok).is_empty());
}

#[test]
fn via_enclosures_live_in_the_cut_group() {
    let d = design_with(|t, net| {
        t.add_via(Via {
            mask: sc_core::mask::ViaMask::NONE,
            net,
            via: ViaRef::Lib(0),
            at: Point { x: 5000, y: 6000 },
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        })
        .unwrap();
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let kinds_of = |layer: Layer| -> Vec<Kind> {
        a.meta()
            .layers
            .iter()
            .filter(|l| l.group() == layer.group())
            .map(|l| l.kind)
            .collect()
    };
    // The group of the cut layer holds the cut and both enclosures; the metals have no via.
    let group = VIA1 as u16;
    let mut in_group = kinds_of(Layer::on(Kind::Vias, group));
    in_group.sort();
    assert_eq!(in_group, [Kind::Vias, Kind::ViaBelow, Kind::ViaAbove]);
    assert_eq!(Layer::on(Kind::ViaBelow, group).group(), group);
    assert_eq!(Layer::on(Kind::ViaAbove, group).group(), group);
    for metal in [MET1 as u16, MET2 as u16] {
        assert!(
            !kinds_of(Layer::on(Kind::Wires, metal))
                .iter()
                .any(|k| matches!(k, Kind::Vias | Kind::ViaBelow | Kind::ViaAbove)),
            "metal {metal}"
        );
    }
    // The cut rectangle is a vector on the cut layer, the enclosures keep the object of the via.
    let object = finest(&a, Layer::on(Kind::Vias, group))[0].1.object;
    for k in [Kind::ViaBelow, Kind::ViaAbove] {
        assert_eq!(finest(&a, Layer::on(k, group))[0].1.object, object);
    }
    // The group of tiles of the cut layer exists and carries all three layers in one tile blob.
    assert!(a.meta().groups.contains(&group));
}

#[test]
fn a_via_with_a_distant_enclosure_or_no_cut_is_reported() {
    // An enclosure on met3 for a cut on via1 is two layers above it: kept as an enclosure above
    // and counted. A definition without a cut layer is counted and not drawn.
    let d = design_with(|t, net| {
        let far = t
            .add_via_def(
                "FAR",
                LayerId::new(MET1),
                LayerId::new(VIA1),
                LayerId::new(MET3),
                vec![
                    sc_db::library::Shape::unmasked(LayerId::new(MET1), rect(-50, -20, 150, 20)),
                    sc_db::library::Shape::unmasked(LayerId::new(VIA1), rect(0, -10, 20, 10)),
                    sc_db::library::Shape::unmasked(LayerId::new(MET3), rect(-20, -50, 20, 150)),
                ],
                None,
            )
            .unwrap();
        let nocut = t
            .add_via_def(
                "NOCUT",
                LayerId::new(MET1),
                LayerId::new(MET2),
                LayerId::new(MET3),
                vec![
                    sc_db::library::Shape::unmasked(LayerId::new(MET1), rect(0, 0, 40, 40)),
                    sc_db::library::Shape::unmasked(LayerId::new(MET2), rect(0, 0, 40, 40)),
                ],
                None,
            )
            .unwrap();
        for (def, x) in [(far, 8000), (nocut, 9000)] {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Design(def),
                at: Point { x, y: 8000 },
                orient: Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    });
    let (a, report) = build_archive(&d, &BuildOptions::default());
    assert_eq!(note(&report, "via_enclosures_off_the_cut"), 1);
    assert_eq!(note(&report, "vias_without_cut"), 1);
    assert_eq!(
        rects(&a, Layer::on(Kind::ViaAbove, VIA1 as u16)),
        [[7980, 7950, 8020, 8150]]
    );
    assert_eq!(
        rects(&a, Layer::on(Kind::ViaBelow, VIA1 as u16)),
        [[7950, 7980, 8150, 8020]]
    );
    let diags = report.diagnostics();
    let text = |code: &str| {
        diags
            .iter()
            .find(|d| d.code().as_str() == code)
            .map(|d| d.message.clone())
    };
    assert_eq!(
        text("TIL0122").as_deref(),
        Some(
            "1 via rectangle lies on a layer that is not next to the cut; the side of the cut decides"
        )
    );
    assert_eq!(
        text("TIL0121").as_deref(),
        Some("1 via has no cut layer, so it is not drawn")
    );
}

#[test]
fn special_vias_are_flagged() {
    let d = design_with(|t, net| {
        for (x, kind) in [(5000, RouteKind::Regular), (9000, RouteKind::Special)] {
            t.add_via(Via {
                mask: sc_core::mask::ViaMask::NONE,
                net,
                via: ViaRef::Lib(0),
                at: Point { x, y: 6000 },
                orient: Orient::N,
                kind,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    // Each part of a via is in the kind of its class, regular and special apart.
    for (regular, special) in [
        (Kind::Vias, Kind::SpecialVias),
        (Kind::ViaBelow, Kind::SpecialViaBelow),
        (Kind::ViaAbove, Kind::SpecialViaAbove),
    ] {
        let objects = |k: Kind| -> Vec<(i32, u64)> {
            finest(&a, Layer::on(k, VIA1 as u16))
                .iter()
                .map(|f| (f.1.rect[0], f.1.object >> 56))
                .collect()
        };
        assert_eq!(objects(regular).len(), 1, "{regular:?}");
        assert_eq!(objects(regular)[0].1, kind::VIA, "{regular:?}");
        assert_eq!(objects(special).len(), 1, "{special:?}");
        assert_eq!(objects(special)[0].1, kind::SPECIAL_VIA, "{special:?}");
        assert!(objects(regular)[0].0 < objects(special)[0].0);
        assert!(special.is_special() && !regular.is_special());
        assert_eq!(special.regular(), regular);
        assert_eq!(regular.special(), special);
    }
}

#[test]
fn the_dbu_per_micron_of_the_library_is_in_the_header_and_the_meta() {
    use sc_tiles::route::parse_meta;
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let want = d.libs.as_deref().unwrap().dbu_per_micron();
    assert!(want > 0);
    assert_eq!(a.meta().dbu_per_micron, want);
    let json = a.meta().to_json();
    assert!(
        json.contains(&format!("\"dbu_per_micron\":{want},")),
        "{json}"
    );
    assert_eq!(parse_meta(&json).unwrap().dbu_per_micron, Some(want));
    // A design without a library has none: null in the JSON, `None` in the client.
    let mut db = Db::new();
    let mut t = db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (b, _) = build_archive(&d, &BuildOptions::default());
    assert_eq!(b.meta().dbu_per_micron, 0);
    let json = b.meta().to_json();
    assert!(json.contains("\"dbu_per_micron\":null,"), "{json}");
    assert_eq!(parse_meta(&json).unwrap().dbu_per_micron, None);
}

#[test]
fn the_content_id_covers_the_database_units_per_micron() {
    let build_with = |dbu| {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libset_with(dbu, false)).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
        let net = t.add_net(sc_db::ROOT_SCOPE, "n", top).unwrap();
        t.add_seg(seg(net, MET1, (1000, 1000), (3000, 1000), 140))
            .unwrap();
        let _ = t.commit("d");
        let d = db.snapshot().design;
        build_archive(&d, &BuildOptions::default()).0
    };
    let (a, b) = (build_with(1000), build_with(2000));
    // The same blobs at the same addresses ...
    let ids: Vec<_> = a.ids().collect();
    assert_eq!(ids, b.ids().collect::<Vec<_>>());
    assert!(!ids.is_empty());
    for (id, group) in ids {
        assert_eq!(a.get(id, group), b.get(id, group));
    }
    // ... and another unit: another archive.
    assert_eq!(
        (a.meta().dbu_per_micron, b.meta().dbu_per_micron),
        (1000, 2000)
    );
    assert_ne!(a.meta().content_id, b.meta().content_id);
}

#[test]
fn block_masters_build_as_macros_and_stay_out_of_instances() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_with(1000, true)).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for (name, cell, x) in [("u0", 0, 1000), ("m0", 1, 8000)] {
        let inst = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(LibCellId::new(cell)),
            )
            .unwrap();
        t.place(inst, Point { x, y: 2000 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, report) = build_archive(&d, &BuildOptions::default());
    // The block is a macro, the core cell an instance, each in exactly one layer.
    assert_eq!(rects(&a, Layer::MACROS), [[8000, 2000, 12_000, 5000]]);
    assert_eq!(rects(&a, Layer::INSTANCES), [[1000, 2000, 1100, 2200]]);
    assert!(a.meta().layers.contains(&Layer::MACROS));
    assert_eq!(note(&report, "macro_instances"), 1);
    assert_eq!(note(&report, "pad_instances"), 0);
    // The object stays an instance, so picking and properties work as before.
    let f = finest(&a, Layer::MACROS);
    assert_eq!(f[0].1.object >> 56, kind::INSTANCE);
}

#[test]
fn io_cells_build_as_a_layer_of_their_own() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(io_libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    // The core cell, the block, then a pad, a corner, a filler slice, a plain end cap, a ring
    // and a cover, each at its own x.
    for (i, name) in ["u0", "m0", "corner", "cover", "fill", "pad", "ring", "tap"]
        .into_iter()
        .enumerate()
    {
        let inst = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(LibCellId::new(i as u32)),
            )
            .unwrap();
        let x = 1000 + 5000 * i as i32;
        t.place(inst, Point { x, y: 2000 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.set_die(Some(rect(0, 0, 60_000, 20_000))).unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, report) = build_archive(&d, &BuildOptions::default());
    let x = |i: i32| 1000 + 5000 * i;
    // The corner (2), the filler (4) and the pad (5) are I/O cells; the block stays a macro; the
    // cover, the ring, the plain end cap and the core cell stay instances.
    assert_eq!(
        rects(&a, Layer::IO_CELLS),
        [
            [x(2), 2000, x(2) + 600, 3000],
            [x(4), 2000, x(4) + 600, 3000],
            [x(5), 2000, x(5) + 600, 3000]
        ]
    );
    assert_eq!(rects(&a, Layer::MACROS), [[x(1), 2000, x(1) + 4000, 5000]]);
    assert_eq!(rects(&a, Layer::INSTANCES).len(), 4);
    assert!(a.meta().layers.contains(&Layer::IO_CELLS));
    // The counting notes: pad masters count as before, a corner has a note of its own.
    assert_eq!(note(&report, "pad_instances"), 2);
    assert_eq!(note(&report, "io_corner_instances"), 1);
    assert_eq!(note(&report, "ring_instances"), 1);
    assert_eq!(note(&report, "cover_instances"), 1);
    // The object stays an instance, so picking and properties work as before.
    let f = finest(&a, Layer::IO_CELLS);
    assert_eq!(f[0].1.object >> 56, kind::INSTANCE);
}

#[test]
fn macro_labels_exist_above_zmax() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_with(1000, true)).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for (name, cell, x) in [("u0", 0, 1000), ("m0", 1, 8000)] {
        let inst = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(LibCellId::new(cell)),
            )
            .unwrap();
        t.place(inst, Point { x, y: 2000 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let zmax = a.meta().world.zmax;
    assert!(zmax > 0);
    // At every level the macro name is in the tiles, and the instance name only at zmax.
    for z in 0..=zmax {
        let mut names: Vec<String> = Vec::new();
        for (id, group) in a
            .ids()
            .filter(|(id, g)| id.z == z && *g == sc_tiles::PLACEMENT)
        {
            let tile = group_blob(&a, id, group).unwrap();
            names.extend(tile.labels.into_iter().map(|l| l.1));
        }
        names.sort();
        names.dedup();
        let want: &[&str] = if z == zmax { &["m0", "u0"] } else { &["m0"] };
        assert_eq!(names, want, "level {z}");
    }
}

#[test]
fn special_wiring_has_its_own_raster_at_coarse_levels() {
    // Thin regular and thin special wires on one metal: both are rasters at the coarse levels.
    let d = design_with(|t, net| {
        for i in 0..40 {
            t.add_seg(seg(
                net,
                MET1,
                (500, 1000 + i * 400),
                (9500, 1000 + i * 400),
                20,
            ))
            .unwrap();
        }
        for i in 0..40 {
            let mut s = seg(
                net,
                MET1,
                (10_500, 1200 + i * 400),
                (19_500, 1200 + i * 400),
                20,
            );
            s.kind = RouteKind::Special;
            t.add_seg(s).unwrap();
        }
    });
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let regular = Layer::on(Kind::Wires, MET1 as u16);
    let special = Layer::on(Kind::SpecialWires, MET1 as u16);
    let mut checked = 0;
    for (id, group) in a
        .ids()
        .filter(|(id, g)| id.z < a.meta().world.zmax && *g == MET1 as u16)
    {
        let tile = group_blob(&a, id, group).unwrap();
        let raster = |l: Layer| {
            tile.rasters
                .iter()
                .find(|r| r.0 == l)
                .map(|r| r.1.to_coverage().iter().filter(|v| **v > 0).count())
        };
        let (r, s) = (raster(regular), raster(special));
        // Where a tile has both, the coverage of each is its own: the left half of the world
        // holds the regular wires, the right half the special ones.
        let b = id.bounds(&a.meta().world);
        let mid = 10_000;
        if b[2] <= mid {
            assert!(s.is_none(), "{id:?}");
        }
        if b[0] >= mid {
            assert!(r.is_none(), "{id:?}");
        }
        if r.is_some() || s.is_some() {
            checked += 1;
        }
        // The coverage of each is its own: a sample of the regular raster lies in the left
        // half of the world (one sample of slack), a sample of the special raster in the right.
        let side = (b[2] - b[0]) as f64;
        let x_of =
            |i: usize| b[0] as f64 + (i % sc_tiles::RASTER) as f64 * side / sc_tiles::RASTER as f64;
        let slack = side / sc_tiles::RASTER as f64 + 1.0;
        for (layer, left) in [(regular, true), (special, false)] {
            if let Some((_, r)) = tile.rasters.iter().find(|r| r.0 == layer) {
                let r = r.to_coverage();
                for (i, v) in r.iter().enumerate() {
                    if *v > 0 {
                        let x = x_of(i);
                        if left {
                            assert!(x <= (mid as f64) + slack, "{id:?} regular at {x}");
                        } else {
                            assert!(x + slack >= (mid as f64), "{id:?} special at {x}");
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 0);
    // Both layers have a raster somewhere, so a client can hide either one at a coarse level.
    let any = |l: Layer| {
        a.ids()
            .filter(|(id, g)| id.z < a.meta().world.zmax && *g == MET1 as u16)
            .any(|(id, g)| {
                group_blob(&a, id, g)
                    .unwrap()
                    .rasters
                    .iter()
                    .any(|r| r.0 == l)
            })
    };
    assert!(any(regular) && any(special));
}

#[test]
fn a_macro_that_spans_tiles_is_named_in_every_tile_it_touches_at_every_level() {
    // A macro of 4000 x 3000 DBU in a die of 20000: at the finest level it spans several tiles,
    // and the one that holds its lower left corner is only one of them.
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_with(1000, true)).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    for (name, cell, x) in [("u0", 0, 1000), ("m0", 1, 8000)] {
        let inst = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                name,
                top,
                MasterRef::LibCell(LibCellId::new(cell)),
            )
            .unwrap();
        t.place(inst, Point { x, y: 2000 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let zmax = a.meta().world.zmax;
    let mut multi = 0;
    for z in 0..=zmax {
        // Every placement tile that has the macro as a vector has its name.
        for (id, group) in a
            .ids()
            .filter(|(id, g)| id.z == z && *g == sc_tiles::PLACEMENT)
        {
            let tile = group_blob(&a, id, group).unwrap();
            let has_macro = tile
                .vectors
                .iter()
                .any(|(l, f)| *l == Layer::MACROS && !f.is_empty());
            let named = tile.labels.iter().any(|l| l.1 == "m0");
            assert_eq!(has_macro, named, "level {z} tile {id:?}");
            // At most one label per object in a tile.
            let mut objects: Vec<u64> = tile.labels.iter().map(|l| l.0).collect();
            objects.sort_unstable();
            let n = objects.len();
            objects.dedup();
            assert_eq!(n, objects.len(), "level {z} tile {id:?}");
            if has_macro && z == zmax {
                multi += 1;
            }
        }
    }
    // The macro spans several tiles at the finest level (else the test shows nothing).
    assert!(multi > 1, "{multi}");
}

#[test]
fn the_pins_of_a_macro_and_its_covering_obstruction_are_in_their_own_kinds() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset_with(1000, true)).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let inst = t
        .add_inst(
            sc_db::ROOT_SCOPE,
            "m0",
            top,
            MasterRef::LibCell(LibCellId::new(1)),
        )
        .unwrap();
    t.add_pin(inst, "P").unwrap();
    t.place(
        inst,
        Point { x: 8000, y: 2000 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    t.set_die(Some(rect(0, 0, 20_000, 20_000))).unwrap();
    let net = t.add_net(sc_db::ROOT_SCOPE, "n", top).unwrap();
    let _ = net;
    let _ = t.commit("d");
    let d = db.snapshot().design;
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let box_ = [8000, 2000, 12_000, 5000];
    // The macro is a macro.
    assert_eq!(rects(&a, Layer::MACROS), [box_]);
    // The obstruction covers it, on met1, in the kind of obstructions, with no object.
    let obs = Layer::on(Kind::Obstructions, MET1 as u16);
    assert_eq!(rects(&a, obs), [box_]);
    assert_eq!(
        finest(&a, obs)[0].1.object,
        kind::object(kind::OBSTRUCTION, 0)
    );
    // The pin is on its own layer, inside the macro, with the pin as its object.
    let pin = Layer::on(Kind::Pins, MET2 as u16);
    assert_eq!(rects(&a, pin), [[8100, 2100, 8300, 2200]]);
    assert_eq!(finest(&a, pin)[0].1.object >> 56, kind::PIN);
    // Nothing of the pin or the obstruction is in the placement group.
    for (id, g) in a.ids().filter(|(_, g)| *g == sc_tiles::PLACEMENT) {
        let tile = group_blob(&a, id, g).unwrap();
        assert!(
            tile.vectors
                .iter()
                .all(|(l, _)| !matches!(l.kind, Kind::Pins | Kind::Obstructions)),
            "{id:?}"
        );
    }
}

#[test]
fn the_manifest_carries_shape_counts_per_layer_and_kind_and_the_bytes_of_each_group() {
    let d = routed();
    let (a, _) = build_archive(&d, &BuildOptions::default());
    let json = a.meta().to_json();
    let m = sc_tiles::route::parse_meta(&json).unwrap();
    assert_eq!(m.kind_count(MET1 as u16, Kind::Wires), Some(30));
    assert_eq!(m.kind_count(MET2 as u16, Kind::Wires), Some(30));
    // The special stripe counts with the regular wires of its layer.
    assert_eq!(m.kind_count(MET3 as u16, Kind::Wires), Some(1));
    assert_eq!(m.kind_count(VIA1 as u16, Kind::Vias), Some(10));
    assert_eq!(m.kind_total(Kind::Wires), Some(61));
    assert_eq!(m.kind_count(MET3 as u16, Kind::Obstructions), Some(0));
    let total: u64 = a.meta().layer_counts.iter().sum();
    assert_eq!(total, m.counts.iter().map(|c| c.2).sum::<u64>());
    assert_eq!(m.group_bytes.len(), m.groups.len());
    for (g, n) in &m.group_bytes {
        assert!(*n > 0, "group {g} has no bytes");
    }
}
