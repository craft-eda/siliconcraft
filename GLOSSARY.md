# Glossary

The shared vocabulary for SiliconCraft. Use these terms in code, docs, commit messages and diagnostics. The rules:

- **Platform terms** are ours. Use them exactly as written here; don't invent synonyms.
- **Domain terms** are standard industry and academic vocabulary.
- Don't use vendor product names or proprietary tool vocabulary for our own concepts. If a concept has an established academic name, use that.

To add a term, open a `docs(glossary):` commit that adds it in alphabetical order with a one-sentence definition. If the term names a type or crate, include that name.

## Platform terms

| Term | Definition | Code |
|---|---|---|
| Backend | An implementation of a kernel for one execution target: `cpu` (Rust reference), `cxx` (C/C++ via FFI), `gpu` or `tt` (Tenstorrent TT-Metalium). | `kernel::Backend` |
| Bit IR | The bit-level generic logic representation: AIG/XAG logic plus generic sequential elements (flop, latch, clock gate). | `synth::bit` |
| Cell family | Library cells with the same logic function and pin map that differ in drive strength or threshold voltage. Sizing moves a cell within its family. Cells that can swap in place without moving also share a footprint class. | `db::lib::Family` |
| Checkpoint | A canonical, hashed, versioned serialisation of the design database at one epoch. | `db::Checkpoint` |
| Command | A registered operation with typed parameters and output. It is either a query (read-only) or a mutation (one journal group). | `app::Command` |
| Compiled library | The immutable, content-hashed binary library produced by `sc lib build` from Liberty and LEF. File extension `.sclib`. | `db::lib` |
| `config.local` | The non-semantic knob values of a run. Not hashed. | |
| `config.lock` | The fully resolved knob values of a run, hashed and recorded in each checkpoint. | |
| Database unit (DBU) | The integer unit of length in the database. All stored coordinates are integer DBU. | `core::Dbu` |
| Diagnostic | A typed event with a stable code, severity, step path, epoch, locations and payload. | `app::diag` |
| Dirty set | The database records (IDs) and die regions changed by a journal group. Incremental engines and the renderer consume it. | `db::Dirty` |
| Epoch | The version number published by each commit. Snapshots are identified by epoch. | `db::Epoch` |
| Fix-it | A machine-applicable suggestion attached to a diagnostic, expressed as a command with parameters. | `app::diag::FixIt` |
| Flow | A directed acyclic graph of steps. | `app::Flow` |
| Footprint class | Cells with the same footprint and pin positions, so one can replace another in place (Liberty `cell_footprint`). | `db::lib::Footprint` |
| Generation tag | A counter attached to IDs that leave the process (Python, RPC, events), so a stale ID fails instead of naming another object. | `core::GenId` |
| Hermetic mode | `--hermetic`: a run that rejects determinism opt-outs, Python hooks and undeclared inputs. Used in CI and Bazel. | |
| Identity tuple | Tool version, backend, CPU ISA level, and GPU device model and driver. Together with inputs, semantic knobs and seed, it fixes a run's deterministic outputs. | |
| Journal | The ordered log of committed operations and their inverses, grouped by command. It provides undo/redo, replay and dirty sets. | `db::Journal` |
| Journal group | The operations of one committed transaction, undone and redone as a unit. | `db::Group` |
| Kernel | A compute routine behind a trait, with a mandatory CPU reference implementation and optional accelerator backends. | `kernel::*` |
| Knob | A typed, documented tuning parameter with range, default and stability tier. | `app::knob` |
| Knob schema | The versioned definition of all knobs. | `app::knob::Schema` |
| Lib build | The step that compiles Liberty and LEF into a compiled library. | `sc-libbuild` |
| Library set | The compiled libraries a design uses, per corner: `{corner → [library hash]}`. | `db::LibSet` |
| Live attach | Connecting a GUI to a running headless session to follow snapshots and event streams without blocking the engine. | `rpc` |
| Metric | A named numeric value recorded per step or per iteration in `metrics.parquet`. | `app::metrics` |
| Non-semantic knob | A knob that cannot change results (threads, budgets, UI, tracing). Stored in `config.local`, never hashed. | |
| Registry | The single table of all commands, from which the CLI, Python bindings, RPC/MCP tools, GUI menus and docs are generated. | `app::Registry` |
| Resident view | A view kept in device memory across iterations and updated from dirty sets. | `kernel::Resident` |
| Retention budget | The memory limit shared by held epochs and undo history. Older epochs beyond it are released. | |
| Run directory | The output directory of one run: `config.lock`, `config.local`, `checkpoints/`, `events.jsonl`, `metrics.parquet`, `report/`. Profiling traces go next to it, not inside. | |
| Semantic knob | A knob that can change results. Recorded in `config.lock` and in the checkpoint hash. | |
| Session | An open design with its single writer, its snapshots and its job system. | `app::Session` |
| Snapshot | An immutable, consistent read view of the database at one epoch. | `db::Snapshot` |
| Stability tier | Whether a knob or command is `stable` or `experimental`. | |
| Step | A node in a flow: a command, knob overrides and an enable switch, with checkpoint inputs and outputs. | `app::Step` |
| Step path | The dotted name of a step, such as `place.global.initial`. | |
| Tombstone | The marker left in a table row when an object is deleted. IDs are never reused. | |
| Transaction (Txn) | The writer's pending set of changes. Committing it publishes a new epoch and one journal group. | `db::Txn` |
| View | An immutable struct-of-arrays export of a snapshot, cut to what one kernel needs. | `kernel::View` |
| Word IR | The word-level generic representation: arithmetic, comparison, shift, mux and memory operators plus generic sequential elements. | `synth::word` |

## Domain terms

| Term | Definition |
|---|---|
| Abacus | A row-based legalisation algorithm that takes cells in x order, tries each one in nearby rows and places each row optimally by merging clusters, minimising quadratic displacement (Spindler et al., 2008). |
| AIG | And-inverter graph: a logic network of two-input ANDs and inverted edges. |
| Arrival time, required time | The latest (or earliest) time a signal reaches a pin, and the time by which it must arrive. |
| CSR | Compressed sparse row: an offsets array plus an index array, used for adjacency such as net→pins. |
| CTS | Clock tree synthesis. |
| Cut | A set of nodes that separates a logic node from the primary inputs. Mapping covers the network with cuts. |
| DEF | Design Exchange Format: placed and routed design data. |
| DME | Deferred-merge embedding: a zero- or bounded-skew clock-tree construction method. |
| Endpoint | A timing path end: a register data pin or a primary output. |
| FFT density | Placement density modelled as an electrostatic field and solved with fast Fourier transforms (ePlace family). |
| GBA / PBA | Graph-based analysis (worst arrival and slew merged per pin) versus path-based analysis (each path re-timed with its own slews). |
| GCell | A cell of the global-routing grid, with per-layer track capacity. |
| HPWL | Half-perimeter wirelength: the half-perimeter of a net's bounding box. |
| LEF | Library Exchange Format: technology layers and abstract cell geometry. |
| Legalisation | Snapping a global placement to rows and sites without overlap. |
| Liberty | The text format for cell timing, power and function characterisation (`.lib`). |
| Logical effort | A delay model `d = p + g·h` (parasitic delay plus logical effort times electrical effort, Sutherland and Sproull). Our fitted delay model uses its linear form per timing arc. |
| MIG | Majority-inverter graph. |
| Nesterov's method | An accelerated gradient method used by modern analytic placers. |
| NLDM | Non-linear delay model: Liberty lookup tables of delay and slew against input slew and load. |
| PDK | Process design kit. |
| SDC | Constraint format for clocks, I/O delays and exceptions. It uses Tcl syntax, but we parse it as data. |
| Slack, WNS, TNS | Required minus arrival time for setup (arrival minus required for hold); the worst negative slack; the total of negative slacks over endpoints. |
| Steiner tree | A minimum interconnect tree that may add branch points; used to estimate wirelength. |
| Useful skew | Deliberately skewing clock arrivals to borrow time between pipeline stages. |
| Weighted-average wirelength | A smooth approximation of HPWL used for gradient-based placement (Hsu et al., 2011). |
| XAG | XOR-and graph. |

## Standards and formats

| Term | Definition |
|---|---|
| Apache Arrow / Parquet | Columnar in-memory and on-disk data formats, used for queries, reports and metrics. |
| JSON Schema | The schema language (draft 2020-12) used for command parameters and the knob schema. |
| JSON-RPC | The request/response protocol of the control channel. |
| LSP | Language Server Protocol, used for editor diagnostics on RTL, flow and knob files. |
| MCP | Model Context Protocol, which exposes commands to AI agents. |
| OTLP | The OpenTelemetry protocol, an optional export for spans and metrics. |
| SARIF | Static Analysis Results Interchange Format, an export format for diagnostics. |
| Tracy | Frame and zone profiler with live attach; our primary profiler. |
