//! The commands `design.find` (select objects by kind and name) and `design.object` (describe one
//! object with the parts asked for). Each wraps the functions of this module and gives its answer
//! as data, so the command line, the viewer server (`POST /v1/{cid}/cmd/{name}`) and a script read
//! the same numbers.
//!
//! Both read the name index of the view (`Env::provided` (by type), built once per view); a session keeps
//! the indexes of the last snapshot it read ([`super::session`]). The commands that start from a
//! net use the net index the same way. The bounds are those of the server when it sets
//! `Env::query_limits`, else the defaults of [`Limits`]. A request above a bound is refused
//! (`APP1415`), never clamped, a walk above its work budget is `APP1417`, an index that cannot be
//! built is `APP1419`, and an object that does not exist is `APP1416`.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Serving, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::markers::{MarkerFindRequest, MarkerOwner, MarkerSource};
use super::model::{self, ref_text};
use super::{
    Connection, Endpoint, Entry, Error, ErrorKind, FindError, FindQuery, Kind, LazyNetIndex,
    Limits, Mode, NetIndex, ObjectIndex, Page, PinPoint, find, hierarchy, instance_connections,
    net_points, net_shapes, session,
};
use sc_cmd_base::codes::{INSPECT_AMBIGUOUS, INSPECT_INVALID, INSPECT_NOT_FOUND};

use crate::codes::{INSPECT_BUDGET, INSPECT_INDEX};

/// Rows in a page when `limit` is not given.
pub(super) const DEFAULT_PAGE: u32 = 100;
/// Other pins listed per net of an instance when `nearest` is not given.
const DEFAULT_NEAREST: usize = 32;

pub(crate) fn add_all(
    reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>,
    markers: Option<Arc<dyn MarkerSource>>,
) {
    reg.add(Box::new(FindCmd {
        markers: markers.clone(),
    }));
    reg.add(Box::new(ObjectCmd { markers }));
}

/// The kinds of object that can be inspected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KindParam {
    /// A module.
    Module,
    /// An instance of a cell or a module.
    Instance,
    /// A net of a module.
    Net,
    /// A pin of an instance.
    Pin,
    /// A port of a module.
    Port,
    /// A node of a clock tree of the record: asked for by `ctree:<tree>/<node>`, listed with
    /// `under`.
    CtreeNode,
    /// A marker of a rule check: asked for by `marker:<scope>/<n>`, listed with `under`
    /// (`drc:<scope>`) and the marker filters.
    Marker,
    /// A node of the recorded hierarchy (the instance tree that `design.flatten` records): asked for by
    /// `hier:<node>`, listed in tree order or by a name pattern with the ancestors of the matches.
    HierNode,
}

impl From<KindParam> for Kind {
    fn from(k: KindParam) -> Kind {
        match k {
            KindParam::Module => Kind::Module,
            KindParam::Instance => Kind::Instance,
            KindParam::Net => Kind::Net,
            KindParam::Pin => Kind::Pin,
            KindParam::Port => Kind::Port,
            KindParam::CtreeNode => Kind::CtreeNode,
            KindParam::Marker => Kind::Marker,
            KindParam::HierNode => Kind::HierNode,
        }
    }
}

fn diag(e: &Error) -> Diagnostic {
    let code = match e.kind {
        ErrorKind::InvalidParams => INSPECT_INVALID,
        ErrorKind::NotFound => INSPECT_NOT_FOUND,
        ErrorKind::Ambiguous => INSPECT_AMBIGUOUS,
        ErrorKind::Index => INSPECT_INDEX,
    };
    Diagnostic::new(code, e.message.clone())
}

/// The bounds of a request: those of the server, or the defaults.
fn limits(ctx: &Ctx) -> Limits {
    ctx.env
        .query_limits
        .map_or_else(Limits::default, |q| Limits {
            max_page: q.max_page,
            max_text: q.max_text,
            max_nearest: q.max_nearest,
            max_shapes: q.max_shapes,
        })
}

fn page_size(limit: Option<u32>) -> usize {
    usize::try_from(limit.unwrap_or(DEFAULT_PAGE)).unwrap_or(usize::MAX)
}

/// Runs `f` with the net index of the view; a session has the net index of its last snapshot.
/// The shared build runs on the rayon pool and is never waited on from a pool thread: a served
/// command runs on a thread of its own (the blocking pool).
fn with_index<R>(ctx: &Ctx, d: &sc_db::Design, f: impl FnOnce(&NetIndex) -> R) -> R {
    let lazy = ctx.env.provided.get::<LazyNetIndex>();
    match lazy {
        Some(l) => f(l.get(d)),
        None => f(&session::nets(&ctx.db, &ctx.db.snapshot())),
    }
}

/// The name index a command reads: the one of the view, built once by the first query, or the
/// one a session keeps for its snapshot (a session runs its commands on a pool thread, where
/// waiting for a shared build is not allowed).
enum Names {
    Shared(std::sync::Arc<ObjectIndex>),
    Local(std::sync::Arc<Result<super::Built, Error>>),
}

impl Names {
    fn of(ctx: &Ctx, snap: &sc_db::Snapshot) -> Names {
        match ctx.env.provided.get::<ObjectIndex>() {
            Some(l) => Names::Shared(l),
            None => Names::Local(session::names(&ctx.db, snap)),
        }
    }

    fn built(&self, d: &sc_db::Design) -> Result<&super::Built, Error> {
        match self {
            Names::Shared(l) => l.get(d),
            Names::Local(b) => b.as_ref().as_ref().map_err(Clone::clone),
        }
    }
}

/// A page of rows and the cursor of the next, if there is more.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PageOut<T> {
    /// The rows, in creation order of the objects.
    pub items: Vec<T>,
    /// The cursor to pass as `after` for the next page; `null` after the last.
    pub next: Option<u64>,
}

fn page_out<T, U>(p: &Page<T>, f: impl Fn(&T) -> U) -> PageOut<U> {
    PageOut {
        items: p.items.iter().map(f).collect(),
        next: p.next,
    }
}

/// A row of a hierarchy or search page.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct EntryOut {
    /// `module`, `instance` or `net`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The full name.
    pub name: String,
    /// The typed reference.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The module that contains it, for instances and nets.
    pub module: Option<String>,
    /// True for an instance of a module and for a module with instances.
    pub has_children: bool,
    /// For a clock tree node: its fields.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldOut>,
}

/// A row of a page of children: an instance has the full name, the path of its parent (`prefix`,
/// with the closing `/`) and its local name.
fn entry_out(e: &Entry, prefix: &str) -> EntryOut {
    let name = if e.kind == Kind::Instance {
        format!("{prefix}{}", e.name)
    } else {
        e.name.clone()
    };
    EntryOut {
        kind: e.kind.name().to_owned(),
        id: e.id,
        reference: ref_text(e.kind, &name),
        name,
        module: e.module.clone(),
        has_children: e.has_children,
        fields: Vec::new(),
    }
}

/// The owner of a pin or port: its instance or its module.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct OwnerOut {
    /// `instance` or `module`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
}

/// A pin or port, as in a list of points.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct PinRef {
    /// `pin` or `port`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The pin or port name.
    pub name: String,
    /// The bit of a vector port or bus pin, if it has one.
    pub bit: Option<i32>,
}

/// An endpoint with its place and direction.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct PointOut {
    /// The pin or port.
    pub pin: PinRef,
    /// Its instance or module.
    pub owner: OwnerOut,
    /// The x of the place in DBU; `null` without one.
    pub x: Option<i32>,
    /// The y of the place in DBU; `null` without one.
    pub y: Option<i32>,
    /// Why there is no place (`unplaced`, `no_shapes`, `module_instance`, `no_master_pin`,
    /// `no_library`, `no_io_pin`, `out_of_range`); `null` with one.
    pub no_point: Option<String>,
    /// `driver` (an output pin, an input port), `load` (an input pin, an output port) or `bidir`
    /// (both ways, or not known).
    pub dir: String,
    /// `[x0, y0, x1, y1]` in DBU: the box of the instance of a pin, when it is placed and has a
    /// library master.
    pub rect: Option<[i32; 4]>,
}

fn owner(e: &Endpoint) -> OwnerOut {
    OwnerOut {
        kind: e.owner_kind.name().to_owned(),
        id: e.owner_id,
        name: e.owner_name.clone(),
    }
}

fn point_out(p: &PinPoint) -> PointOut {
    let e = &p.endpoint;
    PointOut {
        pin: PinRef {
            kind: e.kind.name().to_owned(),
            id: e.id,
            name: e.name.clone(),
            bit: e.bit,
        },
        owner: owner(e),
        x: p.point.map(|q| q[0]),
        y: p.point.map(|q| q[1]),
        no_point: p.no_point.map(str::to_owned),
        dir: p.dir.name().to_owned(),
        rect: e.rect,
    }
}

/// The net of a pin.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct NetRef {
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
}

/// What one pin of an instance is connected to.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ConnectionOut {
    /// The pin of the instance.
    pub pin: PointOut,
    /// The net, if the pin is connected.
    pub net: Option<NetRef>,
    /// The other endpoints of the net, nearest first (Manhattan distance from the first pin of the
    /// instance on this net that has a place, among the pins of the page; then creation order); at
    /// most `nearest` of them.
    pub others: Vec<PointOut>,
    /// How many other endpoints the net has.
    pub others_total: u64,
    /// True when `others` is shorter than `others_total`.
    pub cut: bool,
    /// `[x0, y0, x1, y1]` of every endpoint of the net that has a place (the pin included).
    pub bbox: Option<[i32; 4]>,
}

fn connection_out(c: &Connection) -> ConnectionOut {
    ConnectionOut {
        pin: point_out(&c.pin),
        net: c.net.as_ref().map(|(id, name)| NetRef {
            id: *id,
            name: name.clone(),
        }),
        others: c.others.iter().map(point_out).collect(),
        others_total: c.others_total,
        cut: c.cut,
        bbox: c.bbox,
    }
}

/// Examples start from a netlist and a library.
macro_rules! example {
    ($title:literal, $id:literal, $params:literal) => {
        Example::flow(
            $title,
            concat!(
                "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\n",
                "params = { corner = \"tt\", sclib = [\"out/help/hd.sclib\"] }\n\n",
                "[[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\n",
                "params = { files = [\"crates/sc-io/testdata/verilog/sky130_flat.v\"] }\n\n",
                "[[step]]\npath = \"query\"\ncommand = \"",
                $id,
                "\"\nparams = ",
                $params,
                "\n"
            ),
        )
    };
}

/// Examples that start from a placed netlist with its clock tree adopted.
macro_rules! ctree_example {
    ($title:literal, $id:literal, $params:literal) => {
        Example::flow(
            $title,
            concat!(
                "[knobs.diag.policy]\nTIM0304 = \"allow\"\nTIM0509 = \"allow\"\n\n",
                "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\n",
                "params = { corner = \"tt\", sclib = [\"out/help/hd.sclib\"] }\n\n",
                "[[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\n",
                "params = { files = [\"crates/sc-app/help/data/clock_tree.v\"] }\n\n",
                "[[step]]\npath = \"constraints\"\ncommand = \"io.read_sdc\"\n",
                "params = { files = [\"crates/sc-app/help/data/clock_tree.sdc\"] }\n\n",
                "[[step]]\npath = \"floorplan\"\ncommand = \"floorplan.init\"\n",
                "params = { utilisation = 0.3, aspect_ratio = 1.0, core_margin_um = 2.0, site = \"unithd\", io_layers_horizontal = [\"met3\"], io_layers_vertical = [\"met2\"] }\n\n",
                "[[step]]\npath = \"global\"\ncommand = \"place.global\"\nparams = { init = \"center\" }\n\n",
                "[[step]]\npath = \"legalize\"\ncommand = \"place.legalize\"\nparams = { scope = \"all\" }\n\n",
                "[[step]]\npath = \"adopt\"\ncommand = \"cts.adopt\"\nparams = {}\n\n",
                "[[step]]\npath = \"query\"\ncommand = \"",
                $id,
                "\"\nparams = ",
                $params,
                "\n"
            ),
        )
    };
}

/// The meta of a servable design query: no knobs, no file, no fact beyond the netlist.
fn meta(id: &'static str, summary: &'static str, description: &'static str) -> CommandMeta {
    CommandMeta::new(
        id,
        summary,
        CommandKind::Query,
        Stability::Experimental,
        &[],
        &[],
    )
    .with_description(description)
    .with_serving(Serving::Yes)
    .with_facts(&[Fact::Netlist], &[], &[])
}

/// A list that may be given as one value: `"net"` is `["net"]`.
fn one_or_many<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either<T> {
        One(T),
        Many(Vec<T>),
    }
    Ok(match Either::<T>::deserialize(d)? {
        Either::One(x) => vec![x],
        Either::Many(v) => v,
    })
}

/// Work a request may do when the environment sets no bound: keys and transitions visited.
const DEFAULT_WORK: u64 = 1_000_000_000;

// design.find

/// How `name` of `design.find` is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchParam {
    /// An SDC pattern with `*` and `?`.
    #[default]
    Glob,
    /// One name, the characters read as they are.
    Exact,
    /// The characters in order, anywhere in the name, the best matches first.
    Fuzzy,
}

impl From<MatchParam> for Mode {
    fn from(m: MatchParam) -> Mode {
        match m {
            MatchParam::Glob => Mode::Glob,
            MatchParam::Exact => Mode::Exact,
            MatchParam::Fuzzy => Mode::Fuzzy,
        }
    }
}

/// The parameters of `design.find`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct FindParams {
    /// The scope of the kinds that live in a record and not in the name index: `ctree:<tree>` for
    /// `ctree_node`, which lists the nodes of that tree in record order (parent before child). One
    /// scope, so that a later scope (a module) is one more kind of reference, not a second parameter.
    #[serde(default)]
    pub under: Option<String>,
    /// Fields of the kind to add to each item, by name from the field reference: a page of a table
    /// asks for its columns in the same request. One name or a list.
    #[serde(default, deserialize_with = "one_or_many")]
    pub fields: Vec<String>,
    /// The kinds to look in, one or a list; all without it.
    #[serde(default, deserialize_with = "one_or_many")]
    pub kind: Vec<KindParam>,
    /// The pattern of the full name: SDC `*` and `?`, `\` escapes. A plain text matches only that
    /// name (one lookup), `*text*` finds names that contain it (a walk of the name index under
    /// the work budget). All names without it.
    #[serde(default)]
    pub name: Option<String>,
    /// How `name` is read: `glob` (the default), `exact`, or `fuzzy`: the characters of `name` in
    /// order anywhere in the full name, ignoring case unless `name` has an upper-case letter.
    /// A fuzzy answer is the best `limit` matches by score, then name, each with its `score` and
    /// the `positions` of the matched characters; it has no cursor and no `count`, and `cut` says
    /// that the work budget stopped a walk, so a better match may be missing.
    #[serde(default, rename = "match")]
    pub match_mode: MatchParam,
    /// The cursor of the previous page: the `next` of its answer, the reference of its last item.
    /// Not with `fuzzy`.
    #[serde(default)]
    pub after: Option<String>,
    /// The most items in the page; 100 without it.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Count the matches instead of listing them.
    #[serde(default)]
    pub count: bool,
    /// The most keys and transitions of the name index the request may visit; the bound of the
    /// server, or 1000000000, without it. The budget is shared out evenly to the key ranges of the
    /// request (one per 16384 names of the kinds asked, 135 on a design of 2.2 million names), so a
    /// value below about 30000 per range, 4 million for that design, may refuse a walk that one range
    /// would answer; the default is far above.
    #[serde(default)]
    pub work: Option<u64>,
    /// `marker` only: the rule kinds, one or a list, by short name (`metal_spacing`, as
    /// `route.check` gives it).
    #[serde(default, deserialize_with = "one_or_many")]
    pub rule: Vec<String>,
    /// `marker` only: the layer, by name.
    #[serde(default)]
    pub layer: Option<String>,
    /// `marker` only: a net or an instance (`net:` or `inst:` and the name); the markers it owns.
    #[serde(default)]
    pub owner: Option<String>,
    /// `marker` only: a box `[x0, y0, x1, y1]` in DBU; the markers that touch it.
    #[serde(default)]
    pub within: Option<[i32; 4]>,
}

/// The output of `design.find`.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct FindOutput {
    /// The objects, by kind (module, instance, net, pin, port) and then by full name in byte
    /// order (with `fuzzy`: best match first); none with `count`.
    pub items: Vec<ItemOut>,
    /// The cursor to pass as `after` for the next page; `null` after the last.
    pub next: Option<String>,
    /// The number of matches, with `count`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// With `fuzzy`: the work budget stopped the walk, so a better match may be missing.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// One object found.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ItemOut {
    /// `module`, `instance`, `net`, `pin` or `port`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The name.
    pub name: String,
    /// The typed reference: `inst:`, `net:`, `pin:`, `port:` or `module:` and the name.
    #[serde(rename = "ref")]
    pub reference: String,
    /// The module that holds an instance, a net or a port, or the instance of a pin.
    pub module: Option<String>,
    /// With `fuzzy`: the score of the match, higher is better.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<u32>,
    /// With `fuzzy`: the indices, in characters (Unicode scalar values), of the characters of
    /// `name` that matched, ascending.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub positions: Vec<u32>,
    /// `hier_node` with `fuzzy`: the indices, in characters, of the characters of `module` that
    /// matched, ascending.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub module_positions: Vec<u32>,
    /// The fields asked for with `fields`, as in `design.object`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldOut>,
    /// A marker with `owners` in `fields`: its owners, each with its kind, reference and name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owners: Option<Vec<MarkerOwnerOut>>,
}

/// A field name of the request must belong to a kind asked for (any kind without `kind`).
fn check_fields(kinds: &[Kind], fields: &[String]) -> Result<(), Diagnostic> {
    if fields.len() > MAX_FIELDS {
        return Err(Diagnostic::new(
            INSPECT_INVALID,
            format!(
                "`fields` lists {} fields, at most {MAX_FIELDS}",
                fields.len()
            ),
        ));
    }
    for name in fields {
        // Without `kind` the kinds of the name index are asked; a node kind is asked for by name.
        let asked: &[Kind] = if kinds.is_empty() {
            &model::KINDS
        } else {
            kinds
        };
        let known = asked.iter().any(|k| model::has_field(*k, name));
        if !known {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                format!("no kind asked for has a field `{name}` (see the design field reference)"),
            ));
        }
    }
    Ok(())
}

/// The most fields one request may ask for.
const MAX_FIELDS: usize = 32;

/// The fields `wanted` of a found object, in the order of the field table.
fn item_fields(
    d: &sc_db::Design,
    f: &super::Found,
    wanted: &[String],
    limits: &Limits,
) -> Vec<FieldOut> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let all: Vec<(&'static str, String)> = if f.kind == Kind::CtreeNode {
        node_fields(d, &f.name, wanted).unwrap_or_default()
    } else {
        super::properties(d, f.kind, f.id, limits)
            .map(|p| p.fields)
            .unwrap_or_default()
    };
    all.into_iter()
        .filter(|(k, _)| wanted.iter().any(|w| w == k))
        .map(|(k, v)| FieldOut {
            name: k.to_owned(),
            value: v,
        })
        .collect()
}

/// The fields of the node with the name `tree/node`.
fn node_fields(
    d: &sc_db::Design,
    name: &str,
    wanted: &[String],
) -> Result<Vec<(&'static str, String)>, Error> {
    let (tree, node) = super::ctree::parse(name)?;
    let t = super::ctree::tree_of(super::ctree::record(d)?, tree)?;
    let node = node.unwrap_or(0);
    super::ctree::check(t, tree, node)?;
    Ok(super::ctree::fields(d, t, tree, node, &|k| {
        wanted.iter().any(|w| w == k)
    }))
}

/// `design.find` of kind `marker`: one kind, no name pattern, a page of the check of `under`.
fn find_markers(
    markers: Option<&dyn MarkerSource>,
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    p: &FindParams,
    limits: &Limits,
    budget: u64,
) -> Result<FindOutput, Diagnostic> {
    if p.name.is_some() || p.match_mode != MatchParam::Glob {
        return Err(Diagnostic::new(
            INSPECT_INVALID,
            "`marker` has no name pattern: filter by `rule`, `layer`, `owner` and `within`",
        ));
    }
    let Some(markers) = markers else {
        return Err(Diagnostic::new(
            INSPECT_INVALID,
            "no marker source is registered",
        ));
    };
    let d = &snap.design;
    let names = Names::of(ctx, snap);
    let built = names.built(d).map_err(|e| diag(&e))?;
    let size = super::page_limit(page_size(p.limit), limits).map_err(|e| diag(&e))?;
    let want_owners = p.fields.iter().any(|f| f == "owners");
    let filter = super::markers::MarkerFilter {
        rule: &p.rule,
        layer: p.layer.as_deref(),
        owner: p.owner.as_deref(),
        within: p.within,
    };
    let req = MarkerFindRequest {
        under: p.under.as_deref(),
        after: p.after.as_deref(),
        limit: size,
        count_only: p.count,
        budget,
        filter: &filter,
        fields: &p.fields,
        want_owners,
    };
    let page = markers.find(ctx, d, built, &req)?;
    Ok(FindOutput {
        items: page
            .items
            .into_iter()
            .map(|item| ItemOut {
                kind: Kind::Marker.name().to_owned(),
                id: item.id,
                reference: ref_text(Kind::Marker, &item.name),
                name: item.name,
                module: None,
                score: None,
                positions: Vec::new(),
                module_positions: Vec::new(),
                fields: item
                    .fields
                    .into_iter()
                    .map(|(k, v)| FieldOut {
                        name: k.to_owned(),
                        value: v,
                    })
                    .collect(),
                owners: item
                    .owners
                    .map(|os| os.into_iter().map(marker_owner_out).collect()),
            })
            .collect(),
        next: page.next,
        count: page.count,
        cut: page.cut,
    })
}

#[derive(Default)]
pub(super) struct FindCmd {
    markers: Option<Arc<dyn MarkerSource>>,
}

impl Command<Ctx> for FindCmd {
    type Params = FindParams;
    type Output = FindOutput;

    fn meta(&self) -> CommandMeta {
        meta(
            "design.find",
            "Find objects of the design by kind and name pattern",
            "Lists the live modules, instances, nets, pins and ports whose full name matches a pattern, or counts them. `kind` is one kind or a list (all without it); `name` is an SDC pattern with `*` and `?` and `\\` as the escape. A name without a wildcard is one lookup in the name index of the design, `lsu*` walks only the names under that prefix, and `*lsu*` walks the whole index, in parallel by key range, under the work budget. The names are the full names of the netlist: a flat design stores `a/b/c` as one name, a hierarchical one gives the path of instance names from the top module; a pin is `instance/pin`.\n\n\
            The order is by kind (module, instance, net, pin, port) and then by name in byte order. A page has at most 1000 items (100 without `limit`); `after` is the cursor of the previous page, the `next` of its answer, which is the reference of its last item, so it stays valid while the design does not change. `count` gives the number of matches and no items. A walk that needs more than `work` keys and transitions (or the bound of the server) is stopped with `APP1417`, never answered slowly. A whole name that two objects have is `APP1418` (a pattern lists both objects). A pattern whose automaton would be too large is `APP1415`; a design too large for the name index is `APP1419`. `fuzzy` takes neither a cursor nor `count`. A parameter above a limit is `APP1415`, never clamped. With `match` `fuzzy` the name is typed text: its characters in order anywhere in the full name, ignoring case unless it has an upper-case letter, scored with the matcher of the Helix editor (`nucleo-matcher`, which prefers matches at the start of a word and after a `/`); the answer is the best `limit` matches, best first, each with its `score` and the `positions` of the matched characters, and `cut` says that the work budget stopped the walk. The fields of each kind are in the design field reference. The kind `ctree_node` lists the nodes of one clock tree (`under` is `ctree:<tree>`) in the order of the record, a parent before its children, with the same pages and cursor; it needs `under`, takes no name pattern and no other kind. `fields` adds named fields of the kind to each item, so a page of a table asks for its columns in the same request. Arrivals are not here: the timer is asked with `timing.clock_latency` for the pins of a page. The kind `marker` lists the violations of a rule check (`under` is `drc:<scope>`, the scope of `route.check`) in the order of the check, with the same pages, cursor and `count`; it takes no name pattern and no other kind, and filters by `rule` (the short name of the rule kind), `layer`, `owner` (a `net:` or `inst:` reference) and `within` (a box in DBU), which apply to no other kind; with `count`, `after` counts the markers after that one, so a viewer finds the place of a marker in its list. A served view lists the markers of its job `drc:<scope>` and answers `APP1422` until that check is ready; a session checks the design for the call. The kind `hier_node` lists the nodes of the recorded hierarchy (a flattened design): without a name in tree order; with a name the matches of the instance or the module name, each after the ancestors missing from the page (field `matched` false), at most 10 matches of a parent with the count of the rest on the last (field `more`), and with `under` (`hier:<node>`) the next matches of that parent. `match` has the same meanings, but a `hier_node` glob takes only `*` and `?`, with no `\\` escape, and ignores case: `glob` and `exact` list in tree order, and `fuzzy` is the matcher above, the best score first, then tree order, each match with its `score`, the `positions` in the instance name and the `module_positions` in the module name; a `hier_node` page has a cursor and a `count` in every mode, at most 50 items.\n\n\
            The viewer server runs the command on a served checkpoint; it changes nothing.",
        )
        .with_examples(const { &[
            example!("Find the instances and nets whose name contains f0", "design.find", "{ kind = [\"instance\", \"net\"], name = \"*f0*\" }"),
            example!("Count the pins of the design", "design.find", "{ kind = \"pin\", count = true }"),
            example!("Find by typing a few characters of the name", "design.find", "{ kind = \"instance\", name = \"f0\", match = \"fuzzy\", limit = 3 }"),
            crate::hier::commands::flat_example!("Find a hierarchy by typing a few characters of its name", "design.find", "{ kind = \"hier_node\", name = \"s1\", match = \"fuzzy\", limit = 3 }"),
            ctree_example!("Page the nodes of a clock tree with their columns", "design.find", "{ kind = \"ctree_node\", under = \"ctree:0\", limit = 4, fields = [\"role\", \"pin\", \"level\"] }"),
        ] })
        .with_see_also(&["design.object"])
        .with_diagnostics(&["APP1415", "APP1416", "APP1417", "APP1418", "APP1419", "APP1422", "APP1423", "APP1424"])
        .with_plain_strings(&["name", "after", "under", "fields", "rule", "layer", "owner"])
    }

    fn run(&self, ctx: &mut Ctx, p: FindParams) -> Result<FindOutput, Diagnostic> {
        let snap = ctx.db.snapshot();
        let limits = limits(ctx);
        let bound = ctx.env.query_limits.map_or(DEFAULT_WORK, |q| q.max_work);
        let kinds: Vec<Kind> = p.kind.iter().map(|k| Kind::from(*k)).collect();
        check_fields(&kinds, &p.fields)?;
        if kinds.contains(&Kind::HierNode) {
            return super::hier::find(ctx, &snap, &p, &kinds, &limits);
        }
        if kinds.contains(&Kind::Marker) {
            if kinds.len() != 1 {
                return Err(Diagnostic::new(
                    INSPECT_INVALID,
                    "`marker` cannot be asked with other kinds: it has its own order, that of the check",
                ));
            }
            let budget = p.work.map_or(bound, |w| w.min(bound));
            return find_markers(self.markers.as_deref(), ctx, &snap, &p, &limits, budget);
        }
        let filter = super::markers::MarkerFilter {
            rule: &p.rule,
            layer: p.layer.as_deref(),
            owner: p.owner.as_deref(),
            within: p.within,
        };
        super::markers::no_filters(&filter)?;
        let q = FindQuery {
            mode: p.match_mode.into(),
            kinds: &kinds,
            under: p.under.as_deref(),
            name: p.name.as_deref(),
            after: p.after.as_deref(),
            limit: page_size(p.limit),
            count: p.count,
            budget: p.work.map_or(bound, |w| w.min(bound)),
        };
        let names = Names::of(ctx, &snap);
        let out = names
            .built(&snap.design)
            .map_err(FindError::Invalid)
            .and_then(|built| find(&snap.design, built, &q, &limits))
            .map_err(|e| match e {
                FindError::Invalid(e) => diag(&e),
                FindError::Budget(m) => Diagnostic::new(INSPECT_BUDGET, m),
            })?;
        Ok(FindOutput {
            items: out
                .page
                .items
                .into_iter()
                .map(|f| ItemOut {
                    fields: item_fields(&snap.design, &f, &p.fields, &limits),
                    kind: f.kind.name().to_owned(),
                    id: f.id,
                    name: f.name,
                    reference: f.reference,
                    module: f.module,
                    score: f.score,
                    positions: f.positions,
                    module_positions: Vec::new(),
                    owners: None,
                })
                .collect(),
            next: out.next,
            count: out.count,
            cut: out.cut,
        })
    }
}

// design.object

/// What `design.object` adds to the properties of the object.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum IncludeParam {
    /// An instance: what each of its pins is connected to.
    Connections,
    /// A net: its pins and ports with their places and directions.
    Pins,
    /// A module or an instance of a module: the instances in it; a clock tree node: the nodes
    /// directly below it, with their fields.
    Children,
    /// A clock tree node: the nodes from the root of its tree to it, root first, with their
    /// fields; bounded by the depth of the tree.
    Path,
    /// A net: its wires and vias as rectangles, with `within` only those that touch a box.
    Shapes,
}

/// The order of the children of a hierarchy node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum SortParam {
    /// By area of the subtree, the largest first.
    Area,
    /// By instance name, digit runs as numbers.
    Name,
}

/// The parameters of `design.object`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ObjectParams {
    /// The object as a typed reference: `inst:`, `net:`, `pin:`, `port:` or `module:` and the
    /// name. Without `ref`, `kind` and `id`, the top module.
    #[serde(default, rename = "ref")]
    pub reference: Option<String>,
    /// The kind of the object, with `id`, instead of `ref`.
    #[serde(default)]
    pub kind: Option<KindParam>,
    /// The row of the object, with `kind`.
    #[serde(default)]
    pub id: Option<u32>,
    /// What to add to the properties, one or a list.
    #[serde(default, deserialize_with = "one_or_many")]
    pub include: Vec<IncludeParam>,
    /// With `shapes`: only the rectangles that touch this box, `[x0, y0, x1, y1]` in DBU.
    #[serde(default)]
    pub within: Option<[i32; 4]>,
    /// The cursor of the page of `connections`, `pins` or `children` (one of them); 0 for the first.
    #[serde(default)]
    pub after: u64,
    /// The most rows in that page (100 without it); with only `shapes` the most rectangles
    /// (50000 without it).
    #[serde(default)]
    pub limit: Option<u32>,
    /// With `connections`: the most other endpoints listed per net; 32 without it, at most 256.
    #[serde(default)]
    pub nearest: Option<u32>,
    /// `hier_node` with `children`: the order of the children, `area` (the largest first, the default)
    /// or `name`. `after` is then the rank of the first child of the page.
    #[serde(default)]
    pub sort: Option<SortParam>,
}

/// One named field of an object.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct FieldOut {
    /// The name of the field.
    pub name: String,
    /// Its value as text.
    pub value: String,
}

/// One rectangle of the wiring of a net.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ShapeOut {
    /// The technology layer index (that of the cut for a via part).
    pub layer: u16,
    /// The name of the layer, `L<index>` when the library does not list it.
    pub layer_name: String,
    /// `wire`, `via_cut`, `via_below` or `via_above`; for special wiring `special_wires`,
    /// `special_vias`, `special_via_below` or `special_via_above`.
    pub kind: String,
    /// True for special wiring.
    pub special: bool,
    /// `[x0, y0, x1, y1]` in DBU.
    pub rect: [i32; 4],
}

/// The wiring of a net.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ShapesOut {
    /// The rectangles, segments first, then vias.
    pub items: Vec<ShapeOut>,
    /// True when more rectangles matched than `limit`.
    pub cut: bool,
    /// The limit the answer was made with.
    pub limit: u32,
    /// The box of the request, if it had one.
    pub within: Option<[i32; 4]>,
}

/// The output of `design.object`.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct ObjectOut {
    /// `module`, `instance`, `net`, `pin` or `port`.
    pub kind: String,
    /// The row.
    pub id: u32,
    /// The full name: the one `ref` asked for, or the canonical path (the first in byte order) and
    /// the name of the object.
    pub name: String,
    /// The typed reference, with the full name.
    #[serde(rename = "ref")]
    pub reference: String,
    /// True for a module with instances and for an instance of a module.
    pub has_children: bool,
    /// `[x0, y0, x1, y1]` in DBU: the box of a placed instance with a library master.
    pub rect: Option<[i32; 4]>,
    /// The fields of the kind, in order (see the design field reference).
    pub fields: Vec<FieldOut>,
    /// With `connections`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connections: Option<PageOut<ConnectionOut>>,
    /// With `pins`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pins: Option<PageOut<PointOut>>,
    /// With `children`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub children: Option<PageOut<EntryOut>>,
    /// With `shapes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shapes: Option<ShapesOut>,
    /// With `path`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<Vec<EntryOut>>,
    /// A marker: its owners, in the order of the check.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owners: Option<Vec<MarkerOwnerOut>>,
}

/// An owner of a marker.
#[derive(Debug, Serialize, JsonSchema)]
pub(super) struct MarkerOwnerOut {
    /// `net` or `instance` for an object of the design; `io_pin`, `supply` or `blockage` else.
    pub kind: String,
    /// The typed reference of a net or an instance.
    #[serde(rename = "ref")]
    pub reference: Option<String>,
    /// The full name, or a description in parentheses.
    pub name: String,
}

fn marker_owner_out(o: MarkerOwner) -> MarkerOwnerOut {
    MarkerOwnerOut {
        kind: o.kind,
        reference: o.reference,
        name: o.name,
    }
}

/// `design.object` of a marker: its rectangle, its fields and its owners.
fn marker_object(
    markers: Option<&dyn MarkerSource>,
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    p: &ObjectParams,
    asked: &str,
) -> Result<ObjectOut, Diagnostic> {
    if let Some(part) = p.include.first() {
        return Err(wrong_kind(
            match part {
                IncludeParam::Connections => "connections",
                IncludeParam::Pins => "pins",
                IncludeParam::Children => "children",
                IncludeParam::Path => "path",
                IncludeParam::Shapes => "shapes",
            },
            Kind::Marker,
        ));
    }
    let Some(markers) = markers else {
        return Err(Diagnostic::new(
            INSPECT_INVALID,
            "no marker source is registered",
        ));
    };
    let d = &snap.design;
    let names = Names::of(ctx, snap);
    let built = names.built(d).map_err(|e| diag(&e))?;
    let m = markers.object(ctx, d, built, asked)?;
    Ok(ObjectOut {
        kind: Kind::Marker.name().to_owned(),
        id: m.id,
        reference: ref_text(Kind::Marker, &m.name),
        name: m.name,
        has_children: false,
        rect: Some(m.rect),
        fields: m
            .fields
            .into_iter()
            .map(|(k, v)| FieldOut {
                name: k.to_owned(),
                value: v,
            })
            .collect(),
        connections: None,
        pins: None,
        children: None,
        shapes: None,
        path: None,
        owners: Some(m.owners.into_iter().map(marker_owner_out).collect()),
    })
}

/// The object a request names: `ref`, or `kind` and `id`, or the top module; with the name the
/// request gave it, if it gave one.
fn target(
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    p: &ObjectParams,
) -> Result<(Kind, u32, Option<String>), Diagnostic> {
    let d = &snap.design;
    let found = match (&p.reference, p.kind, p.id) {
        (Some(r), None, None) => {
            let (kind, name) = model::parse_ref(r).map_err(|e| diag(&e))?;
            if kind == Kind::CtreeNode {
                return ctree_target(d, name);
            }
            if kind == Kind::Marker {
                return Ok((Kind::Marker, 0, Some(name.to_owned())));
            }
            if kind == Kind::HierNode {
                return hier_target(ctx, snap, name);
            }
            Names::of(ctx, snap)
                .built(d)
                .and_then(|b| b.get(kind, name))
                .map(|id| (kind, id, Some(name.to_owned())))
        }
        (None, Some(KindParam::CtreeNode), Some(_)) => Err(super::invalid(
            "a clock tree node is asked for by `ref`, `ctree:<tree>/<node>`, not by `kind` and `id`",
        )),
        (None, Some(KindParam::HierNode), Some(_)) => Err(super::invalid(
            "a hierarchy node is asked for by `ref`, `hier:<node>`, not by `kind` and `id`",
        )),
        (None, Some(KindParam::Marker), Some(_)) => Err(super::invalid(
            "a marker is asked for by `ref`, `marker:<scope>/<n>`, not by `kind` and `id`",
        )),
        (None, Some(k), Some(id)) => Ok((Kind::from(k), id, None)),
        (None, None, None) => d
            .top
            .map(|m| (Kind::Module, m.raw(), None))
            .ok_or_else(|| super::not_found("the design has no top module")),
        _ => Err(super::invalid(
            "give `ref`, or `kind` and `id`, or none of them for the top module",
        )),
    };
    found.map_err(|e| diag(&e))
}

/// The node a `hier:` reference names.
fn hier_target(
    ctx: &Ctx,
    snap: &sc_db::Snapshot,
    name: &str,
) -> Result<(Kind, u32, Option<String>), Diagnostic> {
    let view = crate::hier::of(ctx);
    let h = view.index(&snap.design)?;
    let n = super::hier::check(h, name)?;
    Ok((Kind::HierNode, n, Some(n.to_string())))
}

/// The node a `ctree:` reference names: the tree itself is its root.
fn ctree_target(d: &sc_db::Design, name: &str) -> Result<(Kind, u32, Option<String>), Diagnostic> {
    let find = || -> Result<(u32, u32), Error> {
        let (tree, node) = super::ctree::parse(name)?;
        let t = super::ctree::tree_of(super::ctree::record(d)?, tree)?;
        let node = node.unwrap_or(0);
        super::ctree::check(t, tree, node)?;
        Ok((tree, node))
    };
    let (tree, node) = find().map_err(|e| diag(&e))?;
    Ok((Kind::CtreeNode, node, Some(super::ctree::name(tree, node))))
}

/// A row of a page of nodes: the node with its fields.
fn node_entry(d: &sc_db::Design, t: &sc_ctree::Tree, tree: u32, node: u32) -> EntryOut {
    let name = super::ctree::name(tree, node);
    EntryOut {
        kind: Kind::CtreeNode.name().to_owned(),
        id: node,
        reference: ref_text(Kind::CtreeNode, &name),
        name,
        module: None,
        has_children: !t.children(node).is_empty(),
        fields: super::ctree::fields(d, t, tree, node, &|_| true)
            .into_iter()
            .map(|(k, v)| FieldOut {
                name: k.to_owned(),
                value: v,
            })
            .collect(),
    }
}

/// `design.object` of a clock tree node: its fields, and with `children` the nodes below it, with
/// `path` the nodes from the root to it.
fn ctree_object(
    d: &sc_db::Design,
    p: &ObjectParams,
    node: u32,
    asked: &str,
    limits: &Limits,
) -> Result<ObjectOut, Diagnostic> {
    let (tree, _) = super::ctree::parse(asked).map_err(|e| diag(&e))?;
    let t = super::ctree::tree_of(super::ctree::record(d).map_err(|e| diag(&e))?, tree)
        .map_err(|e| diag(&e))?;
    for part in &p.include {
        if !matches!(part, IncludeParam::Children | IncludeParam::Path) {
            return Err(wrong_kind(
                match part {
                    IncludeParam::Connections => "connections",
                    IncludeParam::Pins => "pins",
                    _ => "shapes",
                },
                Kind::CtreeNode,
            ));
        }
    }
    let want = |i: IncludeParam| p.include.contains(&i);
    let entry = node_entry(d, t, tree, node);
    let mut out = ObjectOut {
        kind: entry.kind.clone(),
        id: node,
        reference: entry.reference.clone(),
        name: entry.name.clone(),
        has_children: entry.has_children,
        rect: None,
        fields: entry
            .fields
            .iter()
            .map(|f| FieldOut {
                name: f.name.clone(),
                value: f.value.clone(),
            })
            .collect(),
        connections: None,
        pins: None,
        children: None,
        shapes: None,
        path: None,
        owners: None,
    };
    if want(IncludeParam::Children) {
        let size = usize::try_from(p.limit.unwrap_or(DEFAULT_PAGE)).unwrap_or(usize::MAX);
        let size = super::page_limit(size, limits).map_err(|e| diag(&e))?;
        let kids = t.children(node);
        // The cursor is the number of the next child; 0 is the first page.
        let start = if p.after == 0 {
            kids.start
        } else {
            let a = u32::try_from(p.after).unwrap_or(u32::MAX);
            if !kids.contains(&a) {
                return Err(Diagnostic::new(
                    INSPECT_INVALID,
                    "`after` is not a child of the node: pass the `next` of the previous page",
                ));
            }
            a
        };
        let end = kids
            .end
            .min(start.saturating_add(u32::try_from(size).unwrap_or(u32::MAX)));
        out.children = Some(PageOut {
            items: (start..end).map(|c| node_entry(d, t, tree, c)).collect(),
            next: (end < kids.end).then_some(u64::from(end)),
        });
    }
    if want(IncludeParam::Path) {
        out.path = Some(
            super::ctree::path_to_root(t, node)
                .into_iter()
                .map(|n| node_entry(d, t, tree, n))
                .collect(),
        );
    }
    Ok(out)
}

fn wrong_kind(what: &str, kind: Kind) -> Diagnostic {
    Diagnostic::new(
        INSPECT_INVALID,
        format!("`{what}` does not apply to a {}", kind.name()),
    )
}

/// The wiring of net `id`: at most `cap` rectangles, the bound of the server without it.
fn shapes_out(
    ctx: &Ctx,
    d: &sc_db::Design,
    id: u32,
    within: Option<[i32; 4]>,
    cap: Option<u32>,
    limits: &Limits,
) -> Result<ShapesOut, Diagnostic> {
    let limit = cap.map_or(limits.max_shapes, |n| {
        usize::try_from(n).unwrap_or(usize::MAX)
    });
    let s = with_index(ctx, d, |index| {
        net_shapes(d, index, id, within, limit, limits)
    })
    .map_err(|e| diag(&e))?;
    Ok(ShapesOut {
        items: s
            .items
            .iter()
            .map(|r| ShapeOut {
                layer: r.layer,
                layer_name: r.layer_name.clone(),
                kind: r.kind.to_owned(),
                special: r.special,
                rect: r.rect,
            })
            .collect(),
        cut: s.cut,
        limit: u32::try_from(limit).unwrap_or(u32::MAX),
        within,
    })
}

#[derive(Default)]
pub(super) struct ObjectCmd {
    markers: Option<Arc<dyn MarkerSource>>,
}

impl Command<Ctx> for ObjectCmd {
    type Params = ObjectParams;
    type Output = ObjectOut;

    fn meta(&self) -> CommandMeta {
        meta(
            "design.object",
            "Describe one object of the design with the parts you ask for",
            "Gives the properties of one module, instance, net, pin or port: kind, row, name, typed reference, the box of a placed instance with a library master, and the fields of its kind (see the design field reference). The object is a typed reference `ref` (`inst:u0`, `net:clk`, `pin:u0/A`, `port:d[3]`, `module:top`), or `kind` and `id`, or the top module without any of them. An object that does not exist is `APP1416`. A clock tree node is `ctree:<tree>/<node>` (`ctree:<tree>` is its root): its fields are in the field reference, `children` gives the nodes below it (a page, each with its fields) and `path` the nodes from the root to it, bounded by the depth of the tree. A marker of a rule check is `marker:<scope>/<n>`: its rectangle, its fields (the rule kind, the layer, the measured and the required value) and its `owners` with their references; it takes no part. On a served view it is `APP1422` until the check of the scope is ready.\n\n\
            `include` adds parts, one or a list: `connections` (an instance: for each of its pins the net and the other endpoints of the net with places, nearest first, at most `nearest` of them, with `others_total`, `cut` and the box of the net), `pins` (a net: its pins and ports with place, direction and the box of the instance), `children` (a module or an instance of a module: the instances in it, each with `has_children`) and `shapes` (a net: its wires and vias as the rectangles of the tiles, with `within` only those that touch the box, `cut` when more matched than `limit`). A part that does not apply to the kind is `APP1415`.\n\n\
            `connections`, `pins` and `children` are pages: `limit` rows (100 without it, at most 1000) from the cursor `after`, which must be 0 when more than one of them is asked. With only `shapes`, `limit` is the most rectangles (50000 without it). A request above a limit is `APP1415`, never clamped.\n\n\
            The viewer server runs the command on a served checkpoint; it changes nothing.",
        )
        .with_examples(const { &[
            example!("Describe the first instance", "design.object", "{ kind = \"instance\", id = 0 }"),
            example!("Describe the top module with its children", "design.object", "{ include = \"children\", limit = 3 }"),
            ctree_example!("Describe a clock tree node with its children and its path to the root", "design.object", "{ ref = \"ctree:0/1\", include = [\"children\", \"path\"] }"),
        ] })
        .with_see_also(&["design.find"])
        .with_diagnostics(&["APP1415", "APP1416", "APP1418", "APP1419", "APP1422", "APP1423", "APP1424"])
        .with_plain_strings(&["ref"])
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one function for the base object and each part that can be asked"
    )]
    fn run(&self, ctx: &mut Ctx, p: ObjectParams) -> Result<ObjectOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let limits = limits(ctx);
        let (kind, id, asked) = target(ctx, &snap, &p)?;
        if kind == Kind::CtreeNode {
            return ctree_object(d, &p, id, asked.as_deref().unwrap_or("0/0"), &limits);
        }
        if kind == Kind::Marker {
            return marker_object(
                self.markers.as_deref(),
                ctx,
                &snap,
                &p,
                asked.as_deref().unwrap_or_default(),
            );
        }
        if kind == Kind::HierNode {
            return super::hier::object(ctx, &snap, &p, id, &limits);
        }
        let props = super::properties(d, kind, id, &limits).map_err(|e| diag(&e))?;
        // The full name needs the index; when it cannot be built the answer is its error.
        let names = Names::of(ctx, &snap);
        let built = names.built(d).map_err(|e| diag(&e))?;
        let full = asked.unwrap_or_else(|| built.full_name(d, kind, id));
        let want = |i: IncludeParam| p.include.contains(&i);
        let paged = [
            IncludeParam::Connections,
            IncludeParam::Pins,
            IncludeParam::Children,
        ]
        .into_iter()
        .filter(|i| want(*i))
        .count();
        if p.after != 0 && paged != 1 {
            return Err(Diagnostic::new(
                INSPECT_INVALID,
                "`after` is the cursor of one page: ask for exactly one of `connections`, `pins` and `children`",
            ));
        }
        let only_shapes = paged == 0 && want(IncludeParam::Shapes);
        let size = if only_shapes {
            DEFAULT_PAGE
        } else {
            p.limit.unwrap_or(DEFAULT_PAGE)
        };
        let size = usize::try_from(size).unwrap_or(usize::MAX);
        let mut out = ObjectOut {
            kind: kind.name().to_owned(),
            id,
            reference: ref_text(kind, &full),
            name: full.clone(),
            has_children: match kind {
                Kind::Module => !built.children().of(id).is_empty(),
                Kind::Instance => matches!(*d.insts.master.get(id), sc_db::MasterRef::Module(_)),
                _ => false,
            },
            rect: props.rect,
            fields: props
                .fields
                .iter()
                .map(|(k, v)| FieldOut {
                    name: (*k).to_owned(),
                    value: v.clone(),
                })
                .collect(),
            connections: None,
            pins: None,
            children: None,
            shapes: None,
            path: None,
            owners: None,
        };
        if want(IncludeParam::Connections) {
            if kind != Kind::Instance {
                return Err(wrong_kind("connections", kind));
            }
            let nearest = p
                .nearest
                .map_or(DEFAULT_NEAREST.min(limits.max_nearest), |n| {
                    usize::try_from(n).unwrap_or(usize::MAX)
                });
            let page = with_index(ctx, d, |index| {
                instance_connections(d, index, id, p.after, size, nearest, &limits)
            })
            .map_err(|e| diag(&e))?;
            out.connections = Some(page_out(&page, connection_out));
        }
        if want(IncludeParam::Pins) {
            if kind != Kind::Net {
                return Err(wrong_kind("pins", kind));
            }
            let page = with_index(ctx, d, |index| {
                net_points(d, index, id, p.after, size, &limits)
            })
            .map_err(|e| diag(&e))?;
            out.pins = Some(page_out(&page, point_out));
        }
        if want(IncludeParam::Children) {
            if !matches!(kind, Kind::Module | Kind::Instance) {
                return Err(wrong_kind("children", kind));
            }
            let page = hierarchy(
                d,
                Some((kind, id)),
                p.after,
                size,
                &limits,
                built.children(),
            )
            .map_err(|e| diag(&e))?;
            // The path of the children: that of the module, or the full name of the instance.
            let prefix = match kind {
                Kind::Instance => sc_core::hier_name::scope_prefix_parts("", &full).concat(),
                _ => built.path_of(id).unwrap_or_default().to_owned(),
            };
            out.children = Some(page_out(&page, |e| entry_out(e, &prefix)));
        }
        if want(IncludeParam::Shapes) {
            if kind != Kind::Net {
                return Err(wrong_kind("shapes", kind));
            }
            let cap = if only_shapes { p.limit } else { None };
            out.shapes = Some(shapes_out(ctx, d, id, p.within, cap, &limits)?);
        }
        Ok(out)
    }
}
