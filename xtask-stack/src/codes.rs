//! The check that the diagnostic code registry is complete.
//!
//! The registry itself is `sc_app::codes::registered()`.

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use craft_api::diag::Severity;
    use sc_app::codes::registered;

    /// The code strings of every `pub` or `pub(crate)` `const NAME: Code = Code::error("...")`
    /// (or `warning`, `note`) in the sources under `dir`, with the file that defines it and
    /// the name.
    fn constants(dir: &Path, out: &mut Vec<(String, String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                constants(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                for line in text.lines() {
                    let line = line.trim_start();
                    let Some(rest) = line
                        .strip_prefix("pub const ")
                        .or_else(|| line.strip_prefix("pub(crate) const "))
                    else {
                        continue;
                    };
                    let Some((_, after)) = rest.split_once(": Code = Code::") else {
                        continue;
                    };
                    let Some(tail) = ["error(\"", "warning(\"", "note(\""]
                        .iter()
                        .find_map(|w| after.strip_prefix(w))
                    else {
                        continue;
                    };
                    if let Some(end) = tail.find('"') {
                        let name = rest.split(':').next().unwrap_or_default().trim();
                        out.push((
                            tail[..end].to_owned(),
                            path.display().to_string(),
                            name.to_owned(),
                        ));
                    }
                }
            }
        }
    }

    #[test]
    fn every_code_constant_is_registered_exactly_once() {
        let root = crate::xtask_dir().join("../crates");
        let mut consts = Vec::new();
        for krate in registered() {
            constants(&root.join(krate.krate).join("src"), &mut consts);
        }
        assert!(consts.len() > 60, "found only {} constants", consts.len());

        // No two constants share a string.
        let mut by_string: BTreeMap<&str, &str> = BTreeMap::new();
        for (s, file, _) in &consts {
            if let Some(prev) = by_string.insert(s, file) {
                panic!("code {s} is defined in {prev} and in {file}");
            }
        }

        // The registry lists each code once, and no two entries share a string.
        let mut registry: BTreeMap<&str, usize> = BTreeMap::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                assert!(c.code.is_valid(), "{}", c.code.as_str());
                assert!(
                    !c.summary.is_empty() && !c.explanation.is_empty(),
                    "{} needs a summary and an explanation",
                    c.code.as_str()
                );
                *registry.entry(c.code.as_str()).or_default() += 1;
            }
        }
        for (s, n) in &registry {
            assert_eq!(*n, 1, "code {s} is registered {n} times");
        }

        // Every constant is registered, and every registered code has a constant.
        for s in by_string.keys() {
            assert!(registry.contains_key(s), "code {s} is not registered");
        }
        for s in registry.keys() {
            assert!(
                by_string.contains_key(s),
                "registered code {s} has no constant"
            );
        }
    }

    #[test]
    fn each_crate_uses_its_own_prefixes() {
        let prefixes = [
            ("craft-api", vec!["API"]),
            ("craft-kernel", vec!["KRN", "APP"]),
            ("craft-format", vec!["IO"]),
            ("craft-liberty", vec!["LIB"]),
            ("craft-verilog", vec!["VLG"]),
            ("sc-bookshelf", vec!["BKS"]),
            ("sc-routefmt", vec!["GDE", "IGR"]),
            ("sc-gds", vec!["GDS"]),
            ("sc-def", vec!["DEF"]),
            ("craft-lef", vec!["LEF"]),
            ("sc-sdc", vec!["SDC"]),
            ("sc-io", vec!["BKS", "DEF", "GDS", "VLG"]),
            ("craft-db", vec!["SCL", "DB"]),
            ("sc-spef", vec!["SPF"]),
            ("sc-sdf", vec!["SDF"]),
            ("sc-saif", vec!["SAF"]),
            ("craft-wave", vec!["WAV"]),
            ("craft-rckit", vec!["RCM"]),
            ("craft-rcx-rules", vec!["RCX"]),
            ("sc-extract", vec!["EXT"]),
            ("sc-libbuild", vec!["LB"]),
            ("sc-tiles", vec!["TIL"]),
            ("craft-word", vec!["WRD"]),
            ("craft-lean", vec!["WLN"]),
            ("craft-aiger", vec!["BIT"]),
            ("sc-blif", vec!["BLF"]),
            ("craft-bit", vec!["BIT"]),
            ("craft-worker", vec!["WRK"]),
            ("sc-bundle", vec!["BND"]),
            ("sc-blocks", vec!["BLK"]),
            ("craft-sat", vec!["SAT"]),
            ("craft-bv", vec!["SBV"]),
            ("sc-check", vec!["CHK"]),
            ("sc-synth", vec!["SYN", "APP"]),
            ("sc-pins", vec!["PIN"]),
            ("sc-buffer", vec!["BUF"]),
            ("sc-size", vec!["SIZ"]),
            ("sc-steiner", vec!["STN"]),
            ("sc-ctree", vec!["CTR"]),
            ("sc-dft", vec!["DFT"]),
            ("sc-upf", vec!["UPF"]),
            ("sc-power-intent", vec!["PWI"]),
            ("sc-cts", vec!["CTS"]),
            ("sc-opt", vec!["OPT", "APP"]),
            ("sc-timing", vec!["TIM", "APP"]),
            ("sc-power", vec!["PWR"]),
            ("sc-replay", vec!["RPL"]),
            ("sc-floorplan", vec!["FLP"]),
            ("sc-macro", vec!["MAC"]),
            ("sc-grid", vec!["GRD"]),
            ("sc-route", vec!["RTE"]),
            ("sc-drc", vec!["DRC"]),
            ("sc-place", vec!["PLC"]),
            ("craft-frontend", vec!["RTL"]),
            ("sc-app", vec!["APP"]),
            ("craft-cmd-base", vec!["APP"]),
            ("sc-cmd-pass", vec!["PCM"]),
            ("sc-cmd-io", vec!["APP"]),
            ("sc-cmd-synth", vec!["APP"]),
            ("sc-cmd-view", vec!["APP"]),
            ("fc-equiv", vec!["EQV"]),
            ("fc-rtl", vec!["EQV"]),
            ("craft-word-model", vec!["EQV"]),
            ("craft-model", vec!["EQV"]),
            ("fc-netlist", vec!["EQV"]),
        ];
        for krate in registered() {
            let want = &prefixes
                .iter()
                .find(|(n, _)| *n == krate.krate)
                .expect("crate listed")
                .1;
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                let letters: String = c
                    .code
                    .as_str()
                    .chars()
                    .take_while(char::is_ascii_uppercase)
                    .collect();
                assert!(want.contains(&letters.as_str()), "{}", c.code.as_str());
            }
        }
    }

    /// The crates of the equivalence group, which may raise only `EQV` codes. A test compares
    /// the list with `members` of `[isolated.equiv]` in `xtask/layers.toml`.
    const EQUIV_CRATES: [&str; 8] = [
        "fc-equiv",
        "craft-model-aig",
        "fc-cert",
        "craft-model",
        "fc-netlist",
        "fc-rtl",
        "fc-search",
        "craft-word-model",
    ];

    /// The members of `[isolated.equiv]` in `xtask/layers.toml`.
    fn equiv_members() -> Vec<String> {
        let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|e| panic!("{e}"));
        let path = std::path::Path::new(&dir).join("../xtask/layers.toml");
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        let table: toml::Table = toml::from_str(&text).unwrap_or_else(|e| panic!("{e}"));
        let members = table["isolated"]["equiv"]["members"]
            .as_array()
            .unwrap_or_else(|| panic!("members of [isolated.equiv]"));
        let mut v: Vec<String> = members
            .iter()
            .map(|m| m.as_str().unwrap_or_default().to_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn equiv_crates_are_the_members_of_the_isolated_group() {
        let mut list: Vec<String> = EQUIV_CRATES.iter().map(|s| (*s).to_owned()).collect();
        list.sort();
        assert_eq!(
            list,
            equiv_members(),
            "EQUIV_CRATES in xtask-stack/src/codes.rs and `members` of [isolated.equiv] in \
             xtask/layers.toml must name the same crates"
        );
        // Every registered crate of the group is covered by the list.
        for krate in registered() {
            if equiv_members().iter().any(|m| m == krate.krate) {
                assert!(EQUIV_CRATES.contains(&krate.krate), "{}", krate.krate);
            }
        }
    }

    /// The `EQV` numbers a crate of the equivalence group may use, as an inclusive range.
    /// `craft-model-aig`, `fc-search` and `fc-cert` raise no codes and have no range.
    fn equiv_range(krate: &str) -> Option<(u32, u32)> {
        match krate {
            "fc-equiv" => Some((1, 99)),
            "fc-rtl" => Some((100, 199)),
            "craft-word-model" => Some((200, 299)),
            "craft-model" => Some((300, 399)),
            "fc-netlist" => Some((400, 499)),
            _ => None,
        }
    }

    /// Why `code`, registered by `krate`, is not allowed, or `None` if it is.
    fn equiv_out_of_range(krate: &str, code: &str) -> Option<String> {
        let Some(number) = code.strip_prefix("EQV") else {
            return EQUIV_CRATES
                .contains(&krate)
                .then(|| format!("{code} in {krate} does not have the prefix EQV"));
        };
        let Some((lo, hi)) = equiv_range(krate) else {
            return Some(format!("{krate} may not raise {code}: it has no EQV range"));
        };
        match number.parse::<u32>() {
            Ok(n) if (lo..=hi).contains(&n) => None,
            _ => Some(format!(
                "{code} in {krate} is outside EQV{lo:04} to EQV{hi:04}"
            )),
        }
    }

    /// The `BIT` numbers of `craft-aiger`: the reader (0201 to 0214) and the writer codes 0301,
    /// 0304 and 0305. `craft-bit` has every other `BIT` number.
    fn is_aiger_bit(n: u32) -> bool {
        (201..=214).contains(&n) || matches!(n, 301 | 304 | 305)
    }

    /// Why `code`, registered by `krate`, is not allowed in the `BIT` split, or `None`.
    fn bit_out_of_range(krate: &str, code: &str) -> Option<String> {
        let number = code.strip_prefix("BIT")?.parse::<u32>().ok()?;
        match krate {
            "craft-aiger" if !is_aiger_bit(number) => Some(format!(
                "{code} in craft-aiger is not one of BIT0201 to BIT0214, BIT0301, BIT0304, BIT0305"
            )),
            "craft-bit" if is_aiger_bit(number) => {
                Some(format!("{code} in craft-bit belongs to craft-aiger"))
            }
            _ => None,
        }
    }

    /// The `VLG` numbers of `craft-verilog`: the reader codes 0001 to 0007. `sc-io` has every other
    /// `VLG` number (the loader and the writer).
    fn is_verilog_reader_vlg(n: u32) -> bool {
        (1..=7).contains(&n)
    }

    /// Why `code`, registered by `krate`, is not allowed in the `VLG` split, or `None`.
    fn vlg_out_of_range(krate: &str, code: &str) -> Option<String> {
        let number = code.strip_prefix("VLG")?.parse::<u32>().ok()?;
        match krate {
            "craft-verilog" if !is_verilog_reader_vlg(number) => Some(format!(
                "{code} in craft-verilog is not one of VLG0001 to VLG0007"
            )),
            "sc-io" if is_verilog_reader_vlg(number) => {
                Some(format!("{code} in sc-io belongs to craft-verilog"))
            }
            _ => None,
        }
    }

    /// The `BKS` numbers of `sc-bookshelf`: the reader codes 0001 to 0007, the masters codes 0110
    /// to 0112 and 0118. `sc-io` has every other `BKS` number (the loader and the writer).
    fn is_bookshelf_reader_bks(n: u32) -> bool {
        (1..=7).contains(&n) || (110..=112).contains(&n) || n == 118
    }

    /// Why `code`, registered by `krate`, is not allowed in the `BKS` split, or `None`.
    fn bks_out_of_range(krate: &str, code: &str) -> Option<String> {
        let number = code.strip_prefix("BKS")?.parse::<u32>().ok()?;
        match krate {
            "sc-bookshelf" if !is_bookshelf_reader_bks(number) => Some(format!(
                "{code} in sc-bookshelf is not one of BKS0001 to BKS0007, BKS0110 to BKS0112, BKS0118"
            )),
            "sc-io" if is_bookshelf_reader_bks(number) => {
                Some(format!("{code} in sc-io belongs to sc-bookshelf"))
            }
            _ => None,
        }
    }

    #[test]
    fn bks_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if c.code.as_str().starts_with("BKS") {
                    seen += 1;
                }
                if let Some(why) = bks_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen > 30, "{seen}");
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail.
        assert!(bks_out_of_range("sc-bookshelf", "BKS0001").is_none());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0007").is_none());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0110").is_none());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0118").is_none());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0008").is_some());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0101").is_some());
        assert!(bks_out_of_range("sc-bookshelf", "BKS0113").is_some());
        assert!(bks_out_of_range("sc-io", "BKS0003").is_some());
        assert!(bks_out_of_range("sc-io", "BKS0112").is_some());
        assert!(bks_out_of_range("sc-io", "BKS0118").is_some());
        assert!(bks_out_of_range("sc-io", "BKS0101").is_none());
        assert!(bks_out_of_range("sc-io", "BKS0212").is_none());
    }

    /// The `DEF` numbers of `sc-def`: the reader codes 0001 to 0019. `sc-io` has every other
    /// `DEF` number (the loader and the writer).
    fn is_def_reader(n: u32) -> bool {
        (1..=19).contains(&n)
    }

    /// Why `code`, registered by `krate`, is not allowed in the `DEF` split, or `None`.
    fn def_out_of_range(krate: &str, code: &str) -> Option<String> {
        let number = code.strip_prefix("DEF")?.parse::<u32>().ok()?;
        match krate {
            "sc-def" if !is_def_reader(number) => {
                Some(format!("{code} in sc-def is not one of DEF0001 to DEF0019"))
            }
            "sc-io" if is_def_reader(number) => Some(format!("{code} in sc-io belongs to sc-def")),
            _ => None,
        }
    }

    #[test]
    fn def_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if c.code.as_str().starts_with("DEF") {
                    seen += 1;
                }
                if let Some(why) = def_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen > 50, "{seen}");
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail.
        assert!(def_out_of_range("sc-def", "DEF0001").is_none());
        assert!(def_out_of_range("sc-def", "DEF0019").is_none());
        assert!(def_out_of_range("sc-def", "DEF0020").is_some());
        assert!(def_out_of_range("sc-def", "DEF0101").is_some());
        assert!(def_out_of_range("sc-io", "DEF0003").is_some());
        assert!(def_out_of_range("sc-io", "DEF0019").is_some());
        assert!(def_out_of_range("sc-io", "DEF0101").is_none());
        assert!(def_out_of_range("sc-io", "DEF0224").is_none());
    }

    /// The `GDS` numbers of `sc-gds`: the layer map and cell stream reader codes 0001 to 0007 and
    /// 0010. `sc-io` has every other `GDS` number (the writer).
    fn is_gds_reader(n: u32) -> bool {
        (1..=7).contains(&n) || n == 10
    }

    /// Why `code`, registered by `krate`, is not allowed in the `GDS` split, or `None`.
    fn gds_out_of_range(krate: &str, code: &str) -> Option<String> {
        let number = code.strip_prefix("GDS")?.parse::<u32>().ok()?;
        match krate {
            "sc-gds" if !is_gds_reader(number) => Some(format!(
                "{code} in sc-gds is not one of GDS0001 to GDS0007, GDS0010"
            )),
            "sc-io" if is_gds_reader(number) => Some(format!("{code} in sc-io belongs to sc-gds")),
            _ => None,
        }
    }

    #[test]
    fn gds_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if c.code.as_str().starts_with("GDS") {
                    seen += 1;
                }
                if let Some(why) = gds_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen >= 13, "{seen}");
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail.
        assert!(gds_out_of_range("sc-gds", "GDS0001").is_none());
        assert!(gds_out_of_range("sc-gds", "GDS0007").is_none());
        assert!(gds_out_of_range("sc-gds", "GDS0010").is_none());
        assert!(gds_out_of_range("sc-gds", "GDS0008").is_some());
        assert!(gds_out_of_range("sc-gds", "GDS0011").is_some());
        assert!(gds_out_of_range("sc-io", "GDS0004").is_some());
        assert!(gds_out_of_range("sc-io", "GDS0010").is_some());
        assert!(gds_out_of_range("sc-io", "GDS0008").is_none());
        assert!(gds_out_of_range("sc-io", "GDS0013").is_none());
    }

    #[test]
    fn vlg_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if c.code.as_str().starts_with("VLG") {
                    seen += 1;
                }
                if let Some(why) = vlg_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen > 30, "{seen}");
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail.
        assert!(vlg_out_of_range("craft-verilog", "VLG0001").is_none());
        assert!(vlg_out_of_range("craft-verilog", "VLG0007").is_none());
        assert!(vlg_out_of_range("craft-verilog", "VLG0008").is_some());
        assert!(vlg_out_of_range("craft-verilog", "VLG0101").is_some());
        assert!(vlg_out_of_range("sc-io", "VLG0005").is_some());
        assert!(vlg_out_of_range("sc-io", "VLG0101").is_none());
        assert!(vlg_out_of_range("sc-io", "VLG0201").is_none());
    }

    #[test]
    fn bit_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if c.code.as_str().starts_with("BIT") {
                    seen += 1;
                }
                if let Some(why) = bit_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen > 40, "{seen}");
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail.
        assert!(bit_out_of_range("craft-aiger", "BIT0201").is_none());
        assert!(bit_out_of_range("craft-aiger", "BIT0305").is_none());
        assert!(bit_out_of_range("craft-aiger", "BIT0302").is_some());
        assert!(bit_out_of_range("craft-aiger", "BIT0101").is_some());
        assert!(bit_out_of_range("craft-aiger", "BIT0215").is_some());
        assert!(bit_out_of_range("craft-bit", "BIT0214").is_some());
        assert!(bit_out_of_range("craft-bit", "BIT0301").is_some());
        assert!(bit_out_of_range("craft-bit", "BIT0302").is_none());
        assert!(bit_out_of_range("craft-bit", "BIT0601").is_none());
    }

    #[test]
    fn equiv_codes_stay_in_their_crate_range() {
        let mut seen = 0;
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                seen += 1;
                if let Some(why) = equiv_out_of_range(krate.krate, c.code.as_str()) {
                    bad.push(why);
                }
            }
        }
        assert!(seen > 0);
        assert!(bad.is_empty(), "{}", bad.join("\n"));

        // The check can fail: synthetic codes outside the ranges.
        assert!(equiv_out_of_range("fc-equiv", "EQV0001").is_none());
        assert!(equiv_out_of_range("fc-equiv", "EQV0099").is_none());
        assert!(equiv_out_of_range("fc-equiv", "EQV0100").is_some());
        assert!(equiv_out_of_range("fc-rtl", "EQV0099").is_some());
        assert!(equiv_out_of_range("fc-rtl", "EQV0199").is_none());
        assert!(equiv_out_of_range("craft-word-model", "EQV0300").is_some());
        assert!(equiv_out_of_range("craft-model", "EQV0399").is_none());
        assert!(equiv_out_of_range("craft-model", "EQV0400").is_some());
        assert!(equiv_out_of_range("fc-netlist", "EQV0400").is_none());
        assert!(equiv_out_of_range("fc-netlist", "EQV0499").is_none());
        assert!(equiv_out_of_range("fc-netlist", "EQV0399").is_some());
        assert!(equiv_out_of_range("craft-model", "WRD0300").is_some());
        assert!(equiv_out_of_range("fc-search", "EQV0001").is_some());
        // A crate of the group may raise no other prefix, each one of them; another crate may.
        for krate in EQUIV_CRATES {
            let why = equiv_out_of_range(krate, "WRD0001");
            assert!(
                why.is_some_and(|w| w.contains("does not have the prefix EQV")),
                "{krate}"
            );
        }
        assert!(equiv_out_of_range("craft-word", "WRD0001").is_none());
        assert!(equiv_out_of_range("fc-cert", "EQV0001").is_some());
    }

    /// Checks that an explanation ends with `Severity: <error|warning|note>.` as its last
    /// sentence and names a severity nowhere else. Returns the severity.
    fn check_severity(explanation: &str) -> Result<&'static str, String> {
        let text = explanation.split_whitespace().collect::<Vec<_>>().join(" ");
        let (head, last) = text
            .rsplit_once(". ")
            .map_or(("", text.as_str()), |(h, l)| (h, l));
        let sev = match last.strip_prefix("Severity: ") {
            Some("error.") => "error",
            Some("warning.") => "warning",
            Some("note.") => "note",
            _ => return Err(format!("the last sentence is not a severity: {last:?}")),
        };
        if head.contains("Severity:") {
            return Err("a severity sentence is not the last sentence".to_owned());
        }
        Ok(sev)
    }

    #[test]
    fn explanations_end_with_severity() {
        let mut bad = Vec::new();
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                if let Err(why) = check_severity(c.explanation) {
                    bad.push(format!("{}: {why}", c.code.as_str()));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn severity_check_catches_each_failure() {
        assert_eq!(
            check_severity("It broke. Fix it.\n    Severity: error."),
            Ok("error")
        );
        assert_eq!(check_severity("Severity: note."), Ok("note"));
        // Missing.
        assert!(check_severity("It broke. Fix it.").is_err());
        // Misplaced: advice after the severity.
        assert!(check_severity("It broke. Severity: error. Fix it.").is_err());
        // Said twice.
        assert!(check_severity("Severity: error. It broke. Severity: error.").is_err());
        // Not a severity.
        assert!(check_severity("It broke. Severity: fatal.").is_err());
        assert!(check_severity("It broke. Severity: error").is_err());
        assert!(check_severity("It broke, severity: error.").is_err());
    }

    #[test]
    fn registered_severity_matches_the_explanation() {
        let mut bad = Vec::new();
        let mut n = 0;
        for krate in registered() {
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                n += 1;
                let stated = check_severity(c.explanation);
                if stated != Ok(severity_word(c.severity())) {
                    bad.push(format!(
                        "{}: registered {:?}, explanation says {stated:?}",
                        c.code.as_str(),
                        c.severity()
                    ));
                }
            }
        }
        assert!(n > 400, "found only {n} codes");
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    fn severity_word(s: Severity) -> &'static str {
        match s {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        }
    }

    /// The numbered lines of `text` before its test module. The test module starts at a
    /// `#[cfg(test)]` line in column 0 that is followed by a `mod` line; an indented
    /// attribute on a field or a function, or one on another item, does not end the
    /// production code. Tests raise real codes at any severity as sample data.
    fn production_lines(text: &str) -> Vec<(usize, &str)> {
        let lines: Vec<&str> = text.lines().collect();
        let mut out = Vec::new();
        for (n, line) in lines.iter().enumerate() {
            let next = lines.get(n + 1).copied().unwrap_or_default();
            if *line == "#[cfg(test)]" && next.contains("mod ") {
                break;
            }
            out.push((n + 1, *line));
        }
        out
    }

    /// The `Code::<severity>("TEXT")` literals in `text`, up to its test module, with the
    /// line of each.
    fn code_literals(text: &str) -> Vec<(usize, Severity, String)> {
        let mut out = Vec::new();
        for (n, line) in production_lines(text) {
            for (word, severity) in [
                ("Code::error(\"", Severity::Error),
                ("Code::warning(\"", Severity::Warning),
                ("Code::note(\"", Severity::Note),
            ] {
                for (at, _) in line.match_indices(word) {
                    let tail = &line[at + word.len()..];
                    if let Some(end) = tail.find('"') {
                        out.push((n, severity, tail[..end].to_owned()));
                    }
                }
            }
        }
        out
    }

    fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|x| x == "rs")
                && path.file_name().is_some_and(|n| n != "tests.rs")
            {
                out.push(path);
            }
        }
    }

    /// A code carries its severity in its constant, and `Diagnostic::new` takes it from
    /// there, so a raise site cannot choose one. The only way left to disagree is a second
    /// literal of a registered code with another severity. This finds those.
    #[test]
    fn every_code_literal_has_the_registered_severity() {
        let root = crate::xtask_dir().join("../crates");
        let mut registry = BTreeMap::new();
        let mut files = Vec::new();
        for krate in registered() {
            rust_files(&root.join(krate.krate).join("src"), &mut files);
            for c in krate.codes.iter().flat_map(|t| t.iter()) {
                registry.insert(c.code.as_str().to_owned(), c.severity());
            }
        }
        let mut seen = 0;
        let mut bad = Vec::new();
        for path in &files {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            for (line, severity, code) in code_literals(&text) {
                seen += 1;
                match registry.get(&code) {
                    Some(want) if *want == severity => {}
                    Some(want) => bad.push(format!(
                        "{}:{line}: {code} is {severity:?} here and registered as {want:?}",
                        path.display()
                    )),
                    None => bad.push(format!(
                        "{}:{line}: {code} is not registered",
                        path.display()
                    )),
                }
            }
        }
        // A code is written once, as its constant: one literal per registered code.
        assert_eq!(seen, registry.len(), "{}", bad.join("\n"));
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn code_literals_are_found_on_synthetic_source() {
        let src = "const A: Code = Code::error(\"AB0001\");\n\
                   let b = (Code::warning(\"AB0002\"), Code::note(\"AB0003\"));\n\
                   // Code::new(\"AB0004\") is not a literal.\n\
                   #[cfg(test)]\n\
                   mod tests;\n\
                   const T: Code = Code::error(\"AB0005\");\n";
        assert_eq!(
            code_literals(src),
            vec![
                (1, Severity::Error, "AB0001".to_owned()),
                (2, Severity::Warning, "AB0002".to_owned()),
                (2, Severity::Note, "AB0003".to_owned()),
            ]
        );
    }

    /// The lines of `text` that call `.with_severity(`, up to its test module.
    fn severity_changes(text: &str) -> Vec<usize> {
        let mut out = Vec::new();
        for (n, line) in production_lines(text) {
            if line.contains(".with_severity(") {
                out.push(n);
            }
        }
        out
    }

    /// `Diagnostic::with_severity` is the one way to give a diagnostic another severity than
    /// its code has. Only the severity policy may use it.
    #[test]
    fn only_the_policy_changes_a_severity() {
        let root = crate::xtask_dir().join("../crates");
        let mut files = Vec::new();
        for krate in registered() {
            rust_files(&root.join(krate.krate).join("src"), &mut files);
        }
        let mut hits = Vec::new();
        for path in &files {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            for line in severity_changes(&text) {
                hits.push(format!("{}:{line}", path.display()));
            }
        }
        // `diag.rs` defines it (a doc comment names it), `policy.rs` calls it.
        let allowed: Vec<_> = hits
            .iter()
            .filter(|h| {
                !h.contains("/sc-app/src/policy.rs:") && !h.contains("/craft-api/src/diag.rs:")
            })
            .collect();
        assert!(allowed.is_empty(), "{allowed:?}");
        assert_eq!(
            hits.iter()
                .filter(|h| h.contains("/sc-app/src/policy.rs:"))
                .count(),
            1,
            "{hits:?}"
        );
    }

    #[test]
    fn severity_changes_are_found_on_synthetic_source() {
        let src = "let a = d.with_severity(s);\n\
                   // not a call: with_severity\n\
                   let b = d\n    .with_severity(s);\n\
                   #[cfg(test)]\n\
                   mod tests;\n\
                   let c = d.with_severity(s);\n";
        assert_eq!(severity_changes(src), vec![1, 4]);
        // An indented attribute is not a test module.
        let src = "struct A {\n    #[cfg(test)]\n    f: u8,\n}\n\
                   fn g() { d.with_severity(s); }\n\
                   #[cfg(test)]\n\
                   fn helper() {}\n\
                   fn h() { d.with_severity(s); }\n\
                   #[cfg(test)]\n\
                   mod tests {}\n\
                   fn t() { d.with_severity(s); }\n";
        assert_eq!(severity_changes(src), vec![5, 8]);
    }
}
