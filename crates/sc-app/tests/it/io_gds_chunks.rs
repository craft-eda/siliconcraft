//! `io.write_gds`: the chunk cut, the special suffixes and the macro frame (`ORIGIN` and
//! `FOREIGN`), on the routed sky130 fixture of `io_gds`.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::io::Read as _;
use std::sync::Arc;

use craft_core::geom::{Orient, Point};
use craft_core::id::NetId;
use craft_db::library::{Foreign, MasterFrame};
use craft_db::{Design, MasterRef, RouteKind, Seg};
use sc_gds::parse::{Element, Library, parse};
use sc_gds::{CellFile, CellLib};
use sc_io::gds::Stream;

use super::io_gds::{LYT, Setup, read, setup, top, write, write_cells};

/// The stream of `d` with the layer map and the cell stream of `s`, in chunks of `rows` rows.
/// The plan borrows the design, so the tests keep their designs for the whole run.
fn stream_of<'a>(s: &Setup, d: &'a Design, rows: u64) -> Stream<'a> {
    let text = std::fs::read_to_string(&s.lyt).unwrap();
    let (map, _) = sc_gds::read_layer_map(&text, "map.lyt").unwrap();
    let file = CellFile::scan("cells.gds", std::fs::read(&s.cells).unwrap()).unwrap();
    let cells = CellLib::new(vec![file]).unwrap();
    let used = sc_io::gds::used_masters(d, 0..d.insts.len());
    let vias = sc_io::gds::used_vias(d, 0..d.vias.len());
    Stream::new_with(d, &map, &cells, (&used, &vias), "top", &[], rows).unwrap()
}

/// The bytes of the stream with its chunks joined in the order `order`.
fn joined(st: &Stream, order: &[usize]) -> Vec<u8> {
    let mut out = st.prefix().to_vec();
    for &c in order {
        st.encode(c, &mut out).unwrap();
    }
    out.extend(st.suffix());
    out
}

#[test]
fn many_chunks_joined_in_order_are_one_chunk_and_any_other_order_is_not() {
    let s = setup();
    let d = s.ctx.db.snapshot().design.clone();
    let one = stream_of(&s, &d, u64::MAX / 2);
    assert_eq!(one.chunks(), 1);
    let want = joined(&one, &[0]);
    let many = stream_of(&s, &d, 7);
    let n = many.chunks();
    assert!(n > 50, "{n}");
    let in_order: Vec<usize> = (0..n).collect();
    assert_eq!(joined(&many, &in_order), want);
    // The control: chunks joined out of order are another stream, so the equality above
    // can fail.
    let mut swapped = in_order.clone();
    swapped.swap(2, n - 3);
    assert_ne!(joined(&many, &swapped), want);
    let reversed: Vec<usize> = (0..n).rev().collect();
    assert_ne!(joined(&many, &reversed), want);
}

#[test]
fn the_files_of_many_chunks_are_the_same_at_1_and_8_threads_plain_and_gzip() {
    let s = setup();
    let d = s.ctx.db.snapshot().design.clone();
    let reference = joined(&stream_of(&s, &d, u64::MAX / 2), &[0]);
    let st = stream_of(&s, &d, 5);
    assert!(st.chunks() > 100);
    for gz in [false, true] {
        let mut files = Vec::new();
        for threads in [1, 8] {
            let path = s.dir.path().join(format!("c{threads}{gz}.out"));
            let p = path.display().to_string();
            craft_kernel::run_at(threads, || sc_cmd_io::write_gds_stream(&st, gz, &p))
                .unwrap()
                .unwrap();
            files.push(std::fs::read(&path).unwrap());
        }
        assert_eq!(files[0], files[1], "gz {gz}");
        let plain = if gz {
            let mut back = Vec::new();
            flate2::read::MultiGzDecoder::new(&files[0][..])
                .read_to_end(&mut back)
                .unwrap();
            back
        } else {
            files[0].clone()
        };
        assert_eq!(plain, reference, "gz {gz}");
    }
}

#[test]
fn special_wiring_uses_the_special_suffix() {
    let mut s = setup();
    // The file writes special wiring on met1 on its own datatype (68/77).
    let text = LYT
        .replace(
            "layer_map(",
            "layer_map('li1.special : 67/77';'met1.special : 68/77';'met2.special : 69/77';'met3.special : 70/77';'met4.special : 71/77';'met5.special : 72/77';",
        )
        .replace(
            "<special-routing-suffix-string>.drawing</special-routing-suffix-string>",
            "<special-routing-suffix-string>.special</special-routing-suffix-string>",
        );
    assert_ne!(text, LYT);
    let path = s.dir.path().join("special.lyt");
    std::fs::write(&path, text).unwrap();
    s.lyt = path.display().to_string();
    write(&mut s, "a.gds").unwrap();
    let before = read(&s, "a.gds");
    let count_layer = |l: &Library, layer: u16, dt: u16| {
        top(l)
            .elements
            .iter()
            .filter(|e| {
                matches!(e, Element::Boundary { layer: a, datatype, .. } if *a == layer && *datatype == dt)
            })
            .count()
    };
    let count = |l: &Library, dt: u16| count_layer(l, 68, dt);
    // The special wiring of the fixture (the supply grid) is on the special datatype too.
    let (n_special, n_plain) = (count(&before, 77), count(&before, 20));
    let met1 = s
        .ctx
        .db
        .snapshot()
        .design
        .libs
        .as_deref()
        .unwrap()
        .layer("met1")
        .unwrap();
    let mut t = s.ctx.db.begin();
    let seg = Seg {
        kind: RouteKind::Special,
        ..Seg::wire(
            NetId::new(0),
            met1,
            Point { x: 1000, y: 2000 },
            Point { x: 3000, y: 2000 },
            480,
        )
    };
    t.add_seg(seg).unwrap();
    let _ = t.commit("test");
    write(&mut s, "b.gds").unwrap();
    let after = read(&s, "b.gds");
    assert_eq!(count(&after, 77), n_special + 1);
    assert_eq!(count(&after, 20), n_plain);
    // A special wire has no extension by default: the centre line widened and nothing more.
    let found = top(&after).elements.iter().any(|e| {
        matches!(e, Element::Boundary { layer: 68, datatype: 77, xy, .. }
            if (xy[0], xy[2]) == ((1000, 1760), (3000, 2240)))
    });
    assert!(found);
}

#[test]
fn a_foreign_name_and_an_origin_place_the_structure_by_the_macro_frame() {
    let s = setup();
    let mut d = s.ctx.db.snapshot().design.clone();
    let MasterRef::LibCell(cell) = *d.insts.master.get(0) else {
        panic!()
    };
    let mut set = (**d.libs.as_ref().unwrap()).clone();
    let (lib, index) = set.lib_of(cell);
    let master = &mut Arc::make_mut(&mut set.libs[lib].library).masters[index as usize];
    let plain_name = master.name.clone();
    let size = [master.size.x, master.size.y];
    master.frame = MasterFrame {
        origin: Point { x: 0, y: -1000 },
        foreign: Some(Foreign {
            name: "THE_FOREIGN_CELL".to_owned(),
            offset: Point { x: -200, y: 300 },
            orient: Orient::N,
        }),
    };
    let frame = master.frame.clone();
    d.libs = Some(Arc::new(set));
    // The cell streams: the stand-ins of the other masters, and the foreign one by its name.
    let others = write_cells(&s.ctx, s.dir.path(), |n| n != plain_name);
    let own = s.dir.path().join("own.gds");
    let one = vec![("THE_FOREIGN_CELL".to_owned(), size[0], size[1])];
    std::fs::write(&own, sc_gds::stand_in(1000, &one)).unwrap();
    let text = std::fs::read_to_string(&s.lyt).unwrap();
    let (map, _) = sc_gds::read_layer_map(&text, "map.lyt").unwrap();
    let files = [others.as_str(), own.to_str().unwrap()]
        .iter()
        .map(|p| CellFile::scan(p, std::fs::read(p).unwrap()).unwrap())
        .collect();
    let cells = CellLib::new(files).unwrap();
    let used = sc_io::gds::used_masters(&d, 0..d.insts.len());
    let vias = sc_io::gds::used_vias(&d, 0..d.vias.len());
    let st = Stream::new(&d, &map, &cells, &used, &vias, "top", &[]).unwrap();
    let order: Vec<usize> = (0..st.chunks()).collect();
    let parsed = parse(&joined(&st, &order)).unwrap();
    let t = top(&parsed);
    let at = (*d.insts.x.get(0), *d.insts.y.get(0));
    let orient = *d.insts.orient.get(0);
    let want = sc_io::gds::structure_place(orient, size, &frame, at).unwrap();
    let plain = sc_io::gds::structure_place(orient, size, &MasterFrame::default(), at).unwrap();
    assert_ne!(want.at, plain.at);
    assert!(
        t.elements.iter().any(|e| matches!(e,
            Element::Sref { name, at, .. } if name == "THE_FOREIGN_CELL" && *at == want.at)),
        "{want:?}"
    );
    // No instance refers to the master name any more: the structure has the foreign name.
    assert!(
        !t.elements
            .iter()
            .any(|e| matches!(e, Element::Sref { name, .. } if *name == plain_name))
    );
}
