//! Tests of the Bookshelf loader of `sc-io`. They build the synthetic library, and `sc-io` may
//! not depend on this crate, so they live here.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::format_push_string,
    reason = "tests"
)]

mod bookshelf {
    mod load {
        use std::sync::Arc;

        use sc_core::geom::{Orient, Point, Rect};
        use sc_db::{Db, LibSet, PlaceStatus};
        use sc_io::bookshelf::{
            Bookshelf, BookshelfSummary, Masters, load, masters, read_nets, read_nodes, read_pl,
            read_scl, site_size,
        };
        use sc_libbuild::{SyntheticKnobs, build_synthetic, source};

        const NODES: &str = "UCLA nodes 1.0\nNumNodes : 4\nNumTerminals : 2\n\
        \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t2\t2\tterminal\n\tp1\t2\t2\tterminal_NI\n";
        const NETS: &str = "UCLA nets 1.0\nNumNets : 2\nNumPins : 5\n\
        NetDegree : 3 n0\n\ta0 O : 1 -1\n\ta1 I : -1 2\n\tp0 B : 0 0\n\
        NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n";
        const PL: &str = "UCLA pl 1.0\na0 0 0 : N\na1 12 16 : FS\n\
        p0 3 3 : N /FIXED\np1 20 20 : N /FIXED_NI\n";
        const SCL: &str = "UCLA scl 1.0\nNumRows : 2\n\
        CoreRow Horizontal\n Coordinate : 0\n Height : 16\n Sitewidth : 1\n Sitespacing : 1\n\
        \x20SubrowOrigin : 0 NumSites : 24\nEnd\n\
        CoreRow Horizontal\n Coordinate : 16\n Height : 16\n Sitewidth : 1\n Sitespacing : 1\n\
        \x20SubrowOrigin : 0 NumSites : 24\nEnd\n";

        fn design(nodes: &str, nets: &str, pl: &str, scl: &str) -> Bookshelf {
            Bookshelf {
                nodes: read_nodes(nodes.as_bytes(), "a.nodes").unwrap().0,
                nets: read_nets(nets.as_bytes(), "a.nets").unwrap().0,
                places: read_pl(pl.as_bytes(), "a.pl").unwrap().0,
                rows: read_scl(scl.as_bytes(), "a.scl").unwrap().0,
            }
        }

        fn libs(b: &Bookshelf, m: &Masters, scale: u32) -> LibSet {
            let site = site_size(b).unwrap().unwrap_or((1.0, 1.0));
            let knobs = SyntheticKnobs {
                scale,
                ..SyntheticKnobs::default()
            };
            let built = build_synthetic(&source("b", m, site), &[], &knobs, "t").unwrap();
            LibSet::from_libraries(
                "tt",
                vec![sc_db::LoadedLib {
                    path: "b.sclib".to_owned(),
                    digest: built.digest,
                    library: Arc::new(built.library),
                }],
            )
            .unwrap()
        }

        type Loaded = Result<
            (BookshelfSummary, Vec<sc_api::diag::Diagnostic>),
            Vec<sc_api::diag::Diagnostic>,
        >;

        fn run(b: &Bookshelf, scale: u32, db: &mut Db) -> Loaded {
            let m = masters(b).unwrap();
            let l = libs(b, &m, scale);
            let mut t = db.begin();
            let r = load(b, &m, l, "top", &mut t);
            if r.is_ok() {
                let _ = t.commit("load");
            } else {
                assert_untouched(&t);
            }
            r
        }

        /// A failed load changes nothing.
        fn assert_untouched(t: &sc_db::Txn<'_>) {
            let d = t.design();
            assert!(d.modules.is_empty() && d.insts.is_empty() && d.nets.is_empty());
            assert!(d.rows.is_empty() && d.libs.is_none());
            assert!(d.top.is_none() && d.die.is_none());
        }

        fn codes(r: &Loaded) -> Vec<&str> {
            let d = match r {
                Ok((_, d)) | Err(d) => d,
            };
            d.iter().map(|d| d.code().as_str()).collect()
        }

        fn small() -> Bookshelf {
            design(NODES, NETS, PL, SCL)
        }

        #[test]
        fn loads_small_benchmark() {
            let mut db = Db::new();
            let (s, d) = run(&small(), 1, &mut db).unwrap();
            assert_eq!(
                s,
                BookshelfSummary {
                    nodes: 4,
                    terminals: 2,
                    nets: 2,
                    pins: 5,
                    rows: 2
                }
            );
            // The pins p0 and p1 have no offset: one folded note, the Bookshelf rows read as N.
            let cs: Vec<_> = d.iter().map(|d| d.code().as_str()).collect();
            assert_eq!(cs, ["BKS0107", "BKS0108"], "{d:?}");
            let design = db.snapshot().design;
            assert_eq!(design.insts.len(), 4);
            assert_eq!((*design.insts.x.get(1), *design.insts.y.get(1)), (12, 16));
            assert_eq!(*design.insts.orient.get(1), Orient::FS);
            assert_eq!(*design.insts.status.get(1), PlaceStatus::Placed);
            assert_eq!(*design.insts.status.get(2), PlaceStatus::Fixed);
            assert_eq!(*design.insts.status.get(3), PlaceStatus::Fixed);
            assert_eq!(design.rows.len(), 2);
            assert_eq!(*design.rows.origin.get(1), Point { x: 0, y: 16 },);
            assert_eq!(*design.rows.count.get(1), 24);
            assert_eq!(*design.rows.step.get(1), Point { x: 1, y: 0 });
            assert_eq!(*design.rows.orient.get(0), Orient::N);
            assert_eq!(
                design.names.get(design.rows.name.get(1).raw()).as_ref(),
                "1"
            );
            assert_eq!(
                design.names.get(design.rows.site.get(0).raw()).as_ref(),
                "core"
            );
            assert_eq!(
                design.die,
                Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 24, y: 32 }))
            );
            assert!(design.top.is_some());
            assert!(design.libs.is_some());
            assert_eq!(design.nets.len(), 2);
        }

        #[test]
        fn half_unit_offsets_exact() {
            let b = design(
                "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\na 4 4\n",
                "UCLA nets 1.0\nNumNets : 1\nNumPins : 1\nNetDegree : 1 n\n a I : -0.5 0\n",
                "UCLA pl 1.0\na 1.5 0 : N\n",
                SCL,
            );
            let mut db = Db::new();
            run(&b, 2, &mut db).unwrap();
            let design = db.snapshot().design;
            // 1.5 units at scale 2 is 3 DBU.
            assert_eq!(*design.insts.x.get(0), 3);
            let set = design.libs.as_ref().unwrap();
            let cell = set.cell("m0").unwrap();
            // Centre 2 plus offset -0.5 is 1.5 units: 3 DBU.
            assert_eq!(set.master(cell).pins[0].shapes[0].rect.lo.x, 3);
        }

        #[test]
        fn non_integer_dbu_rejected() {
            let b = design(
                "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\na 3 3\n",
                "UCLA nets 1.0\nNumNets : 0\nNumPins : 0\n",
                "UCLA pl 1.0\na 0.5 0 : N\n",
                SCL,
            );
            let mut db = Db::new();
            let r = run(&b, 3, &mut db);
            assert_eq!(codes(&r), ["BKS0109"]);
            let msg = &r.as_ref().unwrap_err()[0].message;
            assert!(msg.contains("lib.synthetic.scale is 3, use 6"), "{msg}");
            // An offset of 0.5 fails in the library build.
            let b = design(
                "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\na 3 3\n",
                "UCLA nets 1.0\nNumNets : 1\nNumPins : 1\nNetDegree : 1 n\n a I : 0.5 0\n",
                "UCLA pl 1.0\na 0 0 : N\n",
                SCL,
            );
            let m = masters(&b).unwrap();
            let e = build_synthetic(
                &source("b", &m, (1.0, 1.0)),
                &[],
                &SyntheticKnobs {
                    scale: 3,
                    ..SyntheticKnobs::default()
                },
                "t",
            )
            .unwrap_err();
            assert!(e.iter().any(|d| d.code().as_str() == "LB0002"), "{e:?}");
        }

        #[test]
        fn unknown_node_in_nets() {
            let nets =
                "UCLA nets 1.0\nNumNets : 1\nNumPins : 2\nNetDegree : 2 nx\n a0 I\n ghost O\n";
            let b = design(NODES, nets, PL, SCL);
            let mut db = Db::new();
            let r = run(&b, 1, &mut db);
            assert_eq!(codes(&r), ["BKS0101"]);
            let Err(d) = r else { unreachable!() };
            assert!(d[0].message.contains("nx") && d[0].message.contains("ghost"));
        }

        #[test]
        fn unknown_node_in_pl() {
            let pl = format!("{PL}ghost 1 1 : N\n");
            let mut db = Db::new();
            let r = run(&design(NODES, NETS, &pl, SCL), 1, &mut db);
            assert_eq!(codes(&r), ["BKS0101"]);
            let Err(d) = r else { unreachable!() };
            assert!(d[0].message.contains("ghost"));
        }

        #[test]
        fn node_without_position() {
            let pl = "UCLA pl 1.0\na0 0 0 : N\na1 12 16 : N\np0 3 3 : N /FIXED\n";
            let mut db = Db::new();
            let r = run(&design(NODES, NETS, pl, SCL), 1, &mut db);
            assert_eq!(codes(&r), ["BKS0102"]);
            let Err(d) = r else { unreachable!() };
            assert!(d[0].message.contains("p1"));
        }

        #[test]
        fn pl_gives_node_twice() {
            let pl = format!("{PL}a0 2 2 : N\n");
            let mut db = Db::new();
            let r = run(&design(NODES, NETS, &pl, SCL), 1, &mut db);
            assert_eq!(codes(&r), ["BKS0104"]);
        }

        #[test]
        fn duplicate_net_name() {
            let nets = NETS.replace("n1", "n0");
            let mut db = Db::new();
            let r = run(&design(NODES, &nets, PL, SCL), 1, &mut db);
            assert_eq!(codes(&r), ["BKS0103"]);
        }

        #[test]
        fn twelve_pin_node_maps_by_name() {
            let mut nets = String::from("UCLA nets 1.0\nNumNets : 12\nNumPins : 12\n");
            for t in 0..12 {
                nets.push_str(&format!("NetDegree : 1 n{t}\n a I : {t} 0\n"));
            }
            let b = design(
                "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\na 40 4\n",
                &nets,
                "UCLA pl 1.0\na 0 0 : N\n",
                SCL,
            );
            let mut db = Db::new();
            run(&b, 1, &mut db).unwrap();
            let d = db.snapshot().design;
            let nm = |n: sc_core::id::NameId| d.names.get(n.raw()).to_string();
            let ports: Vec<String> = (0..12).map(|p| nm(*d.pins.port.get(p))).collect();
            // The library sorts by name: p10 and p11 come before p2.
            assert_eq!(&ports[..5], ["p0", "p1", "p10", "p11", "p2"]);
            for p in 0..12 {
                let net = d.pins.net.get(p).expect("connected");
                let port: usize = nm(*d.pins.port.get(p))[1..].parse().unwrap();
                assert_eq!(nm(*d.nets.name.get(net.raw())), format!("n{port}"));
            }
        }

        const ROWS2: &str = "UCLA scl 1.0\nNumRows : 2\n\
        CoreRow Horizontal\n Coordinate : 0\n Height : 8\n Sitewidth : 1\n Sitespacing : 2\n\
        \x20SubrowOrigin : 0 NumSites : 10\nEnd\n\
        CoreRow Horizontal\n Coordinate : 8\n Height : 8\n Sitewidth : 1\n Sitespacing : 2\n\
        \x20SubrowOrigin : 4 NumSites : 10\nEnd\n";

        #[test]
        fn die_is_row_bbox() {
            // p0 sits inside, p1 is outside: fixed nodes outside are counted. a1 is movable.
            let pl = "UCLA pl 1.0\na0 0 0 : N\na1 12 8 : N\n\
            p0 3 3 : N /FIXED\np1 30 3 : N /FIXED_NI\n";
            let nodes = "UCLA nodes 1.0\nNumNodes : 4\nNumTerminals : 2\n\
            \ta0\t4\t8\n\ta1\t4\t8\n\tp0\t1\t1\tterminal\n\tp1\t2\t2\tterminal_NI\n";
            let nets = "UCLA nets 1.0\nNumNets : 0\nNumPins : 0\n";
            let mut db = Db::new();
            let (_, d) = run(&design(nodes, nets, pl, ROWS2), 1, &mut db).unwrap();
            let die = db.snapshot().design.die;
            assert_eq!(
                die,
                Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 24, y: 16 }))
            );
            let notes: Vec<_> = d
                .iter()
                .filter(|d| d.code().as_str() == "BKS0113")
                .collect();
            assert_eq!(notes.len(), 1, "{d:?}");
            assert!(notes[0].message.contains("1 fixed"), "{}", notes[0].message);
            // Two fixed nodes outside.
            let pl = "UCLA pl 1.0\na0 0 0 : N\na1 12 8 : N\n\
            p0 -3 3 : N /FIXED\np1 30 3 : N /FIXED_NI\n";
            let mut db = Db::new();
            let (_, d) = run(&design(nodes, nets, pl, ROWS2), 1, &mut db).unwrap();
            let notes: Vec<_> = d
                .iter()
                .filter(|d| d.code().as_str() == "BKS0113")
                .collect();
            assert_eq!(notes.len(), 1);
            assert!(notes[0].message.contains("2 fixed"), "{}", notes[0].message);
            // The die did not grow.
            assert_eq!(
                db.snapshot().design.die,
                Some(Rect::new(Point { x: 0, y: 0 }, Point { x: 24, y: 16 }))
            );
        }

        #[test]
        fn mixed_rows_rejected() {
            let scl = ROWS2.replacen("Height : 8", "Height : 9", 1);
            let b = design(NODES, NETS, PL, &scl);
            assert_eq!(site_size(&b).unwrap_err().code().as_str(), "BKS0105");
            let mut db = Db::new();
            let m = masters(&b).unwrap();
            let l = libs(&design(NODES, NETS, PL, SCL), &m, 1);
            let mut t = db.begin();
            let e = load(&b, &m, l, "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0105");
            assert_untouched(&t);
        }

        #[test]
        fn failed_load_cap_and_count() {
            let mut nets =
                String::from("UCLA nets 1.0\nNumNets : 1\nNumPins : 25\nNetDegree : 25 n\n");
            for t in 0..25 {
                nets.push_str(&format!(" ghost{t} I\n"));
            }
            let b = design(NODES, &nets, PL, SCL);
            let mut db = Db::new();
            let Err(d) = run(&b, 1, &mut db) else {
                panic!("loaded")
            };
            assert_eq!(d.len(), 21, "{d:?}");
            assert!(d.iter().all(|x| x.code().as_str() == "BKS0101"));
            assert!(d[20].message.contains("5 more"), "{}", d[20].message);
        }

        #[test]
        fn duplicate_node_names_are_a_diagnostic() {
            // Masters of a design with distinct names, a design that repeats one.
            let b = small();
            let m = masters(&b).unwrap();
            let mut dup = b.clone();
            dup.nodes[1].name.value = dup.nodes[0].name.value.clone();
            let mut db = Db::new();
            let mut t = db.begin();
            let e = load(&dup, &m, libs(&b, &m, 1), "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0114", "{e:?}");
            assert_untouched(&t);
        }

        #[test]
        fn library_of_another_design_rejected() {
            let b = small();
            let m = masters(&b).unwrap();
            // The same shape with other node sizes.
            let other_nodes = NODES.replace("\ta0\t12\t16", "\ta0\t14\t16");
            let other = design(&other_nodes, NETS, PL, SCL);
            let mo = masters(&other).unwrap();
            let mut db = Db::new();
            let mut t = db.begin();
            let e = load(&b, &m, libs(&other, &mo, 1), "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0114", "{e:?}");
            assert!(e[0].message.contains("m0"), "{}", e[0].message);
            assert_untouched(&t);
            // Rows with another site width.
            let scl = SCL.replace("Sitewidth : 1", "Sitewidth : 2");
            let other = design(NODES, NETS, PL, &scl);
            let e = load(&b, &m, libs(&other, &m, 1), "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0114", "{e:?}");
            assert!(e[0].message.contains("site"), "{}", e[0].message);
            assert_untouched(&t);
        }

        const NO_NETS: &str = "UCLA nets 1.0\nNumNets : 0\nNumPins : 0\n";

        #[test]
        fn fixed_node_straddling_or_turned_counts_outside() {
            let nodes = "UCLA nodes 1.0\nNumNodes : 3\nNumTerminals : 3\n\
                \ts\t4\t4\tterminal\n\tr\t20\t4\tterminal\n\tt\t20\t4\tterminal\n";
            // s straddles the right edge, r (20 x 4) turned by E is 4 x 20 and leaves the die
            // (24 x 16) at the top, t (20 x 4) unturned is inside.
            let pl = "UCLA pl 1.0\ns 22 0 : N /FIXED\nr 0 0 : E /FIXED\nt 0 0 : N /FIXED\n";
            let mut db = Db::new();
            let (_, d) = run(&design(nodes, NO_NETS, pl, ROWS2), 1, &mut db).unwrap();
            let notes: Vec<_> = d
                .iter()
                .filter(|d| d.code().as_str() == "BKS0113")
                .collect();
            assert_eq!(notes.len(), 1, "{d:?}");
            assert!(notes[0].message.contains("2 fixed"), "{}", notes[0].message);
        }

        #[test]
        fn no_rows_no_die() {
            let nodes = "UCLA nodes 1.0\nNumNodes : 2\nNumTerminals : 1\n\
                \ta\t4\t4\n\tt\t1\t1\tterminal\n";
            let pl = "UCLA pl 1.0\na 0 0 : N\nt 90 90 : N /FIXED\n";
            let scl = "UCLA scl 1.0\nNumRows : 0\n";
            let mut db = Db::new();
            let (s, d) = run(&design(nodes, NO_NETS, pl, scl), 1, &mut db).unwrap();
            assert_eq!(s.rows, 0);
            assert!(d.is_empty(), "{d:?}");
            let design = db.snapshot().design;
            assert_eq!(design.die, None);
            assert_eq!(design.rows.len(), 0);
        }

        #[test]
        fn second_load_rejected() {
            let b = small();
            let m = masters(&b).unwrap();
            let mut db = Db::new();
            let mut t = db.begin();
            load(&b, &m, libs(&b, &m, 1), "top", &mut t).unwrap();
            let e = load(&b, &m, libs(&b, &m, 1), "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0106");
        }

        fn status_mb(key: &str) -> u64 {
            let s = std::fs::read_to_string("/proc/self/status").unwrap();
            let line = s.lines().find(|l| l.starts_with(key)).unwrap();
            line.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u64>()
                .unwrap()
                / 1024
        }

        fn rss_mb() -> u64 {
            status_mb("VmRSS")
        }

        /// Loads adaptec1 when `SC_ISPD2005` is set (`nix develop .#bench`); not part of CI.
        /// Run: `cargo nextest run -p sc-libbuild --release --run-ignored only ispd2005 --no-capture`.
        #[test]
        #[ignore = "needs the ISPD 2005 benchmarks"]
        #[allow(
            clippy::disallowed_methods,
            clippy::unchecked_time_subtraction,
            reason = "a timing run, outside CI"
        )]
        fn ispd2005_adaptec1() {
            let dir =
                std::path::PathBuf::from(std::env::var_os("SC_ISPD2005").unwrap()).join("adaptec1");
            let rd = |ext: &str| std::fs::read(dir.join(format!("adaptec1.{ext}"))).unwrap();
            let (nodes, nets, pl, scl) = (rd("nodes"), rd("nets"), rd("pl"), rd("scl"));
            let t0 = std::time::Instant::now();
            let b = Bookshelf {
                nodes: read_nodes(&nodes, "n").unwrap().0,
                nets: read_nets(&nets, "n").unwrap().0,
                places: read_pl(&pl, "n").unwrap().0,
                rows: read_scl(&scl, "n").unwrap().0,
            };
            let t1 = t0.elapsed();
            let rss1 = rss_mb();
            let mut db = Db::new();
            let m = masters(&b).unwrap();
            let t2 = t0.elapsed();
            let rss2 = rss_mb();
            let l = libs(&b, &m, 1);
            let t3 = t0.elapsed();
            let rss3 = rss_mb();
            let mut t = db.begin();
            let (s, d) = load(&b, &m, l, "top", &mut t).unwrap();
            let _ = t.commit("load");
            println!(
                "read {t1:?}, masters {:?}, library {:?}, load {:?}, {s:?}, {} masters",
                t2 - t1,
                t3 - t2,
                t0.elapsed() - t3,
                m.masters.len()
            );
            println!(
                "RSS MB: input bytes + model {rss1}, +masters {rss2}, +library {rss3}, +db {}, peak {}",
                rss_mb(),
                status_mb("VmHWM")
            );
            for x in d {
                println!("{}: {}", x.code().as_str(), x.message);
            }
        }

        #[test]
        fn mismatched_library_rejected() {
            let b = small();
            let other = design(
                "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 0\nz 5 5\n",
                "UCLA nets 1.0\nNumNets : 0\nNumPins : 0\n",
                "UCLA pl 1.0\nz 0 0 : N\n",
                SCL,
            );
            let mo = masters(&other).unwrap();
            let m = masters(&b).unwrap();
            let mut db = Db::new();
            let mut t = db.begin();
            let e = load(&b, &m, libs(&other, &mo, 1), "top", &mut t).unwrap_err();
            assert_eq!(e[0].code().as_str(), "BKS0114");
        }
    }
}
