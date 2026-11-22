//! The power grid commands: `floorplan.supply_nets`, `floorplan.pdn_plan`, `floorplan.pdn`,
//! `floorplan.pdn_check` and `floorplan.pdn_remove`.
//!
//! The steps are in `sc_floorplan::pdn`; each command applies what its step returns in one
//! transaction, after the whole result exists, so a failed run opens none.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_db::{RouteKind, RouteStatus, Via, ViaRef};
use sc_floorplan::codes::{CHECK_REPORT, DEFAULT_PLAN};
use sc_floorplan::pdn::build::{DefRef, build_replace};
use sc_floorplan::pdn::check::check_with;
use sc_floorplan::pdn::data::{Axis, Supply, SupplyUse};
use sc_floorplan::pdn::plan::{
    ConnectParams, PatternParams, PatternSpec, StrategyParams, ViaArrayParams, ViaRuleParams, plan,
};
use sc_floorplan::pdn::remove::{ShapeUse, remove};
use sc_floorplan::pdn::supply::supply_nets;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

sc_api::knobs! {
    /// The default power grid plan: rails along the rows and two layers of straps over every
    /// supply net. The defaults are the sky130 high-density plan of the open reference flow.
    pub struct PdnKnobs in "pdn" {
        /// The layers of the rails, the vertical straps and the horizontal straps, in this
        /// order. An empty rail layer takes the lowest routing layer of the cells' rail pins.
        layers: Vec<String> = vec!["met1".to_owned(), "met4".to_owned(), "met5".to_owned()], any, literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// The width of the vertical straps in microns.
        v_width_um: f64 = 1.6, range(0.0, 1000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// The gap between the edges of the vertical straps of one group in microns: half the
        /// pitch less the width, so the nets of a group are half a pitch apart.
        v_spacing_um: f64 = 11.97, range(0.0, 10_000.0), literature("openroad-pdn, pitch / 2"), experimental, semantic;
        /// The pitch of the vertical straps in microns.
        v_pitch_um: f64 = 27.14, range(0.0, 100_000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// From the left edge of the core to the centre of the first vertical strap in microns.
        v_offset_um: f64 = 13.57, range(0.0, 100_000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// The width of the horizontal straps in microns.
        h_width_um: f64 = 1.6, range(0.0, 1000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// The gap between the edges of the horizontal straps of one group in microns: half the
        /// pitch less the width.
        h_spacing_um: f64 = 12.0, range(0.0, 10_000.0), literature("openroad-pdn, pitch / 2"), experimental, semantic;
        /// The pitch of the horizontal straps in microns.
        h_pitch_um: f64 = 27.2, range(0.0, 100_000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
        /// From the bottom edge of the core to the centre of the first horizontal strap in
        /// microns.
        h_offset_um: f64 = 13.6, range(0.0, 100_000.0), literature("orfs-sky130hd-pdn"), experimental, semantic;
    }
}

pub(crate) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, PdnKnobs::defs());
    reg.add(Box::new(SupplyNetsCmd));
    reg.add(Box::new(PdnPlanCmd));
    reg.add(Box::new(PdnCmd));
    reg.add(Box::new(PdnCheckCmd));
    reg.add(Box::new(PdnRemoveCmd));
}

const LOAD: &str = r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }
"#;

/// The use of a supply net.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UseParam {
    /// A power net.
    Power,
    /// A ground net.
    Ground,
}

/// One supply net.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SupplyNetParam {
    /// The net name in the top module; the net is made when the module has none of the name.
    pub name: String,
    /// `power` or `ground`.
    #[serde(rename = "use")]
    pub use_: UseParam,
    /// Pin name patterns: `*` matches any run of characters, `?` one character. A PG pin of a
    /// cell belongs to the first net, in list order, with a matching pattern.
    pub pins: Vec<String>,
}

/// The parameters of `floorplan.supply_nets`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SupplyNetsParams {
    /// The supply nets, in order.
    pub nets: Vec<SupplyNetParam>,
}

/// The output of `floorplan.supply_nets`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SupplyNetsOut {
    /// The supply nets, in order.
    pub nets: Vec<String>,
    /// The nets this run added to the top module.
    pub added: Vec<String>,
    /// The PG pins of instances a supply net connects.
    pub connected_pins: u64,
    /// The PG pins of instances that no supply net connects.
    pub unconnected_pins: u64,
}

struct SupplyNetsCmd;

impl Command<Ctx> for SupplyNetsCmd {
    type Params = SupplyNetsParams;
    type Output = SupplyNetsOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.supply_nets",
            "Declare the supply nets and connect the PG pins",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Declares the power and ground nets of the design and connects the power and ground pins of the cells to them by pin name pattern.\n\n\
            A PG pin is a pin of use power or ground in the library. It belongs to the first net, in list order, with a pattern that matches its name. The connection is a rule kept with the power grid plan; the netlist itself is not changed, so placement and timing see only the signal nets. Each net is made in the top module unless it has one of the name.\n\n\
            A PG pin that no pattern matches is a warning (`FLP0020`) with the count and the first ones. A pattern of a power net that matches a ground pin, or the reverse, is an error (`FLP0021`). Declaring the nets again replaces the list; it is refused while strategies are built (`FLP0024`), and strategies of the plan that name a net the new list does not declare are dropped with a warning (`FLP0043`).",
        )
        .with_examples(const { &[Example::flow("Declare the sky130 supply nets", LOAD)] })
        .with_see_also(&["floorplan.pdn_plan", "floorplan.pdn"])
        .with_diagnostics(&["FLP0009", "FLP0010", "FLP0019", "FLP0020", "FLP0021", "FLP0024", "FLP0043"])
        .with_undoable(true)
        .with_plain_strings(&["nets[].name", "nets[].pins"])
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: SupplyNetsParams) -> Result<SupplyNetsOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let decl: Vec<Supply> = p
            .nets
            .into_iter()
            .map(|n| Supply {
                net: n.name,
                use_: match n.use_ {
                    UseParam::Power => SupplyUse::Power,
                    UseParam::Ground => SupplyUse::Ground,
                },
                pins: n.pins,
            })
            .collect();
        let plan = supply_nets(&snap, &decl)?;
        let top = snap.design.top.ok_or_else(|| {
            Diagnostic::new(sc_floorplan::codes::NO_TOP, "the design has no top module")
        })?;
        let mut t = ctx.db.begin();
        let applied = (|| {
            for n in &plan.add_nets {
                t.add_net(n, top)?;
            }
            t.set_extension(Arc::new(plan.data.clone()))?;
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.supply_nets");
        for w in [plan.warning, plan.dropped].into_iter().flatten() {
            ctx.env.emit(w);
        }
        Ok(SupplyNetsOut {
            nets: decl.into_iter().map(|s| s.net).collect(),
            added: plan.add_nets,
            connected_pins: plan.connected,
            unconnected_pins: plan.unconnected,
        })
    }
}

/// The kind of a pattern.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PatternKindParam {
    /// Rails along the rows.
    Rails,
    /// Straps.
    Straps,
    /// A core ring: the four sides, round the region.
    Ring,
    /// The supply pins of the placed macros, joined to the straps of their net.
    #[serde(rename = "macro_pins")]
    MacroPins,
    /// Straps from the core supply pads to the core ring.
    #[serde(rename = "pad_straps")]
    PadStraps,
}

/// The direction of straps.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DirectionParam {
    /// Along x.
    Horizontal,
    /// Along y.
    Vertical,
}

/// A value for each direction of the sides of a core ring.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Sides<T> {
    /// The bottom and top sides.
    pub horizontal: T,
    /// The left and right sides.
    pub vertical: T,
}

/// One pattern.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatternParam {
    /// The name.
    pub name: String,
    /// `rails`, `straps`, `ring` or `pad_straps`.
    pub kind: PatternKindParam,
    /// The routing layer. Required for straps and pad straps, not allowed for a ring (it has
    /// `layers`); for rails, not given takes the lowest routing layer of the cells' rail pins.
    #[serde(default)]
    pub layer: Option<String>,
    /// Rails: the layer of the cell pins that give the position and width of each rail, for
    /// follow pins on a layer the cells have no pins on; not given is `layer`. Straps: not
    /// allowed.
    #[serde(default)]
    pub pin_layer: Option<String>,
    /// Ring: the routing layer of the horizontal sides (bottom and top) and of the vertical
    /// sides (left and right). Required for a ring, not allowed for any other kind.
    #[serde(default)]
    pub layers: Option<Sides<String>>,
    /// Straps: the direction.
    #[serde(default)]
    pub direction: Option<DirectionParam>,
    /// Straps and pad straps: the width in microns.
    #[serde(default)]
    pub width_um: Option<f64>,
    /// Ring: the band width in microns of the horizontal and of the vertical sides. A side runs
    /// to the outer edge of the crossing bands, so the corners are full squares.
    #[serde(default)]
    pub widths_um: Option<Sides<f64>>,
    /// Straps: the gap between the edges of two straps of one group, in microns. Ring: the gap
    /// between the bands of two nets.
    #[serde(default)]
    pub spacing_um: Option<f64>,
    /// Straps: the distance between groups in microns.
    #[serde(default)]
    pub pitch_um: Option<f64>,
    /// Straps: from the lower or left edge of the region to the centre of the first strap,
    /// in microns. Ring: from the edge of the region to the inner edge of the first band.
    #[serde(default)]
    pub offset_um: Option<f64>,
}

/// The via rule of one pair of adjacent routing layers.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaRuleParam {
    /// The lower layer.
    pub bottom: String,
    /// The upper layer, the routing layer right above `bottom`.
    pub top: String,
    /// A generate via rule of the library between the two.
    pub rule: String,
}

/// A pair of routing layers to connect, as `add_pdn_connect` of the reference generator does.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConnectParam {
    /// The lower layer.
    pub bottom: String,
    /// The upper layer.
    pub top: String,
}

/// A via given by its numbers: an array of cuts between two adjacent routing layers, centred on
/// the crossing, for a layer pair without a generate via rule that fits. It has no default in
/// any part.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaArrayParam {
    /// The name of the design via definition.
    pub name: String,
    /// The lower layer.
    pub bottom: String,
    /// The upper layer, the routing layer right above `bottom`.
    pub top: String,
    /// The width and height of a cut in microns.
    pub cut_size_um: [f64; 2],
    /// The distance between the centres of two cuts in microns, x and y.
    pub cut_pitch_um: [f64; 2],
    /// The number of cut rows.
    pub rows: u32,
    /// The number of cut columns.
    pub cols: u32,
    /// The x and y enclosure of the cut array by the lower layer in microns.
    pub enclosure_bottom_um: [f64; 2],
    /// The x and y enclosure of the cut array by the upper layer in microns.
    pub enclosure_top_um: [f64; 2],
}

/// One strategy.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StrategyParam {
    /// The name: the tag of the shapes it builds.
    pub name: String,
    /// The pattern.
    pub pattern: String,
    /// The supply nets; not given is every supply net in declaration order.
    #[serde(default)]
    pub nets: Option<Vec<String>>,
    /// The region `[x0, y0, x1, y1]` in microns; not given is the core.
    #[serde(default)]
    pub region_um: Option<[f64; 4]>,
    /// Via rules per layer pair; a pair not given takes the first generate rule of the
    /// library for the two layers.
    #[serde(default)]
    pub via_rules: Vec<ViaRuleParam>,
    /// Rectangles `[x0, y0, x1, y1]` in microns that the strategy keeps out of, on every layer.
    #[serde(default)]
    pub blockages_um: Vec<[f64; 4]>,
}

/// The parameters of `floorplan.pdn_plan`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdnPlanParams {
    /// The patterns. With no patterns and no strategies, the plan is the default plan of the
    /// `pdn` knobs.
    #[serde(default)]
    pub patterns: Vec<PatternParam>,
    /// The strategies, in build order.
    #[serde(default)]
    pub strategies: Vec<StrategyParam>,
    /// The pairs of layers to connect. Not given: every crossing of two shapes of one net on
    /// different layers gets a stack. Given: only these pairs, and parallel shapes of a pair
    /// that overlap get a via along the overlap too.
    #[serde(default)]
    pub connects: Vec<ConnectParam>,
    /// Vias given by their numbers; each replaces the generate via rule of its layer pair in
    /// every stack.
    #[serde(default)]
    pub via_arrays: Vec<ViaArrayParam>,
}

/// The output of `floorplan.pdn_plan`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PdnPlanOut {
    /// The pattern names.
    pub patterns: Vec<String>,
    /// The strategy names, in build order.
    pub strategies: Vec<String>,
    /// True when the plan is the default plan of the knobs.
    pub default_plan: bool,
}

fn missing_for(pattern: &str, kind: &str, field: &str) -> Diagnostic {
    Diagnostic::new(
        sc_floorplan::codes::PLAN,
        format!("pattern `{pattern}`: a {kind} needs `{field}`"),
    )
}

fn missing(pattern: &str, field: &str) -> Diagnostic {
    Diagnostic::new(
        sc_floorplan::codes::PLAN,
        format!("pattern `{pattern}`: straps need `{field}`"),
    )
}

/// The fields of a pattern that its kind does not use.
fn unused(p: &PatternParam) -> Vec<&'static str> {
    let given = [
        ("layer", p.layer.is_some()),
        ("pin_layer", p.pin_layer.is_some()),
        ("layers", p.layers.is_some()),
        ("direction", p.direction.is_some()),
        ("width_um", p.width_um.is_some()),
        ("widths_um", p.widths_um.is_some()),
        ("spacing_um", p.spacing_um.is_some()),
        ("pitch_um", p.pitch_um.is_some()),
        ("offset_um", p.offset_um.is_some()),
    ];
    let used: &[&str] = match p.kind {
        PatternKindParam::Rails => &["layer", "pin_layer"],
        PatternKindParam::Straps => &[
            "layer",
            "direction",
            "width_um",
            "spacing_um",
            "pitch_um",
            "offset_um",
        ],
        PatternKindParam::Ring => &["layers", "widths_um", "spacing_um", "offset_um"],
        PatternKindParam::PadStraps => &["layer", "width_um"],
        PatternKindParam::MacroPins => &[],
    };
    given
        .into_iter()
        .filter(|(n, g)| *g && !used.contains(n))
        .map(|(n, _)| n)
        .collect()
}

fn pattern_params(p: PatternParam) -> Result<PatternParams, Diagnostic> {
    if (matches!(
        p.kind,
        PatternKindParam::Ring | PatternKindParam::PadStraps | PatternKindParam::MacroPins
    ) || p.layers.is_some()
        || p.widths_um.is_some())
        && let Some(f) = unused(&p).first()
    {
        return Err(Diagnostic::new(
            sc_floorplan::codes::PLAN,
            format!("pattern `{}`: `{f}` is not a field of this kind", p.name),
        ));
    }
    let spec = match p.kind {
        PatternKindParam::Ring => {
            let layers = p
                .layers
                .ok_or_else(|| missing_for(&p.name, "ring", "layers"))?;
            let widths = p
                .widths_um
                .ok_or_else(|| missing_for(&p.name, "ring", "widths_um"))?;
            PatternSpec::Ring {
                layer_h: layers.horizontal,
                layer_v: layers.vertical,
                width_h_um: widths.horizontal,
                width_v_um: widths.vertical,
                spacing_um: p
                    .spacing_um
                    .ok_or_else(|| missing_for(&p.name, "ring", "spacing_um"))?,
                offset_um: p
                    .offset_um
                    .ok_or_else(|| missing_for(&p.name, "ring", "offset_um"))?,
            }
        }
        PatternKindParam::MacroPins => PatternSpec::MacroPins,
        PatternKindParam::PadStraps => PatternSpec::PadStraps {
            layer: p
                .layer
                .ok_or_else(|| missing_for(&p.name, "pad_straps", "layer"))?,
            width_um: p
                .width_um
                .ok_or_else(|| missing_for(&p.name, "pad_straps", "width_um"))?,
        },
        PatternKindParam::Rails => PatternSpec::Rails {
            layer: p.layer,
            pin_layer: p.pin_layer,
        },
        PatternKindParam::Straps if p.pin_layer.is_some() => {
            return Err(Diagnostic::new(
                sc_floorplan::codes::PLAN,
                format!(
                    "pattern `{}`: `pin_layer` is for rails; straps have no cell pins",
                    p.name
                ),
            ));
        }
        PatternKindParam::Straps => PatternSpec::Straps {
            layer: p.layer.ok_or_else(|| missing(&p.name, "layer"))?,
            axis: match p.direction.ok_or_else(|| missing(&p.name, "direction"))? {
                DirectionParam::Horizontal => Axis::Horizontal,
                DirectionParam::Vertical => Axis::Vertical,
            },
            width_um: p.width_um.ok_or_else(|| missing(&p.name, "width_um"))?,
            spacing_um: p.spacing_um.ok_or_else(|| missing(&p.name, "spacing_um"))?,
            pitch_um: p.pitch_um.ok_or_else(|| missing(&p.name, "pitch_um"))?,
            offset_um: p.offset_um.ok_or_else(|| missing(&p.name, "offset_um"))?,
        },
    };
    Ok(PatternParams { name: p.name, spec })
}

/// The default plan of the knobs: patterns `rails`, `straps_v` and `straps_h`, one strategy of
/// each name over all supply nets.
fn default_plan(k: &PdnKnobs) -> Result<(Vec<PatternParams>, Vec<StrategyParams>), Diagnostic> {
    let [rail, v_layer, h_layer] = k.layers.as_slice() else {
        return Err(Diagnostic::new(
            sc_floorplan::codes::PLAN,
            format!(
                "the knob `pdn.layers` names {} layers; it takes three: rails, vertical straps, horizontal straps",
                k.layers.len()
            ),
        ));
    };
    let patterns = vec![
        PatternParams {
            name: "rails".into(),
            spec: PatternSpec::Rails {
                layer: (!rail.is_empty()).then(|| rail.clone()),
                pin_layer: None,
            },
        },
        PatternParams {
            name: "straps_v".into(),
            spec: PatternSpec::Straps {
                layer: v_layer.clone(),
                axis: Axis::Vertical,
                width_um: k.v_width_um,
                spacing_um: k.v_spacing_um,
                pitch_um: k.v_pitch_um,
                offset_um: k.v_offset_um,
            },
        },
        PatternParams {
            name: "straps_h".into(),
            spec: PatternSpec::Straps {
                layer: h_layer.clone(),
                axis: Axis::Horizontal,
                width_um: k.h_width_um,
                spacing_um: k.h_spacing_um,
                pitch_um: k.h_pitch_um,
                offset_um: k.h_offset_um,
            },
        },
    ];
    let strategies = patterns
        .iter()
        .map(|p| StrategyParams {
            name: p.name.clone(),
            pattern: p.name.clone(),
            nets: None,
            region_um: None,
            via_rules: Vec::new(),
            blockages_um: Vec::new(),
        })
        .collect();
    Ok((patterns, strategies))
}

fn connect_params(given: Vec<ConnectParam>) -> Vec<ConnectParams> {
    given
        .into_iter()
        .map(|c| ConnectParams {
            bottom: c.bottom,
            top: c.top,
        })
        .collect()
}

fn array_params(given: Vec<ViaArrayParam>) -> Vec<ViaArrayParams> {
    given
        .into_iter()
        .map(|v| ViaArrayParams {
            name: v.name,
            bottom: v.bottom,
            top: v.top,
            cut_size_um: v.cut_size_um,
            cut_pitch_um: v.cut_pitch_um,
            rows: v.rows,
            cols: v.cols,
            enclosure_bottom_um: v.enclosure_bottom_um,
            enclosure_top_um: v.enclosure_top_um,
        })
        .collect()
}

struct PdnPlanCmd;

impl Command<Ctx> for PdnPlanCmd {
    type Params = PdnPlanParams;
    type Output = PdnPlanOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pdn_plan",
            "Store the patterns and strategies of the power grid",
            CommandKind::Mutation,
            Stability::Experimental,
            &["pdn"],
            &[],
        )
        .with_description(
            "Stores the plan of the power grid: patterns (geometry only) and strategies (a pattern bound to supply nets, a region, via rules and blockages). `floorplan.pdn` builds it.\n\n\
            A `rails` pattern runs one rail per row and supply pin along the rows, as wide as the cells' rail pins, on `layer` (not given: the lowest routing layer of the cells' rail pins); `pin_layer` takes the position and width from the pins on another layer, for follow pins on a layer the cells have no pins on. A `straps` pattern has a layer, a direction, a width, the gap between the straps of one group, a pitch between groups and the offset from the region edge to the centre of the first strap. A `ring` pattern is one core ring: `layers` and `widths_um` each give the horizontal sides (bottom and top) and the vertical sides (left and right), and one band per net goes round the region (not given: the core), the first net of the strategy innermost, `offset_um` from the region edge to the inner edge of the first band and `spacing_um` between the bands of two nets; every value is required. One strategy builds the four sides and the vias of the corners, and each side runs to the outer edge of the crossing bands, so the corners close. A `macro_pins` pattern has no value: each supply pin shape of a placed macro on a routing layer, whose pin matches a net of the strategy, is made as special wiring of that net, so the straps of the net on the other layers meet it and get a via stack where they overlap, as the macro grid of the reference generator connects the pins of a block to the grid [@openroad-pdn]; build it after the straps. A `pad_straps` pattern has a layer and a width: it straps each core supply pad (the supply pads of the role core power or core ground of the I/O rules) from a shape of its pin on that layer, on the side that faces the core, to the far edge of the band of its net on that side. Build the ring strategy before the strategies of straps, so the straps run to the ring, and before the pad straps. No value of a ring or of pad straps has a default. A strategy names its nets (not given: every supply net), a region (not given: the core), the via rule of a layer pair (not given: the first generate rule of the library for the pair) and blockages.\n\n\
            `connects` lists the pairs of layers to connect. Not given, every crossing of two shapes of one net on different layers gets a stack of vias. Given, only the listed pairs do, and two parallel shapes of a listed pair that overlap get one via along the overlap. `via_arrays` gives vias by their numbers (cut size, cut pitch, rows, columns, enclosures) for a layer pair that has no generate rule that fits; such a via replaces the rule in every stack.\n\n\
            With no patterns and no strategies, the plan is the default plan of the `pdn` knobs: rails, vertical and horizontal straps on the layers of `pdn.layers` (note `FLP0035`). The knob defaults are the sky130 high-density plan of the open reference flow. A strategy of two nets or more whose straps or ring have a spacing of 0 is `FLP0151`. A plan that breaks a rule is `FLP0022`; changing the plan while strategies are built is `FLP0024`.",
        )
        .with_examples(const { &[
            Example::flow("Store the default plan", 
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }

[[step]]
path = "plan"
command = "floorplan.pdn_plan"
params = {}
"#),
        ]})
        .with_see_also(&["floorplan.supply_nets", "floorplan.pdn"])
        .with_diagnostics(&["FLP0022", "FLP0023", "FLP0024", "FLP0035", "FLP0151"])
        .with_undoable(true)
        .with_plain_strings(&[
            "patterns[].name",
            "patterns[].layer",
            "patterns[].layers.horizontal",
            "patterns[].layers.vertical",
            "patterns[].pin_layer",
            "connects[].bottom",
            "connects[].top",
            "via_arrays[].name",
            "via_arrays[].bottom",
            "via_arrays[].top",
            "strategies[].name",
            "strategies[].pattern",
            "strategies[].nets",
            "strategies[].via_rules[].bottom",
            "strategies[].via_rules[].top",
            "strategies[].via_rules[].rule",
        ])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PdnPlanParams) -> Result<PdnPlanOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let default_plan_used = p.patterns.is_empty() && p.strategies.is_empty();
        let connections = connect_params(p.connects);
        let arrays = array_params(p.via_arrays);
        let (patterns, strategies) = if default_plan_used {
            let k = PdnKnobs::from_values(&ctx.env.knobs)?;
            default_plan(&k)?
        } else {
            let patterns = p
                .patterns
                .into_iter()
                .map(pattern_params)
                .collect::<Result<Vec<_>, _>>()?;
            let strategies = p
                .strategies
                .into_iter()
                .map(|s| StrategyParams {
                    name: s.name,
                    pattern: s.pattern,
                    nets: s.nets,
                    region_um: s.region_um,
                    via_rules: s
                        .via_rules
                        .into_iter()
                        .map(|v| ViaRuleParams {
                            bottom: v.bottom,
                            top: v.top,
                            rule: v.rule,
                        })
                        .collect(),
                    blockages_um: s.blockages_um,
                })
                .collect();
            (patterns, strategies)
        };
        let data = plan(&snap, &patterns, &strategies, &connections, &arrays)?;
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(data.clone())) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.pdn_plan");
        if default_plan_used {
            let text: Vec<String> = patterns
                .iter()
                .map(|p| match &p.spec {
                    PatternSpec::Rails { layer, .. } => format!(
                        "{}: rails on {}",
                        p.name,
                        layer.as_deref().unwrap_or("the rail layer of the cells")
                    ),
                    PatternSpec::Straps {
                        layer,
                        axis,
                        width_um,
                        spacing_um,
                        pitch_um,
                        offset_um,
                    } => format!(
                        "{}: {} straps on {layer}, width {width_um} um, spacing {spacing_um} um, pitch {pitch_um} um, offset {offset_um} um",
                        p.name,
                        match axis {
                            Axis::Horizontal => "horizontal",
                            Axis::Vertical => "vertical",
                        }
                    ),
                    PatternSpec::Ring {
                        layer_h, layer_v, ..
                    } => format!("{}: on {layer_v} and {layer_h}", p.name),
                    PatternSpec::MacroPins => format!("{}: the supply pins of the macros", p.name),
                    PatternSpec::PadStraps { layer, .. } => {
                        format!("{}: on {layer}", p.name)
                    }
                })
                .collect();
            ctx.env.emit(Diagnostic::new(
                DEFAULT_PLAN,
                format!(
                    "the plan is the default plan of the `pdn` knobs: {}",
                    text.join("; ")
                ),
            ));
        }
        Ok(PdnPlanOut {
            patterns: data.patterns.iter().map(|p| p.name.clone()).collect(),
            strategies: data.strategies.iter().map(|s| s.name.clone()).collect(),
            default_plan: default_plan_used,
        })
    }
}

/// The parameters of `floorplan.pdn`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdnParams {
    /// The strategies to build; not given or empty is every strategy that is not built (with
    /// `replace`, every strategy of the plan).
    #[serde(default)]
    pub strategies: Vec<String>,
    /// Build the strategies again: a built one is removed first, in the same transaction, and
    /// the new shapes are made against the design without it. A failed step changes nothing.
    #[serde(default)]
    pub replace: bool,
}

/// What one strategy built.
#[derive(Debug, Serialize, JsonSchema)]
pub struct StrategyOut {
    /// The strategy.
    pub name: String,
    /// The special segments it added.
    pub segments: u32,
    /// The vias it added.
    pub vias: u32,
}

/// The output of `floorplan.pdn`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PdnOut {
    /// Per strategy built, in plan order.
    pub built: Vec<StrategyOut>,
    /// The special segments of all strategies: the rails included, not only the straps.
    pub straps: u32,
    /// The vias of all strategies.
    pub vias: u32,
    /// The via definitions added.
    pub via_defs: u32,
    /// The strategies that were built and are replaced, in plan order.
    pub replaced: Vec<String>,
}

struct PdnCmd;

impl Command<Ctx> for PdnCmd {
    type Params = PdnParams;
    type Output = PdnOut;

    /// Keeps the power intent: it adds special wiring and via definitions, no cell or net; with
    /// a record it checks the supply nets of the grid against it.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pdn",
            "Build the power grid",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Builds the strategies of the power grid plan as special wiring and commits once.\n\n\
            Rails run along every row at the position and width of the cells' rail pins (shape `FOLLOWPIN`); straps repeat every pitch inside the region in net order (shape `STRIPE`). Where a horizontal and a vertical shape of one net on different layers cross, a via is made between each pair of adjacent routing layers between them, centred in the overlap: a stacked via. Each via is the via array of the plan for its layer pair, or else comes from a generate via rule of the library with as many cuts as fit. A plan with `connects` connects only those pairs, and parallel shapes of such a pair that overlap get a via along the overlap. Shapes stop at routing blockages, at the blockages of the strategy and at the shapes of placed macros; a crossing with a blockage on a layer of its stack gets no via (note `FLP0037`), so does a crossing that overlaps too little for one cut (note `FLP0042`), and so does a crossing where a via array of the plan leaves a wire it lands on (note `FLP0055`). Straps run over the rails of their nets that cross the region edge. The segments and vias are `FIXED`. What each strategy built is recorded under its name, so `floorplan.pdn_remove` can remove it.\n\n\
            `strategies` names the strategies to build; empty builds every strategy that is not built. A strategy that is unknown or built is `FLP0025`. With `replace`, the strategies named (all of the plan when none) are built again: a built one is removed first, in the same transaction, so rerunning replaces the ring and the pad straps; a failed run changes nothing.\n\n\
            A ring band that leaves the die is `FLP0133`, one that a blockage or a macro shape cuts `FLP0134`, one that overlaps a shape of an I/O cell on its layer `FLP0147`. Pad straps need core supply pads (`FLP0135`), a pin shape of the pad on the net of its role, on the layer, that reaches the core side and is wide enough (`FLP0137`), a ring band of the net on the side of the pad (`FLP0138`) and a path free of blockages and macro shapes (`FLP0139`). A pad strap slides inside its pin shape, in steps of a quarter of its width from the middle, to the nearest place where it and its stack of vias to the band touch nothing of another net; a shape with no such place gets no strap (note `FLP0152`) and a pad with none is `FLP0145`. Any other shape a strategy builds that touches a special shape or the metal of a via of another net on its layer is `FLP0144` (a strap that runs to a ring band of another net on its own layer, say), and a via stack whose metal on a layer it uses touches one is `FLP0145`; both refuse the build.",
        )
        .with_examples(const { &[Example::flow("Build the default sky130 grid", 
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }

[[step]]
path = "plan"
command = "floorplan.pdn_plan"
params = {}

[[step]]
path = "pdn"
command = "floorplan.pdn"
params = {}
"#),
            Example::flow("Build the grid with a core ring on met4 and met5",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 8.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }

[[step]]
path = "plan"
command = "floorplan.pdn_plan"
params = { patterns = [{ name = "rails", kind = "rails", layer = "met1" }, { name = "core_ring", kind = "ring", layers = { horizontal = "met5", vertical = "met4" }, widths_um = { horizontal = 1.6, vertical = 1.6 }, spacing_um = 0.4, offset_um = 0.4 }], strategies = [{ name = "rails", pattern = "rails" }, { name = "core_ring", pattern = "core_ring" }] }

[[step]]
path = "pdn"
command = "floorplan.pdn"
params = {}

[[step]]
path = "again"
command = "floorplan.pdn"
params = { strategies = ["core_ring"], replace = true }
"#)]})
        .with_see_also(&["floorplan.pdn_plan", "floorplan.pdn_check", "floorplan.pdn_remove"])
        .with_diagnostics(&["FLP0025", "FLP0026", "FLP0027", "FLP0036", "FLP0037", "FLP0039", "FLP0153", "FLP0040", "FLP0042", "FLP0055", "FLP0133", "FLP0134", "FLP0135", "FLP0137", "FLP0138", "FLP0139", "FLP0144", "FLP0145", "FLP0147", "FLP0152", "FLP0155", "FLP0156", "FLP0157", "FLP0158"])
        .with_phases(&["plan", "straps", "vias", "commit"])
        .with_undoable(true)
        .with_plain_strings(&["strategies"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[Fact::Parasitics, Fact::GlobalRouted])
    }

    fn run(&self, ctx: &mut Ctx, p: PdnParams) -> Result<PdnOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        for n in super::intent::grid_notes(&snap.design) {
            ctx.env.emit(n);
        }
        super::intent::grid(&snap.design)?;
        let plan = build_replace(&snap, &p.strategies, p.replace, &ctx.env.live)?;
        let commit = ctx.env.live.phase("commit");
        let mut t = ctx.db.begin();
        let applied = (|| {
            if let Some(r) = &plan.removed {
                for &v in &r.vias {
                    t.delete_via(v)?;
                }
                for &s in &r.segs {
                    t.delete_seg(s)?;
                }
                for &d in &r.defs {
                    t.delete_via_def(d)?;
                }
            }
            let mut ids = Vec::with_capacity(plan.new_defs.len());
            for d in &plan.new_defs {
                ids.push(t.add_via_def(
                    &d.name,
                    d.bottom,
                    d.cut,
                    d.top,
                    d.rects.clone(),
                    d.params.as_ref(),
                )?);
            }
            for s in &plan.segs {
                t.add_seg(*s)?;
            }
            for v in &plan.vias {
                let def = match v.def {
                    DefRef::Existing(id) => id,
                    DefRef::New(i) => ids[i],
                };
                t.add_via(Via {
                    net: v.net,
                    via: ViaRef::Design(def),
                    at: v.at,
                    orient: sc_core::geom::Orient::N,
                    kind: RouteKind::Special,
                    status: RouteStatus::Fixed,
                    shape: v.shape,
                })?;
            }
            t.set_extension(Arc::new(plan.data.clone()))?;
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.pdn");
        drop(commit);
        let replaced = plan
            .removed
            .as_ref()
            .map(|r| r.removed.clone())
            .unwrap_or_default();
        for n in plan.notes {
            ctx.env.emit(n);
        }
        let mut segs = 0u32;
        let mut vias = 0u32;
        for (_, s, v) in &plan.counts {
            segs += s;
            vias += v;
        }
        ctx.env
            .events
            .metric(None, "floorplan.pdn.segments", f64::from(segs));
        ctx.env
            .events
            .metric(None, "floorplan.pdn.vias", f64::from(vias));
        Ok(PdnOut {
            straps: segs,
            vias,
            built: plan
                .counts
                .into_iter()
                .map(|(name, segments, vias)| StrategyOut {
                    name,
                    segments,
                    vias,
                })
                .collect(),
            via_defs: u32::try_from(plan.new_defs.len()).unwrap_or(u32::MAX),
            replaced,
        })
    }
}

/// What `floorplan.pdn_check` requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequireParam {
    /// Every finding is an error.
    Clean,
    /// One note with the counts; the step succeeds.
    Report,
}

/// The parameters of `floorplan.pdn_check`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdnCheckParams {
    /// Whether findings fail the step (`clean`) or are only reported (`report`). There is no
    /// default.
    pub require: RequireParam,
}

/// The output of `floorplan.pdn_check`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PdnCheckOut {
    /// PG pins with a shape on a routing layer, checked.
    pub pins: u64,
    /// Of them, those that do not reach the grid.
    pub unreached_pins: u64,
    /// Crossings checked.
    pub crossings: u64,
    /// Of them, those without a via.
    pub missing_vias: u64,
    /// Crossings a blockage covers, not checked.
    pub blocked_crossings: u64,
    /// Crossings without a via because the build left the stack out at a pin of a macro of
    /// another net (note `FLP0153`), as the strategies record them.
    pub left_out_stacks: u64,
    /// Floating shapes, all nets.
    pub floating_shapes: u64,
    /// Vias of the supply nets, checked.
    pub vias: u64,
    /// Of them, those that connect nothing on one of their layers.
    pub unconnected_vias: u64,
    /// The first floating shapes as `net layer (x, y)`.
    pub floating: Vec<String>,
    /// The first crossings without a via as `net (x, y) layer-layer`.
    pub missing: Vec<String>,
    /// The first unconnected vias as `net layer (x, y)`.
    pub unconnected: Vec<String>,
    /// Core supply pads on a supply net of the grid, checked.
    pub pads: u64,
    /// Of them, those whose pin touches no shape of the core grid.
    pub unreached_pads: u64,
    /// The first unreached pads as `pad (net)`.
    pub unreached_pad_list: Vec<String>,
    /// Straps from the ring to pads, checked.
    pub pad_straps: u64,
    /// Of them, those that touch no pad pin of their net.
    pub open_straps: u64,
    /// The first of them as `net layer (x, y)`.
    pub open_strap_list: Vec<String>,
    /// Of the straps, those not in one piece with a band of the ring of their net.
    pub loose_straps: u64,
    /// The first of them as `net layer (x, y)`.
    pub loose_strap_list: Vec<String>,
    /// Core rings (one net and one region), checked.
    pub rings: u64,
    /// The rings with a side missing or cut, with what is missing.
    pub open_rings: Vec<String>,
    /// The rings whose bands are not one piece, with the corner.
    pub ring_pieces: Vec<String>,
    /// Pairs of special shapes or via metal of different nets that overlap or touch on a layer.
    pub shorts: u64,
    /// The first pairs as `net and net, layer (x, y)`.
    pub short_list: Vec<String>,
    /// The core supply roles whose net is no supply net of the polarity of the role.
    pub polarity: Vec<String>,
}

struct PdnCheckCmd;

#[allow(clippy::cast_precision_loss, reason = "counts as metrics")]
fn f(n: u64) -> f64 {
    n as f64
}

impl Command<Ctx> for PdnCheckCmd {
    type Params = PdnCheckParams;
    type Output = PdnCheckOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pdn_check",
            "Check the connectivity of the power grid",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Checks the special wiring of the supply nets.\n\n\
            A PG pin of a placed instance with a shape on a routing layer must touch a shape of its supply net on that layer (`FLP0028`); pins without such a shape (well and substrate pins) are not checked. A horizontal and a vertical shape of one net on different layers that overlap must have a via of the net inside the overlap between each pair of adjacent routing layers between them, unless a blockage or a macro shape covers a layer of the stack (`FLP0029`). The wires of each net must be one piece: wires that touch on a layer and vias whose metal touches them join, and every piece but the largest is floating (`FLP0030`). Every special via must touch a wire or another via of the net on both its layers and reach a wire (`FLP0053`). With a core ring and I/O rules: the net of the role core power must be a power net and that of core ground a ground net (`FLP0143`), each core ring (one net and one region) must have four sides, each one band over the whole ring (`FLP0142`), and be one piece over its own bands and the vias at their overlaps (`FLP0149`), each pad strap must touch a pin shape of a core supply pad of its net (`FLP0141`) and be in one piece with a ring band of its net (`FLP0148`), and the pin of each core supply pad must touch a shape in the largest piece of its net, the core grid (`FLP0140`). The nets of the I/O ring (`io_ring_nets` that are no supply net of the grid) are not counted: their rails are the pad cells themselves, checked by `floorplan.pin_check`. A plan with `connects` requires vias only at the crossings of those pairs. The special shapes and the metal of the special vias that overlap or touch, on a layer, a special shape, a pin or an obstruction of another net, of unconnected power or ground pins or of a cell obstruction are a short (`FLP0146`), found by the short rule of the design rule engine over the shapes in the design. The pins of pad cells are left out of the PG pin check when the design has I/O rules, because `floorplan.pin_check` and the pad check cover them. The design rules of the shapes are the work of `route.check`.\n\n\
            `require` is `clean` or `report`. With `clean`, each kind of finding is one error with its count and the first ones. With `report`, one note `FLP0038` gives the counts, one note `FLP0054` lists the first floating shapes, crossings without a via and unconnected vias, and the step succeeds. The output has the same counts and lists. It changes nothing.",
        )
        .with_examples(const { &[Example::flow("Check the default sky130 grid", 
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }

[[step]]
path = "plan"
command = "floorplan.pdn_plan"
params = {}

[[step]]
path = "pdn"
command = "floorplan.pdn"
params = {}

[[step]]
path = "check"
command = "floorplan.pdn_check"
params = { require = "report" }
"#)]})
        .with_see_also(&["floorplan.pdn"])
        .with_diagnostics(&["FLP0023", "FLP0028", "FLP0029", "FLP0030", "FLP0038", "FLP0053", "FLP0054", "FLP0140", "FLP0141", "FLP0142", "FLP0143", "FLP0146", "FLP0148", "FLP0149"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: PdnCheckParams) -> Result<PdnCheckOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let rep = check_with(&snap, &ctx.env.job)?;
        for n in &rep.notes {
            ctx.env.emit(n.clone());
        }
        let floating: u64 = rep.floating.values().sum();
        let mut metric = |name: &str, v: f64| ctx.env.events.metric(None, name, v);
        metric("floorplan.pdn_check.unreached_pins", f(rep.unreached));
        metric("floorplan.pdn_check.missing_vias", f(rep.missing));
        metric("floorplan.pdn_check.floating_shapes", f(floating));
        metric(
            "floorplan.pdn_check.unconnected_vias",
            f(rep.unconnected_vias),
        );
        match p.require {
            RequireParam::Clean => {
                for e in rep.errors() {
                    ctx.env.emit(e);
                }
            }
            RequireParam::Report => {
                if !rep.clean() {
                    ctx.env.emit(Diagnostic::new(
                        CHECK_REPORT,
                        format!(
                            "power grid: {} of {} pins do not reach it, {} of {} crossings have no via, {floating} shapes are floating, {} of {} core supply pads do not reach it, {} of {} pad straps touch no pin, {} are off the ring, {} of {} core rings have a side missing, {} are in pieces, {} shorts, {} supply roles have the wrong polarity",
                            rep.unreached,
                            rep.pins,
                            rep.missing,
                            rep.crossings,
                            rep.unreached_pads,
                            rep.pads,
                            rep.open_straps,
                            rep.pad_straps,
                            rep.loose_straps,
                            rep.open_ring_list.len(),
                            rep.rings,
                            rep.ring_pieces_list.len(),
                            rep.shorts,
                            rep.polarity_list.len()
                        ),
                    ));
                }
                if let Some(d) = rep.listing() {
                    ctx.env.emit(d);
                }
            }
        }
        Ok(PdnCheckOut {
            pins: rep.pins,
            unreached_pins: rep.unreached,
            crossings: rep.crossings,
            missing_vias: rep.missing,
            blocked_crossings: rep.blocked,
            left_out_stacks: rep.left_out,
            floating_shapes: floating,
            vias: rep.vias,
            unconnected_vias: rep.unconnected_vias,
            floating: rep.floating_list,
            missing: rep.missing_list,
            unconnected: rep.unconnected_via_list,
            pads: rep.pads,
            unreached_pads: rep.unreached_pads,
            unreached_pad_list: rep.unreached_pad_list,
            pad_straps: rep.pad_straps,
            open_straps: rep.open_straps,
            open_strap_list: rep.open_strap_list,
            loose_straps: rep.loose_straps,
            loose_strap_list: rep.loose_strap_list,
            rings: rep.rings,
            open_rings: rep.open_ring_list,
            ring_pieces: rep.ring_pieces_list,
            shorts: rep.shorts,
            short_list: rep.short_list,
            polarity: rep.polarity_list,
        })
    }
}

/// The use of shapes to remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShapeUseParam {
    /// The rails.
    Followpin,
    /// The straps.
    Stripe,
    /// The sides of the core ring.
    Ring,
    /// The straps from the ring to the core supply pads.
    IoWire,
}

/// The parameters of `floorplan.pdn_remove`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PdnRemoveParams {
    /// The strategies (tags) to remove.
    #[serde(default)]
    pub strategies: Vec<String>,
    /// Remove the built strategies of this use instead.
    #[serde(default, rename = "use")]
    pub use_: Option<ShapeUseParam>,
}

/// The output of `floorplan.pdn_remove`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PdnRemoveOut {
    /// The strategies removed, in plan order.
    pub removed: Vec<String>,
    /// The segments deleted.
    pub segments: u64,
    /// The vias deleted.
    pub vias: u64,
    /// The via definitions deleted.
    pub via_defs: u64,
}

struct PdnRemoveCmd;

impl Command<Ctx> for PdnRemoveCmd {
    type Params = PdnRemoveParams;
    type Output = PdnRemoveOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.pdn_remove",
            "Remove the shapes of power grid strategies",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Removes the special wiring that strategies of the power grid built, by tag (`strategies`) or by use (`use`: `followpin`, `stripe`, `ring` or `io_wire`); with neither, every built strategy. The vias of other strategies that land on the removed shapes go too, and via definitions that no via uses afterwards. The strategies stay in the plan, so `floorplan.pdn` can build them again.\n\n\
            A strategy that is unknown or not built, or a selection that matches no built strategy, is `FLP0025`. Recorded shapes that are no longer in the design give the note `FLP0031`. Giving both `strategies` and `use` is `FLP0041`.",
        )
        .with_examples(const { &[Example::flow("Remove the straps", 
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "supply"
command = "floorplan.supply_nets"
params = { nets = [{ name = "VPWR", use = "power", pins = ["VPWR", "VPB"] }, { name = "VGND", use = "ground", pins = ["VGND", "VNB"] }] }

[[step]]
path = "plan"
command = "floorplan.pdn_plan"
params = {}

[[step]]
path = "pdn"
command = "floorplan.pdn"
params = {}

[[step]]
path = "remove"
command = "floorplan.pdn_remove"
params = { use = "stripe" }
"#)]})
        .with_see_also(&["floorplan.pdn"])
        .with_diagnostics(&["FLP0025", "FLP0031", "FLP0039", "FLP0041"])
        .with_undoable(true)
        .with_plain_strings(&["strategies"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan], &[], &[Fact::Parasitics, Fact::GlobalRouted])
    }

    fn run(&self, ctx: &mut Ctx, p: PdnRemoveParams) -> Result<PdnRemoveOut, Diagnostic> {
        if !p.strategies.is_empty() && p.use_.is_some() {
            return Err(Diagnostic::new(
                sc_floorplan::codes::REMOVE_PARAMS,
                "give `strategies` or `use`, not both",
            ));
        }
        let snap = ctx.db.snapshot();
        let by_use = p.use_.map(|u| match u {
            ShapeUseParam::Followpin => ShapeUse::FollowPin,
            ShapeUseParam::Stripe => ShapeUse::Stripe,
            ShapeUseParam::Ring => ShapeUse::Ring,
            ShapeUseParam::IoWire => ShapeUse::IoWire,
        });
        let plan = remove(&snap, &p.strategies, by_use)?;
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &v in &plan.vias {
                t.delete_via(v)?;
            }
            for &s in &plan.segs {
                t.delete_seg(s)?;
            }
            for &d in &plan.defs {
                t.delete_via_def(d)?;
            }
            t.set_extension(Arc::new(plan.data.clone()))?;
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("floorplan.pdn_remove");
        if let Some(n) = plan.note {
            ctx.env.emit(n);
        }
        Ok(PdnRemoveOut {
            removed: plan.removed,
            segments: plan.segs.len() as u64,
            vias: plan.vias.len() as u64,
            via_defs: plan.defs.len() as u64,
        })
    }
}
