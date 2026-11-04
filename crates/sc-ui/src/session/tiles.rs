use sc_core::geom::{Point, Rect};
use sc_render::Scene;
use sc_view::{
    ViewKey,
    client::DisplayRequest,
    request::{LayerKind, TileBounds},
    response::LayerUnavailable,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct GridCell {
    level: u8,
    x: i64,
    y: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GridError {
    InvalidScale,
    InvalidBounds,
    Capacity,
    Incomplete,
    Stale,
}

struct TileGrid;
const MIN_TILE_CREDIT: u64 = sc_view::client::Client::minimum_retained_tile_credit();
fn bookkeeping_bound(cache_capacity: usize, region_capacity: usize) -> Result<u64, GridError> {
    use std::mem::{align_of, size_of};
    if usize::BITS != 64
        || cache_capacity == 0
        || region_capacity == 0
        || align_of::<TileKey>() > 16
        || align_of::<Scene>() > 16
    {
        return Err(GridError::Capacity);
    }
    let add = |a: usize, b: usize| a.checked_add(b).ok_or(GridError::Capacity);
    let mul = |a: usize, b: usize| a.checked_mul(b).ok_or(GridError::Capacity);
    // Pinned hashbrown uses <= 7/8 occupancy and a group width <= 16.
    // Four buckets per entry exceeds its rounded power-of-two capacity. Two
    // tables cover old/new overlap during rehash; 31 covers control padding.
    let table = |n: usize, entry: usize| -> Result<usize, GridError> {
        let buckets = mul(n, 4)?
            .checked_next_power_of_two()
            .ok_or(GridError::Capacity)?;
        add(mul(buckets, add(entry, 16)?)?, 31)
    };
    // lru 0.18.5 has one boxed key/value/two-pointer node per entry plus two
    // sentinel nodes. Sum fields and worst per-field alignment padding rather
    // than assuming the compiler's Rust-repr field order.
    let align = align_of::<TileKey>()
        .max(align_of::<Scene>())
        .max(align_of::<usize>());
    let node = add(
        add(size_of::<TileKey>(), size_of::<Scene>())?,
        add(mul(2, size_of::<usize>())?, mul(5, align - 1)?)?,
    )?;
    let nodes = mul(add(cache_capacity, 2)?, node)?;
    let lru_table = mul(2, table(cache_capacity, mul(2, size_of::<usize>())?)?)?;
    // Terminal and temporary interest/uniqueness sets each allow a rehash
    // overlap. GridCell is no larger than TileKey on the supported layout.
    if size_of::<GridCell>() > size_of::<TileKey>() {
        return Err(GridError::Capacity);
    }
    let key_tables = add(
        mul(10, table(region_capacity, size_of::<TileKey>())?)?,
        mul(
            2,
            table(region_capacity, size_of::<(LayerKind, GridCell, usize)>())?,
        )?,
    )?;
    // Rust 1.99 B-tree internal nodes have <=11 keys/values and 12 child
    // pointers. Two sweep trees, including empty roots and split transients,
    // use at most 4*n+6 nodes of this conservative field-plus-padding layout.
    let pair = size_of::<(u64, usize)>();
    let value = size_of::<(f64, usize)>();
    let btree_node = add(
        add(mul(11, add(pair, value)?)?, mul(13, size_of::<usize>())?)?,
        add(mul(2, size_of::<u16>())?, mul(6, align_of::<usize>() - 1)?)?,
    )?;
    let btrees = mul(add(mul(4, region_capacity)?, 6)?, btree_node)?;
    // Current/staged/new cover vectors plus pending, wanted and grid scratch.
    let per_region = add(
        add(
            mul(8, size_of::<TileKey>())?,
            mul(3, size_of::<GridCell>())?,
        )?,
        add(
            mul(6, size_of::<sc_render::CoverRegion>())?,
            mul(4, size_of::<usize>())?,
        )?,
    )?;
    let vectors = mul(region_capacity, per_region)?;
    let escrow_slots = add(add(cache_capacity, mul(4, region_capacity)?)?, 8)?;
    // One transaction retains the actual restoration slots, two handle
    // vectors, removal keys, and its owner-to-LRU-rank table concurrently.
    // Two times the vector storage covers allocator capacity rounding.
    let escrow_entry = add(
        size_of::<EscrowSlot<'static>>(),
        mul(
            2,
            size_of::<sc_view::cache::ReplyHandle<sc_view::client::TileReply>>(),
        )?,
    )?;
    let escrow_vectors = mul(
        2,
        add(
            mul(escrow_slots, escrow_entry)?,
            mul(cache_capacity, size_of::<TileKey>())?,
        )?,
    )?;
    let escrow_ranks = mul(
        2,
        table(
            cache_capacity,
            size_of::<(sc_render::SceneOwnerId, usize)>(),
        )?,
    )?;
    let escrow = add(escrow_vectors, escrow_ranks)?;
    let fixed = add(
        add(
            size_of::<TileScheduler>(),
            // Session, staged candidate, and the retained pre-promotion profile
            // each have inline storage; at most two own collection backing.
            mul(3, size_of::<StableTiles>())?,
        )?,
        size_of::<sc_view::client::CallerCredit>(),
    )?;
    let total = add(
        add(add(nodes, lru_table)?, add(key_tables, btrees)?)?,
        add(add(vectors, fixed)?, escrow)?,
    )?;
    u64::try_from(total).map_err(|_| GridError::Capacity)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ForegroundProfile {
    pub(super) resident: u64,
    pub(super) headroom: u64,
    pub(super) max_records: u32,
}
#[cfg(test)]
pub(super) fn real_session_profile(
    client: &mut sc_view::client::Client,
) -> Result<(ForegroundProfile, sc_view::client::CallerCredit), GridError> {
    install_profile(client, 162).map(|(profile, credit, _)| (profile, credit))
}
fn install_profile(
    client: &mut sc_view::client::Client,
    region_capacity: usize,
) -> Result<(ForegroundProfile, sc_view::client::CallerCredit, usize), GridError> {
    if !client.foreground_install_ready() {
        return Err(GridError::Capacity);
    }
    let limits = client
        .negotiated_limits()
        .map_err(|_| GridError::Capacity)?
        .clone();
    let (lease, command) = client
        .protected_lane_minima()
        .map_err(|_| GridError::Capacity)?;
    client
        .configure_protected_lanes(lease, command)
        .map_err(|_| GridError::Capacity)?;
    // Search has two bounded strings (text and cursor), each of which can
    // expand sixfold in JSON. Fixed IDs, numeric fields and syntax fit 1024
    // bytes; submission still checks every actual encoded request against H.
    let request = limits
        .string_bytes
        .checked_mul(12)
        .and_then(|n| n.checked_add(1024))
        .and_then(|n| n.checked_mul(8))
        .and_then(|n| n.checked_add(2048))
        .and_then(|n| n.checked_add(limits.string_bytes.checked_mul(2)?))
        .ok_or(GridError::Capacity)?;
    let tile_request = 1024_u64
        .checked_mul(8)
        .and_then(|n| n.checked_add(2048))
        .ok_or(GridError::Capacity)?;
    let scratch = crate::events::max_decode_credit(&limits).ok_or(GridError::Capacity)?;
    // The raw observation owner fits the decoder's fixed 4096-byte allowance.
    let observation = limits
        .json_bytes
        .checked_mul(6)
        .and_then(|n| n.checked_add(8192))
        .and_then(|n| n.checked_add(scratch))
        .and_then(|n| n.checked_add(tile_request))
        .ok_or(GridError::Capacity)?;
    let typed = limits
        .json_bytes
        .checked_mul(16)
        .and_then(|n| n.checked_add(4096))
        .ok_or(GridError::Capacity)?;
    let other = observation
        .max(request.checked_add(typed).ok_or(GridError::Capacity)?)
        .max(crate::metrics::max_projection_peak(&limits).ok_or(GridError::Capacity)?);
    let available = limits
        .cache_bytes
        .checked_sub(client.retained_bytes())
        .and_then(|n| n.checked_sub(sc_view::client::Client::foreground_pool_overhead().ok()?))
        .ok_or(GridError::Capacity)?;
    let min_frame = 96_u64
        .checked_add(limits.tile_label_bytes)
        .ok_or(GridError::Capacity)?
        .min(limits.frame_bytes);
    let tile_floor = min_frame
        .checked_mul(16)
        .and_then(|n| n.checked_add(4096))
        .and_then(|n| n.checked_add(typed))
        .ok_or(GridError::Capacity)?;
    let (per_revision, bookkeeping, tile_headroom) =
        select_cache_capacity(available, region_capacity, tile_request, other, tile_floor)?;
    #[cfg(test)]
    eprintln!(
        "tile admission available={available} bookkeeping={bookkeeping} slots_per_revision={per_revision} tile_headroom={tile_headroom} other_peak={other} retained_floor={typed}"
    );
    let candidate_pool = available
        .checked_sub(bookkeeping)
        .ok_or(GridError::Capacity)?;
    let profile = ForegroundProfile::derive(&limits, candidate_pool, tile_headroom, other, typed)?;
    #[cfg(test)]
    eprintln!(
        "tile admission R={} H={} max_records={}",
        profile.resident, profile.headroom, profile.max_records
    );
    let credit = client
        .reserve_caller_bytes(bookkeeping)
        .map_err(|_| GridError::Capacity)?;
    let pool = limits
        .cache_bytes
        .checked_sub(client.retained_bytes())
        .and_then(|n| n.checked_sub(sc_view::client::Client::foreground_pool_overhead().ok()?))
        .ok_or(GridError::Capacity)?;
    if pool != candidate_pool {
        return Err(GridError::Capacity);
    }
    client
        .configure_tile_pool(profile.resident, profile.headroom)
        .map_err(|_| GridError::Capacity)?;
    Ok((profile, credit, per_revision))
}
fn select_cache_capacity(
    available: u64,
    region_capacity: usize,
    tile_request: u64,
    other: u64,
    tile_floor: u64,
) -> Result<(usize, u64, u64), GridError> {
    let max_per_revision = usize::try_from(available.div_ceil(MIN_TILE_CREDIT))
        .map_err(|_| GridError::Capacity)?
        .max(region_capacity);
    let all_regions = region_capacity.checked_mul(2).ok_or(GridError::Capacity)?;
    // For each candidate count, prepay both caches and the largest single
    // same-view retirement bag, then bound resident bytes after minimum peak
    // headroom. Find the smallest count covering every possible resident tile.
    let sizing = |candidate: usize| -> Result<(u64, u64, u64), GridError> {
        let capacity = candidate.checked_mul(2).ok_or(GridError::Capacity)?;
        let bookkeeping = bookkeeping_bound(capacity, all_regions)?;
        let aliases = candidate
            .checked_add(all_regions)
            .and_then(|n| n.checked_add(1))
            .ok_or(GridError::Capacity)?;
        let retirement = sc_view::client::Client::tile_retirement_scratch(aliases)
            .map_err(|_| GridError::Capacity)?;
        let headroom = tile_request
            .checked_add(retirement)
            .ok_or(GridError::Capacity)?;
        let pool = available.saturating_sub(bookkeeping);
        let minimum_peak = other.max(
            tile_floor
                .checked_add(headroom)
                .ok_or(GridError::Capacity)?,
        );
        Ok((bookkeeping, headroom, pool.saturating_sub(minimum_peak)))
    };
    let mut low = region_capacity;
    let mut high = max_per_revision;
    let mut best = None;
    while low <= high {
        let candidate = low + (high - low) / 2;
        let (_, _, upper) = sizing(candidate)?;
        if u64::try_from(candidate).map_err(|_| GridError::Capacity)?
            >= upper.div_ceil(MIN_TILE_CREDIT)
        {
            best = Some(candidate);
            if candidate == 0 {
                break;
            }
            high = candidate - 1;
        } else {
            low = candidate.saturating_add(1);
        }
    }
    let per_revision = best.ok_or(GridError::Capacity)?;
    let (bookkeeping, tile_headroom, _) = sizing(per_revision)?;
    Ok((per_revision, bookkeeping, tile_headroom))
}
impl ForegroundProfile {
    fn derive(
        limits: &sc_view::limits::Limits,
        pool: u64,
        tile_request: u64,
        other_peak: u64,
        other_retained: u64,
    ) -> Result<Self, GridError> {
        limits.validate_config().map_err(|_| GridError::Capacity)?;
        let allowance = |n: u64| n.checked_mul(16)?.checked_add(4096);
        let metadata = allowance(limits.json_bytes).ok_or(GridError::Capacity)?;
        let fits = |n: u32| -> Option<Self> {
            let frame = u64::from(n)
                .checked_mul(32)?
                .checked_add(64)?
                .checked_add(limits.tile_label_bytes)?
                .min(limits.frame_bytes);
            let settled = metadata.checked_add(allowance(frame)?)?;
            let headroom = tile_request.checked_add(settled)?.max(other_peak);
            let minimum_resident = sc_view::client::Client::maximum_retained_tile_credit(limits, n)
                .ok()?
                .max(other_retained);
            if headroom.checked_add(minimum_resident)? > pool {
                return None;
            }
            Some(Self {
                resident: pool - headroom,
                headroom,
                max_records: n,
            })
        };
        let mut low = 1_u32;
        let mut high = u32::try_from(limits.tile_records).map_err(|_| GridError::Capacity)?;
        let mut best = None;
        while low <= high {
            let mid = low + (high - low) / 2;
            if let Some(profile) = fits(mid) {
                best = Some(profile);
                low = mid + 1;
            } else {
                high = mid - 1;
            }
        }
        best.ok_or(GridError::Capacity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct TileKey {
    view: ViewKey,
    grid: u8,
    cell: GridCell,
    layer: LayerKind,
    bounds: TileBounds,
    lod: u8,
    max_records: u32,
}

const TILE_PIXEL_SIZE: u32 = 512;

impl TileKey {
    fn min_area(self) -> Option<u64> {
        if self.lod < 2
            || !matches!(
                self.layer,
                LayerKind::Pins
                    | LayerKind::PowerPins
                    | LayerKind::CellObstructions
                    | LayerKind::Vias
                    | LayerKind::Routes
                    | LayerKind::Blockages
            )
        {
            return Some(0);
        }
        let span = 1_u64.checked_shl(u32::from(self.cell.level))?;
        let dbu_per_point = span.div_ceil(u64::from(TILE_PIXEL_SIZE));
        dbu_per_point.checked_mul(dbu_per_point)
    }
}

fn demanded_keys(
    view: ViewKey,
    rect: Rect,
    scale: f64,
    layers: &[LayerKind],
    max_records: u32,
    capacity: usize,
) -> Result<Vec<TileKey>, GridError> {
    if max_records == 0 || layers.is_empty() {
        return Err(GridError::InvalidBounds);
    }
    for (index, layer) in layers.iter().enumerate() {
        if layers[..index].contains(layer) {
            return Err(GridError::InvalidBounds);
        }
    }
    let aggregate =
        |layer: LayerKind| !matches!(layer, LayerKind::Die | LayerKind::Core | LayerKind::Labels);
    let per_cell = layers
        .len()
        .checked_add(layers.iter().filter(|layer| aggregate(**layer)).count())
        .ok_or(GridError::Capacity)?;
    let cells = TileGrid::cover(rect, TileGrid::level(scale)?, capacity / per_cell)?;
    let count = cells
        .len()
        .checked_mul(per_cell)
        .ok_or(GridError::Capacity)?;
    let mut keys = Vec::new();
    keys.try_reserve_exact(count)
        .map_err(|_| GridError::Capacity)?;
    let mut add = |layer, lod| {
        for cell in cells.iter().copied() {
            keys.push(TileKey {
                view,
                grid: 1,
                cell,
                layer,
                bounds: TileBounds::Source,
                lod,
                max_records,
            });
        }
    };
    for layer in layers.iter().copied().filter(|layer| aggregate(*layer)) {
        add(layer, 1);
    }
    for layer in layers
        .iter()
        .copied()
        .filter(|layer| *layer != LayerKind::Labels)
    {
        add(layer, 2);
    }
    if layers.contains(&LayerKind::Labels) {
        add(LayerKind::Labels, 3);
    }
    Ok(keys)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Completeness {
    Exact,
    Aggregate,
    CapPartial,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Availability {
    Available,
    Partial,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Coverage {
    completeness: Completeness,
    availability: Availability,
}
impl Coverage {
    fn classify(lod: u8, truncated: bool, unavailable: Option<&LayerUnavailable>) -> Self {
        let completeness = if truncated {
            Completeness::CapPartial
        } else if lod < 2 {
            Completeness::Aggregate
        } else {
            Completeness::Exact
        };
        let availability = match unavailable {
            Some(reason) if reason.partial => Availability::Partial,
            Some(_) => Availability::Unavailable,
            None => Availability::Available,
        };
        Self {
            completeness,
            availability,
        }
    }
}

struct TileCache {
    authority: DisplayRequest,
    entries: lru::LruCache<TileKey, Scene>,
}
impl TileCache {
    fn new(authority: DisplayRequest, capacity: std::num::NonZeroUsize) -> Self {
        Self {
            authority,
            entries: lru::LruCache::new(capacity),
        }
    }
    fn insert(&mut self, key: TileKey, scene: Scene) {
        if key.view == self.authority.key && scene.key() == self.authority.key {
            self.entries.put(key, scene);
        }
    }
    fn get(&mut self, authority: DisplayRequest, key: &TileKey) -> Option<Scene> {
        if authority != self.authority || key.view != authority.key {
            return None;
        }
        self.entries.get(key).cloned()
    }
}

struct TileScheduler {
    authority: DisplayRequest,
    capacity: usize,
    wanted: Vec<TileKey>,
    roots: Vec<TileKey>,
    splits: std::collections::HashSet<TileKey>,
    pending: Option<TileKey>,
    cache: TileCache,
    terminal: std::collections::HashSet<TileKey>,
    // Destroy every owned collection before refunding their prepaid backing.
    bookkeeping: Option<sc_view::client::CallerCredit>,
}
#[expect(
    clippy::struct_excessive_bools,
    reason = "coverage, source availability and display authority are independent states"
)]
pub(super) struct StableTiles {
    authority: DisplayRequest,
    scheduler: TileScheduler,
    catalog: Option<
        sc_view::cache::ReplyHandle<
            sc_view::response::QueryResult<sc_view::response::TileMetadata>,
        >,
    >,
    cells: Vec<GridCell>,
    layers: Vec<LayerKind>,
    pub(super) cover: Option<sc_render::SceneCover>,
    pub(super) detail_complete: bool,
    pub(super) incomplete: bool,
    pub(super) source_partial: bool,
    pub(super) current_ready: bool,
    displayed: bool,
    interest_rejected: bool,
    index_budget_blocked: bool,
    interest_bounds: Option<Rect>,
    pub(super) pending: Option<(sc_view::RequestId, TileKey)>,
    max_records: u32,
    cover_capacity: usize,
    requests: u64,
    evictions: u64,
    retirements: u64,
    interest_generation: u64,
    #[cfg(feature = "review-metrics")]
    review: Option<sc_view::client::ReviewRecorder>,
}
impl StableTiles {
    pub(super) fn new(
        client: &mut sc_view::client::Client,
        authority: DisplayRequest,
        screen: egui::Rect,
    ) -> Result<Self, GridError> {
        if !screen.is_finite() || screen.width() <= 0.0 || screen.height() <= 0.0 {
            return Err(GridError::InvalidBounds);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "finite positive screen extent is checked against usize range"
        )]
        let axis = |size: f32| -> Result<usize, GridError> {
            let tiles = (f64::from(size) / f64::from(TILE_PIXEL_SIZE)).ceil();
            if tiles > (usize::MAX - 1) as f64 {
                return Err(GridError::Capacity);
            }
            Ok((tiles as usize) + 1)
        };
        let cells = axis(screen.width())?
            .checked_mul(axis(screen.height())?)
            .ok_or(GridError::Capacity)?;
        let regions = cells
            .checked_mul(LayerKind::COUNT)
            .and_then(|n| n.checked_mul(2))
            .ok_or(GridError::Capacity)?;
        let (profile, credit, cache_capacity) = install_profile(client, regions)?;
        let cache_capacity =
            std::num::NonZeroUsize::new(cache_capacity).ok_or(GridError::Capacity)?;
        let scheduler = TileScheduler {
            authority,
            capacity: regions,
            wanted: Vec::new(),
            roots: Vec::new(),
            splits: std::collections::HashSet::new(),
            pending: None,
            cache: TileCache::new(authority, cache_capacity),
            terminal: std::collections::HashSet::new(),
            bookkeeping: Some(credit),
        };
        Ok(Self {
            authority,
            scheduler,
            catalog: None,
            cells: Vec::new(),
            layers: Vec::new(),
            cover: None,
            detail_complete: false,
            incomplete: false,
            source_partial: false,
            current_ready: false,
            displayed: false,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: profile.max_records,
            cover_capacity: regions,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 0,
            #[cfg(feature = "review-metrics")]
            review: Some(client.review_recorder()),
        })
    }
    pub(super) fn sibling(&self, authority: DisplayRequest) -> Self {
        let capacity = self.scheduler.cache.entries.cap();
        let mut scheduler = TileScheduler::new(authority, capacity);
        scheduler.capacity = self.scheduler.capacity;
        Self {
            authority,
            scheduler,
            catalog: None,
            cells: Vec::new(),
            layers: Vec::new(),
            cover: None,
            detail_complete: false,
            incomplete: false,
            source_partial: false,
            current_ready: false,
            displayed: false,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: self.max_records,
            cover_capacity: self.cover_capacity,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 0,
            #[cfg(feature = "review-metrics")]
            review: self.review.clone(),
        }
    }
    pub(super) fn transfer_bookkeeping_to(&mut self, next: &mut Self) {
        next.scheduler.bookkeeping = self.scheduler.bookkeeping.take();
    }
    pub(super) fn interest(
        &mut self,
        bounds: Rect,
        scale: f64,
        layers: &[LayerKind],
    ) -> Result<(), GridError> {
        let changed = self.interest_bounds != Some(bounds) || self.layers != layers;
        let result = self.update_interest(bounds, scale, layers);
        if result.is_ok() {
            self.interest_bounds = Some(bounds);
            if changed && self.index_budget_blocked {
                self.index_budget_blocked = false;
                self.incomplete = false;
            }
        }
        self.interest_rejected = result.is_err();
        if self.interest_rejected {
            self.incomplete = true;
            self.current_ready = false;
        }
        result
    }
    fn update_interest(
        &mut self,
        bounds: Rect,
        scale: f64,
        layers: &[LayerKind],
    ) -> Result<(), GridError> {
        if layers.is_empty() {
            if self.layers.is_empty() && self.current_ready && !self.interest_rejected {
                return Ok(());
            }
            self.interest_generation = self
                .interest_generation
                .checked_add(1)
                .ok_or(GridError::Capacity)?;
            self.scheduler.set_visible(Vec::new())?;
            self.cells.clear();
            self.layers.clear();
            self.cover = Some(
                sc_render::SceneCover::new(self.authority.key, Vec::new())
                    .map_err(|_| GridError::InvalidBounds)?,
            );
            self.detail_complete = true;
            self.current_ready = true;
            self.incomplete = false;
            self.source_partial = false;
            return Ok(());
        }
        let keys = demanded_keys(
            self.authority.key,
            bounds,
            scale,
            layers,
            self.max_records,
            self.scheduler.capacity,
        )?;
        if self.scheduler.roots == keys && !self.interest_rejected {
            return Ok(());
        }
        #[cfg(feature = "review-metrics")]
        let _timer = self
            .review
            .as_ref()
            .map(sc_view::client::ReviewRecorder::cover_timer);
        #[cfg(feature = "review-metrics")]
        if let Some(review) = &self.review {
            let hits = keys
                .iter()
                .filter(|key| self.scheduler.cache.entries.peek(key).is_some())
                .count();
            review.add_cache_hits(u64::try_from(hits).unwrap_or(u64::MAX));
        }
        self.interest_generation = self
            .interest_generation
            .checked_add(1)
            .ok_or(GridError::Capacity)?;
        let cells = TileGrid::cover(bounds, TileGrid::level(scale)?, self.scheduler.capacity)?;
        self.scheduler.set_visible(keys)?;
        self.cells = cells;
        self.layers = layers.to_vec();
        self.detail_complete = false;
        self.incomplete = false;
        self.current_ready = false;
        let _ = self.rebuild_cover();
        Ok(())
    }
    pub(super) fn submit_next(
        &mut self,
        client: &mut sc_view::client::Client,
    ) -> Result<(), sc_view::error::ViewError> {
        if self.pending.is_some() {
            return Ok(());
        }
        let Some(key) = self.next_work() else {
            return Ok(());
        };
        let rect = TileGrid::bounds(key.cell).map_err(|_| {
            sc_view::error::ViewError::new(
                sc_view::error::ErrorKind::InvalidParams,
                "tile bounds unavailable",
            )
        })?;
        let query = sc_view::request::TileQuery {
            min_area: key.min_area().ok_or_else(|| {
                sc_view::error::ViewError::new(
                    sc_view::error::ErrorKind::InvalidParams,
                    "tile detail cutoff overflow",
                )
            })?,
            lease: self.authority.lease,
            key: key.view,
            rect,
            lod: key.lod,
            bounds: key.bounds,
            layers: vec![key.layer],
            max_records: key.max_records,
        };
        match client.submit_view(
            &self.authority,
            &sc_view::request::Request::TileQuery(query),
        ) {
            Ok(id) => {
                self.pending = Some((id, key));
                self.requests = self.requests.saturating_add(1);
                Ok(())
            }
            Err(error) => {
                let failure = if error.kind == sc_view::error::ErrorKind::Busy {
                    WorkFailure::Retry
                } else {
                    WorkFailure::Incomplete
                };
                self.scheduler.fail(key, failure);
                Err(error)
            }
        }
    }
    fn next_work(&mut self) -> Option<TileKey> {
        if self.index_budget_blocked {
            None
        } else {
            self.scheduler.next()
        }
    }
    pub(super) fn failed_with_error(
        &mut self,
        request: sc_view::RequestId,
        error: &sc_view::error::ViewError,
    ) {
        let Some((id, key)) = self.pending else {
            return;
        };
        if id != request {
            return;
        }
        let index_budget = error.kind == sc_view::error::ErrorKind::ResourceExhausted
            && error.message == "view byte budget exhausted";
        if index_budget
            || matches!(
                error.kind,
                sc_view::error::ErrorKind::Busy | sc_view::error::ErrorKind::Cancelled
            )
        {
            self.scheduler.fail(key, WorkFailure::Retry);
            self.pending = None;
            if index_budget {
                self.index_budget_blocked = true;
                self.incomplete = true;
            }
        } else {
            self.failed(request);
        }
    }
    pub(super) fn owns(&self, request: sc_view::RequestId) -> bool {
        self.pending.is_some_and(|(id, _)| id == request)
    }
    pub(super) fn settled(&self) -> bool {
        self.current_ready
            && self.pending.is_none()
            && self
                .scheduler
                .wanted
                .iter()
                .all(|key| self.scheduler.fulfilled(key))
    }
    pub(super) fn request_count(&self) -> u64 {
        self.requests
    }
    pub(super) fn status_geometry_ready(&self) -> bool {
        self.current_ready
            && self.cover.as_ref().is_some_and(|cover| {
                cover.regions().iter().all(|region| {
                    !matches!(
                        region.layer,
                        LayerKind::Rows
                            | LayerKind::Pins
                            | LayerKind::Routes
                            | LayerKind::Vias
                            | LayerKind::PowerPins
                            | LayerKind::CellObstructions
                    ) || region.scene.lod() >= 2
                })
            })
    }
    pub(super) fn status(&self) -> &'static str {
        if self.incomplete {
            "Ready · geometry incomplete"
        } else if !self.status_geometry_ready() {
            if self.source_partial {
                "Loading geometry detail… · some layers unavailable"
            } else {
                "Loading geometry detail…"
            }
        } else if self.source_partial {
            "Ready · some layers unavailable"
        } else {
            "Ready · local checkpoint"
        }
    }
    pub(super) fn interest_generation(&self) -> u64 {
        self.interest_generation
    }
    pub(super) fn region_capacity(&self) -> usize {
        self.cover_capacity
    }
    pub(super) fn record_limit(&self) -> u32 {
        self.max_records
    }
    pub(super) fn review_work(&self) -> super::ReviewTileWork {
        super::ReviewTileWork {
            roots: self.scheduler.roots.len(),
            wanted: self.scheduler.wanted.len(),
            cached: self.scheduler.cache.entries.len(),
            terminal: self.scheduler.terminal.len(),
            scheduler_pending: self.scheduler.pending.is_some(),
            interest_rejected: self.interest_rejected,
            index_budget_blocked: self.index_budget_blocked,
        }
    }
    pub(super) fn mark_displayed(&mut self) {
        self.displayed = true;
    }
    #[cfg(test)]
    pub(super) fn eviction_count(&self) -> u64 {
        self.evictions
    }
    #[cfg(test)]
    pub(super) fn cache_slots(&self) -> (usize, usize) {
        (
            self.scheduler.cache.entries.len(),
            self.scheduler.cache.entries.cap().get(),
        )
    }
    #[cfg(test)]
    pub(super) fn retirements(&self) -> u64 {
        self.retirements
    }
    #[cfg(test)]
    pub(super) fn retain_only_cover_entries(&mut self) {
        let owners: std::collections::HashSet<_> = self
            .cover
            .as_ref()
            .into_iter()
            .flat_map(sc_render::SceneCover::regions)
            .map(|region| region.scene.owner_id())
            .collect();
        let remove: Vec<_> = self
            .scheduler
            .cache
            .entries
            .iter()
            .filter_map(|(key, scene)| (!owners.contains(&scene.owner_id())).then_some(*key))
            .collect();
        for key in remove {
            self.scheduler.cache.entries.pop(&key);
        }
    }
    #[cfg(test)]
    pub(super) fn progress(&self) -> String {
        format!(
            "requests={} wanted={} cached={} terminal={} pending={:?} ready={} incomplete={}",
            self.requests,
            self.scheduler.wanted.len(),
            self.scheduler.cache.entries.len(),
            self.scheduler.terminal.len(),
            self.pending,
            self.current_ready,
            self.incomplete
        )
    }
    pub(super) fn representative(&mut self) -> Option<Scene> {
        self.scheduler
            .wanted
            .iter()
            .find_map(|key| self.scheduler.cache.get(self.authority, key))
    }
    fn rebuild_cover(&mut self) -> Result<(), GridError> {
        let fallback = self.displayed.then_some(self.cover.as_ref()).flatten();
        let proposal = compose_cover(
            &mut self.scheduler.cache,
            self.authority,
            &self.scheduler.wanted,
            &self.cells,
            &self.layers,
            self.cover_capacity,
            !self.displayed,
            fallback,
        );
        if matches!(proposal, Err(GridError::Capacity)) {
            self.incomplete = true;
        }
        let (cover, detail_complete, full, _) = proposal?;
        self.source_partial = cover_has_source_gaps(&cover);
        self.cover = Some(cover);
        self.detail_complete = detail_complete;
        self.current_ready = full;
        if full && detail_complete && !self.interest_rejected {
            self.incomplete = false;
        }
        Ok(())
    }
    pub(super) fn failed(&mut self, request: sc_view::RequestId) {
        if let Some((id, key)) = self.pending.take() {
            if id == request {
                self.scheduler.fail(key, WorkFailure::Incomplete);
                self.incomplete = true;
            } else {
                self.pending = Some((id, key));
            }
        }
    }
    fn evict_unpinned(
        &mut self,
        client: &sc_view::client::Client,
        exclude: Option<TileKey>,
        protect_wanted: bool,
    ) -> bool {
        let wanted = &self.scheduler.wanted;
        let mut protected = std::collections::HashSet::new();
        if protected.try_reserve(wanted.len()).is_err() {
            return false;
        }
        for key in wanted.iter().filter(|key| key.lod >= 2) {
            if let Some(scene) = self.scheduler.cache.entries.peek(key) {
                protected.insert(scene.owner_id());
            }
        }
        let victim = self
            .scheduler
            .cache
            .entries
            .iter_mut()
            .rev()
            .find_map(|(key, scene)| {
                (Some(*key) != exclude
                    && !protected.contains(&scene.owner_id())
                    && (!protect_wanted || !wanted.contains(key))
                    && client.tile_has_reclaimable_credit(scene.tile_handle_mut()))
                .then_some(*key)
            });
        if let Some(victim) = victim {
            drop(self.scheduler.cache.entries.pop(&victim));
            self.evictions = self.evictions.saturating_add(1);
            true
        } else {
            false
        }
    }
    pub(super) fn evict_reclaimable(&mut self, client: &sc_view::client::Client) -> bool {
        self.evict_unpinned(client, None, false)
    }
    pub(super) fn complete(
        &mut self,
        client: &mut sc_view::client::Client,
        request: sc_view::RequestId,
        reply: sc_view::cache::ReplyHandle<sc_view::client::TileReply>,
        mut incumbent: Option<&mut Self>,
        mut displayed: Option<(&mut Option<sc_render::SceneCover>, &mut Option<Scene>)>,
    ) -> Option<Scene> {
        #[cfg(feature = "review-metrics")]
        let _timer = self
            .review
            .as_ref()
            .map(sc_view::client::ReviewRecorder::cover_timer);
        let (id, key) = self.pending.take()?;
        if id != request {
            self.pending = Some((id, key));
            return None;
        }
        let displayed_scene = displayed.as_ref().and_then(|(cover, single)| {
            single.as_ref().or_else(|| {
                cover
                    .as_ref()
                    .and_then(|cover| cover.regions().first().map(|region| &region.scene))
            })
        });
        let scene = self.accept_scene(client, request, key, reply, displayed_scene)?;
        if self.catalog.is_none() {
            self.catalog = Some(scene.metadata_handle().clone());
        }
        if !self.scheduler.complete(self.authority, key, scene.clone()) {
            return None;
        }
        let proposal = self.propose_cover();
        let mut display_copy = proposal
            .as_ref()
            .and_then(|(cover, _, _, _)| displayed.as_ref().map(|_| cover.clone()));
        loop {
            match client.finish_tile_pooled(request) {
                Ok(()) => break,
                Err(error) if error.kind == sc_view::error::ErrorKind::ResourceExhausted => {}
                Err(_) => {
                    self.scheduler.cache.entries.pop(&key);
                    self.incomplete = true;
                    return None;
                }
            }
            let reclaimed = incumbent
                .as_deref_mut()
                .is_some_and(|old| old.evict_unpinned(client, None, false))
                || self.evict_unpinned(client, Some(key), true);
            if !reclaimed {
                let settled = if let (Some((cover, _, _, _)), Some((display, representative))) =
                    (proposal.as_ref(), displayed.as_mut())
                {
                    self.displayed
                        && settle_replacing_internal_aliases(
                            client,
                            request,
                            &mut self.scheduler.cache,
                            &self.scheduler.wanted,
                            &mut self.cover,
                            display,
                            representative,
                            cover,
                            &scene,
                        )
                } else {
                    false
                };
                if settled {
                    self.retirements = self.retirements.saturating_add(1);
                    break;
                }
                self.scheduler.cache.entries.pop(&key);
                if self.scheduler.terminal.try_reserve(1).is_ok() {
                    self.scheduler.terminal.insert(key);
                }
                self.incomplete = true;
                return None;
            }
        }
        if let Some((cover, detail_complete, full, _)) = proposal {
            self.source_partial = cover_has_source_gaps(&cover);
            self.cover = Some(cover);
            self.detail_complete = detail_complete;
            self.current_ready = full;
            if full && detail_complete && !self.interest_rejected {
                self.incomplete = false;
            }
            if let Some((display, _)) = displayed {
                *display = display_copy.take();
            }
        }
        Some(scene)
    }
    fn propose_cover(&mut self) -> Option<(sc_render::SceneCover, bool, bool, usize)> {
        if self.interest_rejected {
            None
        } else {
            match compose_cover(
                &mut self.scheduler.cache,
                self.authority,
                &self.scheduler.wanted,
                &self.cells,
                &self.layers,
                self.cover_capacity,
                !self.displayed,
                self.displayed.then_some(self.cover.as_ref()).flatten(),
            ) {
                Ok(cover) => Some(cover),
                Err(GridError::Incomplete) => None,
                Err(_) => {
                    self.incomplete = true;
                    None
                }
            }
        }
    }
    fn accept_scene(
        &mut self,
        client: &mut sc_view::client::Client,
        request: sc_view::RequestId,
        key: TileKey,
        reply: sc_view::cache::ReplyHandle<sc_view::client::TileReply>,
        displayed: Option<&Scene>,
    ) -> Option<Scene> {
        let Ok(scene) = Scene::from_tile(self.authority.key, reply) else {
            self.scheduler.fail(key, WorkFailure::Incomplete);
            self.incomplete = true;
            let _ = client.finish_tile_pooled(request);
            return None;
        };
        if self.catalog.as_ref().is_some_and(|catalog| {
            catalog.data.technology_layers != scene.metadata().data.technology_layers
        }) || displayed.is_some_and(|old| {
            old.key() == scene.key()
                && old.metadata().data.technology_layers != scene.metadata().data.technology_layers
        }) {
            self.scheduler.fail(key, WorkFailure::Incomplete);
            self.incomplete = true;
            let _ = client.finish_tile_pooled(request);
            return None;
        }
        let coverage = Coverage::classify(
            key.lod,
            scene.metadata().truncated,
            scene
                .metadata()
                .data
                .unavailable_layers
                .iter()
                .find(|item| item.layer == key.layer),
        );
        if coverage.completeness == Completeness::CapPartial {
            drop(scene);
            let _ = client.finish_tile_pooled(request);
            self.scheduler.capped(key);
            self.incomplete |= self.scheduler.terminal.contains(&key);
            return None;
        }
        Some(scene)
    }
}
struct LayerCover {
    regions: Vec<sc_render::CoverRegion>,
    detail_complete: bool,
    has_aggregate: bool,
}
fn cover_has_source_gaps(cover: &sc_render::SceneCover) -> bool {
    cover.regions().iter().any(|region| {
        Coverage::classify(
            region.scene.lod(),
            region.scene.metadata().truncated,
            region
                .scene
                .metadata()
                .data
                .unavailable_layers
                .iter()
                .find(|item| item.layer == region.layer),
        )
        .availability
            != Availability::Available
    })
}
struct EscrowSlot<'a> {
    scene: &'a mut Scene,
    restore: Option<sc_render::SceneRestore>,
    handle: Option<sc_view::cache::ReplyHandle<sc_view::client::TileReply>>,
    rank: usize,
    cache_key: Option<&'a TileKey>,
    accepted: bool,
}
fn escrow_scene<'a>(
    scene: &'a mut Scene,
    rank: usize,
    cache_key: Option<&'a TileKey>,
    placeholder: &Scene,
) -> EscrowSlot<'a> {
    let (handle, restore) = std::mem::replace(scene, placeholder.clone()).into_retirement();
    EscrowSlot {
        scene,
        restore: Some(restore),
        handle: Some(handle),
        rank,
        cache_key,
        accepted: false,
    }
}
fn restore_slot(
    slot: &mut EscrowSlot<'_>,
    handle: sc_view::cache::ReplyHandle<sc_view::client::TileReply>,
) {
    if let Some(restore) = slot.restore.take() {
        match restore.restore(handle) {
            Ok(scene) => *slot.scene = scene,
            Err((restore, handle)) => {
                slot.restore = Some(restore);
                slot.handle = Some(handle);
            }
        }
    }
}
fn retirement_ranks(
    cache: &TileCache,
    retained: &std::collections::HashSet<sc_render::SceneOwnerId>,
    wanted: &[TileKey],
) -> Result<std::collections::HashMap<sc_render::SceneOwnerId, usize>, GridError> {
    let mut protected = std::collections::HashSet::new();
    protected
        .try_reserve(wanted.len())
        .map_err(|_| GridError::Capacity)?;
    for key in wanted.iter().filter(|key| key.lod >= 2) {
        if let Some(scene) = cache.entries.peek(key) {
            protected.insert(scene.owner_id());
        }
    }
    let mut ranks = std::collections::HashMap::new();
    ranks
        .try_reserve(cache.entries.len())
        .map_err(|_| GridError::Capacity)?;
    for (_, scene) in cache.entries.iter().rev() {
        let owner = scene.owner_id();
        if !retained.contains(&owner) && !protected.contains(&owner) {
            let rank = ranks.len();
            ranks.entry(owner).or_insert(rank);
        }
    }
    Ok(ranks)
}
#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one atomic transaction retains and restores every internally owned alias"
)]
fn settle_replacing_internal_aliases(
    client: &mut sc_view::client::Client,
    request: sc_view::RequestId,
    cache: &mut TileCache,
    wanted: &[TileKey],
    internal: &mut Option<sc_render::SceneCover>,
    display: &mut Option<sc_render::SceneCover>,
    representative: &mut Option<Scene>,
    proposal: &sc_render::SceneCover,
    placeholder: &Scene,
) -> bool {
    use std::collections::HashSet;
    let key = placeholder.key();
    if proposal.view_key() != key
        || internal
            .as_ref()
            .is_some_and(|cover| cover.view_key() != key)
        || display
            .as_ref()
            .is_some_and(|cover| cover.view_key() != key)
    {
        return false;
    }
    let mut retained = HashSet::new();
    if retained
        .try_reserve(proposal.regions().len().saturating_add(1))
        .is_err()
    {
        return false;
    }
    retained.extend(
        proposal
            .regions()
            .iter()
            .map(|region| region.scene.owner_id()),
    );
    retained.insert(placeholder.owner_id());
    let Ok(ranks) = retirement_ranks(cache, &retained, wanted) else {
        return false;
    };
    if ranks.is_empty() {
        return false;
    }
    let slots = cache
        .entries
        .len()
        .checked_add(internal.as_ref().map_or(0, |cover| cover.regions().len()))
        .and_then(|n| n.checked_add(display.as_ref().map_or(0, |cover| cover.regions().len())))
        .and_then(|n| n.checked_add(1));
    let Some(slots) = slots else {
        return false;
    };
    let mut saved = Vec::new();
    let mut bag = Vec::new();
    let mut group = Vec::new();
    let mut remove = Vec::new();
    if saved.try_reserve_exact(slots).is_err()
        || bag.try_reserve_exact(slots).is_err()
        || group.try_reserve_exact(slots).is_err()
        || remove.try_reserve_exact(cache.entries.len()).is_err()
        || saved.capacity() > slots.saturating_mul(2)
        || bag.capacity() > slots.saturating_mul(2)
        || group.capacity() > slots.saturating_mul(2)
        || remove.capacity() > cache.entries.len().saturating_mul(2)
    {
        return false;
    }
    let mut internal_parts = internal.take().map(sc_render::SceneCover::into_parts);
    let mut display_parts = display.take().map(sc_render::SceneCover::into_parts);
    for (key, scene) in &mut cache.entries {
        if let Some(&rank) = ranks.get(&scene.owner_id()) {
            saved.push(escrow_scene(scene, rank, Some(key), placeholder));
        }
    }
    for parts in [&mut internal_parts, &mut display_parts]
        .into_iter()
        .flatten()
    {
        for scene in parts.scenes_mut() {
            if let Some(&rank) = ranks.get(&scene.owner_id()) {
                saved.push(escrow_scene(scene, rank, None, placeholder));
            }
        }
    }
    if let Some(scene) = representative.as_mut()
        && let Some(&rank) = ranks.get(&scene.owner_id())
    {
        saved.push(escrow_scene(scene, rank, None, placeholder));
    }
    saved.sort_unstable_by_key(|slot| slot.rank);
    let mut at = 0;
    let mut settled = false;
    while at < saved.len() {
        let mut end = at + 1;
        while end < saved.len() && saved[end].rank == saved[at].rank {
            end += 1;
        }
        for slot in &mut saved[at..end] {
            if let Some(handle) = slot.handle.take() {
                group.push(handle);
            }
        }
        if client.tile_retirements_reclaimable(&group).unwrap_or(false) {
            for slot in &mut saved[at..end] {
                slot.accepted = true;
            }
            bag.append(&mut group);
            match client.finish_tile_with_retirements(request, std::mem::take(&mut bag)) {
                Ok(()) => {
                    settled = true;
                    break;
                }
                Err((returned, _)) => bag = returned,
            }
        } else {
            for (slot, handle) in saved[at..end].iter_mut().zip(group.drain(..)) {
                restore_slot(slot, handle);
            }
        }
        at = end;
    }
    let mut returned = bag.into_iter();
    for slot in &mut saved {
        if settled && slot.accepted {
            if let Some(key) = slot.cache_key {
                remove.push(*key);
            }
            continue;
        }
        let handle = if slot.accepted {
            returned.next()
        } else {
            slot.handle.take()
        };
        if let Some(handle) = handle {
            restore_slot(slot, handle);
        }
    }
    drop(saved);
    if settled {
        for key in remove {
            cache.entries.pop(&key);
        }
    }
    *internal = internal_parts.and_then(|parts| parts.restore().ok());
    *display = display_parts.and_then(|parts| parts.restore().ok());
    settled
}
#[cfg(test)]
fn coherent_cover(
    cache: &mut TileCache,
    authority: DisplayRequest,
    keys: &[TileKey],
    cells: &[GridCell],
    layers: &[LayerKind],
    capacity: usize,
) -> Result<(sc_render::SceneCover, bool), GridError> {
    compose_cover(cache, authority, keys, cells, layers, capacity, true, None)
        .map(|(cover, detail, _, _)| (cover, detail))
}
#[expect(
    clippy::too_many_arguments,
    reason = "the bounded cover combines one authority, interest and fallback"
)]
fn compose_cover(
    cache: &mut TileCache,
    authority: DisplayRequest,
    keys: &[TileKey],
    cells: &[GridCell],
    layers: &[LayerKind],
    capacity: usize,
    require_full: bool,
    fallback: Option<&sc_render::SceneCover>,
) -> Result<(sc_render::SceneCover, bool, bool, usize), GridError> {
    if cells.is_empty() || layers.is_empty() {
        return Err(GridError::InvalidBounds);
    }
    let mut regions = Vec::new();
    let bound = cells
        .len()
        .checked_mul(layers.len())
        .ok_or(GridError::Capacity)?;
    regions
        .try_reserve_exact(bound.min(capacity))
        .map_err(|_| GridError::Capacity)?;
    let mut detail_complete = true;
    let mut full = true;
    let mut deferred_layers = Vec::new();
    deferred_layers
        .try_reserve_exact(layers.len())
        .map_err(|_| GridError::Capacity)?;
    for &layer in layers {
        let desired = if layer == LayerKind::Labels { 3 } else { 2 };
        let template = keys
            .iter()
            .copied()
            .find(|key| key.layer == layer && key.lod == desired)
            .ok_or(GridError::InvalidBounds)?;
        let mut layer_cells = Vec::new();
        layer_cells
            .try_reserve_exact(keys.len())
            .map_err(|_| GridError::Capacity)?;
        layer_cells.extend(
            keys.iter()
                .filter(|key| key.layer == layer && key.lod == desired)
                .map(|key| key.cell),
        );
        let mixed_levels = layer_cells.iter().any(|cell| cell.level != cells[0].level);
        let layer_cover = compose_layer(cache, authority, template, &layer_cells, capacity)?;
        let preserve_source = matches!(
            layer,
            LayerKind::Rows
                | LayerKind::Pins
                | LayerKind::Routes
                | LayerKind::Vias
                | LayerKind::PowerPins
                | LayerKind::CellObstructions
        ) && layer_cover.has_aggregate
            && fallback.is_some_and(|old| {
                old.regions()
                    .iter()
                    .any(|region| region.layer == layer && region.scene.lod() >= 2)
            });
        if fallback.is_some()
            && (preserve_source || mixed_levels && layer_cover.regions.len() != layer_cells.len())
        {
            deferred_layers.push(layer);
        }
        if layer != LayerKind::Labels && layer_cover.regions.len() != layer_cells.len() {
            full = false;
            if require_full {
                return Err(GridError::Incomplete);
            }
        }
        if regions
            .len()
            .checked_add(layer_cover.regions.len())
            .ok_or(GridError::Capacity)?
            > capacity
        {
            return Err(GridError::Capacity);
        }
        detail_complete &= layer_cover.detail_complete;
        regions.extend(layer_cover.regions);
    }
    // Replace each layer independently. A partial child partition keeps its
    // old layer, without preventing completed geometry in other layers.
    regions.retain(|region| !deferred_layers.contains(&region.layer));
    let new_count = regions.len();
    if let Some(old) = fallback {
        retain_fallback_regions(&mut regions, old, authority.key, cells, layers, capacity)?;
    }
    let count = regions.len();
    let cover =
        sc_render::SceneCover::new(authority.key, regions).map_err(|_| GridError::InvalidBounds)?;
    full &= deferred_layers_covered(&cover, cells, &deferred_layers)?;
    Ok((
        cover,
        detail_complete && full && count == new_count,
        full,
        count,
    ))
}

// Each existing cover is a validated disjoint partition. Both loops are bounded
// by the admitted visible-region capacity and allocate no additional backing.
fn deferred_layers_covered(
    cover: &sc_render::SceneCover,
    cells: &[GridCell],
    layers: &[LayerKind],
) -> Result<bool, GridError> {
    for &layer in layers.iter().filter(|layer| **layer != LayerKind::Labels) {
        for &cell in cells {
            let target = TileGrid::bounds(cell)?;
            let area = |lo: i32, hi: i32| {
                u128::try_from(i64::from(hi) - i64::from(lo)).map_err(|_| GridError::InvalidBounds)
            };
            let target_area = area(target.lo.x, target.hi.x)? * area(target.lo.y, target.hi.y)?;
            let mut covered = 0_u128;
            for region in cover
                .regions()
                .iter()
                .filter(|region| region.layer == layer)
            {
                // Coarse pin/row unions are intentionally not painted and do
                // not establish truthful retained-source coverage.
                if matches!(
                    layer,
                    LayerKind::Pins
                        | LayerKind::Rows
                        | LayerKind::Routes
                        | LayerKind::Vias
                        | LayerKind::PowerPins
                        | LayerKind::CellObstructions
                ) && region.scene.lod() < 2
                {
                    continue;
                }
                let bounds = TileGrid::bounds(cell_from_clip(region.clip)?)?;
                let lo_x = bounds.lo.x.max(target.lo.x);
                let lo_y = bounds.lo.y.max(target.lo.y);
                let hi_x = bounds.hi.x.min(target.hi.x);
                let hi_y = bounds.hi.y.min(target.hi.y);
                if lo_x < hi_x && lo_y < hi_y {
                    covered = covered
                        .checked_add(area(lo_x, hi_x)? * area(lo_y, hi_y)?)
                        .ok_or(GridError::Capacity)?;
                }
            }
            if covered != target_area {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "finite integral source coordinates and power-of-two span are checked before conversion"
)]
fn cell_from_clip(clip: sc_render::Rect) -> Result<GridCell, GridError> {
    let x1 = clip.x + clip.width;
    let y1 = clip.y + clip.height;
    let valid = |value: f64| {
        value.is_finite()
            && value.fract() == 0.0
            && value >= f64::from(i32::MIN)
            && value <= f64::from(i32::MAX)
    };
    if ![clip.x, clip.y, x1, y1].into_iter().all(valid) || clip.width <= 0.0 || clip.height <= 0.0 {
        return Err(GridError::InvalidBounds);
    }
    let (x0, y0, x1, y1) = (clip.x as i64, clip.y as i64, x1 as i64, y1 as i64);
    let span = u64::try_from((x1 - x0).max(y1 - y0))
        .map_err(|_| GridError::InvalidBounds)?
        .checked_next_power_of_two()
        .ok_or(GridError::InvalidBounds)?;
    let level = u8::try_from(span.trailing_zeros()).map_err(|_| GridError::InvalidBounds)?;
    if level > 32 {
        return Err(GridError::InvalidBounds);
    }
    let span = i64::try_from(span).map_err(|_| GridError::InvalidBounds)?;
    let cell = GridCell {
        level,
        x: x0.div_euclid(span),
        y: y0.div_euclid(span),
    };
    let bounds = TileGrid::bounds(cell)?;
    if i64::from(bounds.lo.x) != x0
        || i64::from(bounds.lo.y) != y0
        || i64::from(bounds.hi.x) != x1
        || i64::from(bounds.hi.y) != y1
    {
        return Err(GridError::InvalidBounds);
    }
    Ok(cell)
}
fn retain_fallback_regions(
    regions: &mut Vec<sc_render::CoverRegion>,
    old: &sc_render::SceneCover,
    authority: ViewKey,
    cells: &[GridCell],
    layers: &[LayerKind],
    capacity: usize,
) -> Result<(), GridError> {
    use std::collections::{HashMap, HashSet};
    if old.view_key() != authority {
        return Err(GridError::Stale);
    }
    let level = cells.first().ok_or(GridError::InvalidBounds)?.level;
    let mut targets = HashSet::new();
    targets
        .try_reserve(cells.len())
        .map_err(|_| GridError::Capacity)?;
    targets.extend(cells.iter().copied());
    let mut occupied = HashSet::new();
    occupied
        .try_reserve(regions.len())
        .map_err(|_| GridError::Capacity)?;
    for region in regions.iter() {
        let cell = cell_from_clip(region.clip)?;
        let shift = level
            .checked_sub(cell.level)
            .ok_or(GridError::InvalidBounds)?;
        let factor = 1_i64 << shift;
        occupied.insert((
            region.layer,
            GridCell {
                level,
                x: cell.x.div_euclid(factor),
                y: cell.y.div_euclid(factor),
            },
        ));
    }
    let mut old_index = HashMap::new();
    old_index
        .try_reserve(old.regions().len())
        .map_err(|_| GridError::Capacity)?;
    for (index, region) in old.regions().iter().enumerate() {
        if !layers.contains(&region.layer) {
            continue;
        }
        let cell = cell_from_clip(region.clip)?;
        old_index.insert((region.layer, cell), index);
        if cell.level <= level {
            let factor = 1_i64 << (level - cell.level);
            let target = GridCell {
                level,
                x: cell.x.div_euclid(factor),
                y: cell.y.div_euclid(factor),
            };
            if targets.contains(&target) && !occupied.contains(&(region.layer, target)) {
                if regions.len() >= capacity {
                    return Err(GridError::Capacity);
                }
                regions.push(region.clone());
            }
        }
    }
    for &layer in layers {
        for &cell in cells {
            if occupied.contains(&(layer, cell)) {
                continue;
            }
            for ancestor_level in (level + 1)..=32 {
                let factor = 1_i64 << (ancestor_level - level);
                let ancestor = GridCell {
                    level: ancestor_level,
                    x: cell.x.div_euclid(factor),
                    y: cell.y.div_euclid(factor),
                };
                if let Some(&index) = old_index.get(&(layer, ancestor)) {
                    let bounds = TileGrid::bounds(cell)?;
                    let clip = sc_render::Rect {
                        x: f64::from(bounds.lo.x),
                        y: f64::from(bounds.lo.y),
                        width: f64::from(bounds.hi.x) - f64::from(bounds.lo.x),
                        height: f64::from(bounds.hi.y) - f64::from(bounds.lo.y),
                    };
                    if regions.len() >= capacity {
                        return Err(GridError::Capacity);
                    }
                    regions.push(sc_render::CoverRegion {
                        scene: old.regions()[index].scene.clone(),
                        clip,
                        layer,
                    });
                    break;
                }
            }
        }
    }
    Ok(())
}
#[cfg(test)]
fn displayed_partial_cover(
    cache: &mut TileCache,
    authority: DisplayRequest,
    keys: &[TileKey],
    cells: &[GridCell],
    layers: &[LayerKind],
    capacity: usize,
) -> Result<usize, GridError> {
    compose_cover(cache, authority, keys, cells, layers, capacity, false, None)
        .map(|(_, _, _, count)| count)
}
fn exact_ancestor(
    cache: &mut TileCache,
    authority: DisplayRequest,
    template: TileKey,
    mut cell: GridCell,
) -> Option<Scene> {
    let mut requested = template;
    requested.cell = cell;
    requested.lod = if template.layer == LayerKind::Labels {
        3
    } else {
        2
    };
    while cell.level < 32 {
        cell = GridCell {
            level: cell.level + 1,
            x: cell.x.div_euclid(2),
            y: cell.y.div_euclid(2),
        };
        let mut key = template;
        key.cell = cell;
        key.lod = if template.layer == LayerKind::Labels {
            3
        } else {
            2
        };
        if matches!((key.min_area(), requested.min_area()), (Some(parent), Some(child)) if parent <= child)
            && let Some(scene) = cache
                .get(authority, &key)
                .filter(|scene| !scene.metadata().truncated)
        {
            return Some(scene);
        }
    }
    None
}
fn requires_exact_geometry(layer: LayerKind) -> bool {
    matches!(
        layer,
        LayerKind::Pins
            | LayerKind::Routes
            | LayerKind::Vias
            | LayerKind::PowerPins
            | LayerKind::CellObstructions
    )
}
fn compose_layer(
    cache: &mut TileCache,
    authority: DisplayRequest,
    template: TileKey,
    cells: &[GridCell],
    capacity: usize,
) -> Result<LayerCover, GridError> {
    if authority != cache.authority || template.view != authority.key {
        return Err(GridError::Stale);
    }
    if cells.len() > capacity {
        return Err(GridError::Capacity);
    }
    let mut unique = std::collections::HashSet::new();
    unique
        .try_reserve(cells.len())
        .map_err(|_| GridError::Capacity)?;
    for cell in cells {
        if !unique.insert(*cell) {
            return Err(GridError::InvalidBounds);
        }
        TileGrid::bounds(*cell)?;
    }
    let desired_lod = if template.layer == LayerKind::Labels {
        3
    } else {
        2
    };
    let exact = |cache: &mut TileCache, cell: GridCell| {
        let mut key = template;
        key.cell = cell;
        key.lod = desired_lod;
        cache
            .get(authority, &key)
            .filter(|scene| !scene.metadata().truncated)
    };
    let all_exact = cells
        .iter()
        .copied()
        .all(|cell| exact(cache, cell).is_some());
    let pins_wait_for_all = requires_exact_geometry(template.layer) && !all_exact;
    let pin_ancestors_complete = !pins_wait_for_all
        || cells
            .iter()
            .copied()
            .all(|cell| exact_ancestor(cache, authority, template, cell).is_some());
    let mut has_aggregate = false;
    let mut regions = Vec::new();
    regions
        .try_reserve_exact(cells.len())
        .map_err(|_| GridError::Capacity)?;
    for cell in cells.iter().copied() {
        let best_exact = (!pins_wait_for_all).then(|| exact(cache, cell)).flatten();
        let best_exact = best_exact.or_else(|| {
            (template.layer != LayerKind::Labels && pin_ancestors_complete)
                .then(|| exact_ancestor(cache, authority, template, cell))
                .flatten()
        });
        let scene = if best_exact.is_some() || template.layer == LayerKind::Labels {
            best_exact
        } else {
            let mut ancestor = cell;
            loop {
                let mut key = template;
                key.cell = ancestor;
                key.lod = 1;
                if let Some(scene) = cache
                    .get(authority, &key)
                    .filter(|scene| !scene.metadata().truncated)
                {
                    has_aggregate = true;
                    break Some(scene);
                }
                if ancestor.level == 32 {
                    break None;
                }
                ancestor = GridCell {
                    level: ancestor.level + 1,
                    x: ancestor.x.div_euclid(2),
                    y: ancestor.y.div_euclid(2),
                };
            }
        };
        let Some(scene) = scene else {
            continue;
        };
        let bounds = TileGrid::bounds(cell)?;
        let clip = sc_render::Rect {
            x: f64::from(bounds.lo.x),
            y: f64::from(bounds.lo.y),
            width: f64::from(bounds.hi.x) - f64::from(bounds.lo.x),
            height: f64::from(bounds.hi.y) - f64::from(bounds.lo.y),
        };
        regions.push(sc_render::CoverRegion {
            scene,
            clip,
            layer: template.layer,
        });
    }
    Ok(LayerCover {
        regions,
        detail_complete: all_exact,
        has_aggregate,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WorkFailure {
    Retry,
    Incomplete,
}
impl TileScheduler {
    fn fulfilled(&self, key: &TileKey) -> bool {
        if self.terminal.contains(key) || self.cache.entries.peek(key).is_some() {
            return true;
        }
        if key.lod != 1 {
            return false;
        }
        let exact_present = |key: &TileKey| {
            self.cache
                .entries
                .peek(key)
                .is_some_and(|scene| !scene.metadata().truncated)
        };
        if requires_exact_geometry(key.layer) {
            let mut exact = self
                .wanted
                .iter()
                .filter(|candidate| candidate.layer == key.layer && candidate.lod == 2)
                .peekable();
            return exact.peek().is_some() && exact.all(exact_present);
        }
        let mut descendants = self
            .wanted
            .iter()
            .filter(|candidate| {
                if candidate.lod != 2
                    || candidate.layer != key.layer
                    || candidate.view != key.view
                    || candidate.grid != key.grid
                    || candidate.bounds != key.bounds
                    || candidate.max_records != key.max_records
                {
                    return false;
                }
                let Some(shift) = key.cell.level.checked_sub(candidate.cell.level) else {
                    return false;
                };
                let factor = 1_i64 << shift;
                candidate.cell.x.div_euclid(factor) == key.cell.x
                    && candidate.cell.y.div_euclid(factor) == key.cell.y
            })
            .peekable();
        descendants.peek().is_some() && descendants.all(exact_present)
    }
    fn new(authority: DisplayRequest, capacity: std::num::NonZeroUsize) -> Self {
        Self {
            authority,
            capacity: capacity.get(),
            wanted: Vec::new(),
            roots: Vec::new(),
            splits: std::collections::HashSet::new(),
            pending: None,
            cache: TileCache::new(authority, capacity),
            terminal: std::collections::HashSet::new(),
            bookkeeping: None,
        }
    }
    fn set_visible(&mut self, keys: Vec<TileKey>) -> Result<(), GridError> {
        if keys.len() > self.capacity {
            return Err(GridError::Capacity);
        }
        if keys.iter().any(|key| key.view != self.authority.key) {
            return Err(GridError::InvalidBounds);
        }
        let mut keep = std::collections::HashSet::new();
        keep.try_reserve(self.capacity)
            .map_err(|_| GridError::Capacity)?;
        let mut roots = Vec::new();
        roots
            .try_reserve_exact(keys.len())
            .map_err(|_| GridError::Capacity)?;
        roots.extend_from_slice(&keys);
        let previous = std::mem::replace(&mut self.wanted, keys);
        let mut index = 0;
        while index < self.wanted.len() {
            let key = self.wanted[index];
            if self.splits.contains(&key) {
                if let Err(error) = self.replace_with_children(index) {
                    self.wanted = previous;
                    return Err(error);
                }
                continue;
            }
            index += 1;
        }
        keep.extend(self.wanted.iter().copied());
        self.terminal.retain(|key| keep.contains(key));
        self.roots = roots;
        Ok(())
    }
    fn next(&mut self) -> Option<TileKey> {
        if self.pending.is_some() {
            return None;
        }
        for key in self.wanted.iter().copied() {
            if !self.fulfilled(&key) {
                self.pending = Some(key);
                return Some(key);
            }
        }
        None
    }
    fn complete(&mut self, authority: DisplayRequest, key: TileKey, scene: Scene) -> bool {
        if authority != self.authority
            || self.pending != Some(key)
            || key.view != authority.key
            || scene.key() != authority.key
        {
            return false;
        }
        self.pending = None;
        self.cache.insert(key, scene);
        true
    }
    fn replace_with_children(&mut self, index: usize) -> Result<(), GridError> {
        let key = self.wanted[index];
        let level = key.cell.level.checked_sub(1).ok_or(GridError::Capacity)?;
        let x = key.cell.x.checked_mul(2).ok_or(GridError::Capacity)?;
        let y = key.cell.y.checked_mul(2).ok_or(GridError::Capacity)?;
        let mut children = Vec::new();
        children
            .try_reserve_exact(4)
            .map_err(|_| GridError::Capacity)?;
        for dy in 0..2 {
            for dx in 0..2 {
                let cell = GridCell {
                    level,
                    x: x.checked_add(dx).ok_or(GridError::Capacity)?,
                    y: y.checked_add(dy).ok_or(GridError::Capacity)?,
                };
                if TileGrid::bounds(cell).is_ok() {
                    children.push(TileKey { cell, ..key });
                }
            }
        }
        if children.is_empty()
            || self
                .wanted
                .len()
                .checked_sub(1)
                .and_then(|n| n.checked_add(children.len()))
                .is_none_or(|n| n > self.capacity)
        {
            return Err(GridError::Capacity);
        }
        self.wanted
            .try_reserve(children.len().saturating_sub(1))
            .map_err(|_| GridError::Capacity)?;
        self.wanted.splice(index..=index, children);
        Ok(())
    }
    fn capped(&mut self, key: TileKey) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        let Some(index) = self.wanted.iter().position(|candidate| *candidate == key) else {
            self.pending = None;
            return false;
        };
        if key.lod < 2 || self.replace_with_children(index).is_err() {
            return self.fail(key, WorkFailure::Incomplete);
        }
        self.pending = None;
        if self.splits.len() < self.capacity && self.splits.try_reserve(1).is_ok() {
            self.splits.insert(key);
        }
        true
    }
    fn fail(&mut self, key: TileKey, failure: WorkFailure) -> bool {
        if self.pending != Some(key) {
            return false;
        }
        if failure == WorkFailure::Incomplete && self.wanted.contains(&key) {
            if self.terminal.try_reserve(1).is_err() {
                return false;
            }
            self.terminal.insert(key);
        }
        self.pending = None;
        true
    }
}

impl TileGrid {
    fn level(scale: f64) -> Result<u8, GridError> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(GridError::InvalidScale);
        }
        for level in 0..32 {
            if scale * f64::from(1_u32 << level) >= f64::from(TILE_PIXEL_SIZE) {
                return Ok(level);
            }
        }
        Ok(32)
    }

    fn cover(rect: Rect, level: u8, capacity: usize) -> Result<Vec<GridCell>, GridError> {
        if level > 32 || rect.lo.x >= rect.hi.x || rect.lo.y >= rect.hi.y {
            return Err(GridError::InvalidBounds);
        }
        let span = 1_i64 << level;
        let x0 = i64::from(rect.lo.x).div_euclid(span);
        let y0 = i64::from(rect.lo.y).div_euclid(span);
        let x1 = (i64::from(rect.hi.x) - 1).div_euclid(span);
        let y1 = (i64::from(rect.hi.y) - 1).div_euclid(span);
        let count = u128::try_from(x1 - x0 + 1).map_err(|_| GridError::Capacity)?
            * u128::try_from(y1 - y0 + 1).map_err(|_| GridError::Capacity)?;
        if count > u128::try_from(capacity).unwrap_or(u128::MAX) {
            return Err(GridError::Capacity);
        }
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(usize::try_from(count).map_err(|_| GridError::Capacity)?)
            .map_err(|_| GridError::Capacity)?;
        for y in y0..=y1 {
            for x in x0..=x1 {
                cells.push(GridCell { level, x, y });
            }
        }
        Ok(cells)
    }

    fn bounds(cell: GridCell) -> Result<Rect, GridError> {
        if cell.level > 32 {
            return Err(GridError::InvalidBounds);
        }
        let span = 1_i64 << cell.level;
        let axis = |index: i64| {
            let lo = index.checked_mul(span)?;
            let hi = lo.checked_add(span)?;
            let lo = lo.max(i64::from(i32::MIN));
            let hi = hi.min(i64::from(i32::MAX));
            if lo >= hi {
                return None;
            }
            Some((i32::try_from(lo).ok()?, i32::try_from(hi).ok()?))
        };
        let (x0, x1) = axis(cell.x).ok_or(GridError::InvalidBounds)?;
        let (y0, y1) = axis(cell.y).ok_or(GridError::InvalidBounds)?;
        Ok(Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 }))
    }
}

#[cfg(test)]
mod tests {
    fn coarse_scene(key: sc_view::ViewKey) -> sc_render::Scene {
        use sc_view::{
            LeaseId, RequestId,
            client::{ResponseDecoder, ViewReply},
            frame::{Frame, FrameKind, encode_frame},
            limits::Limits,
            request::{Request, TileBounds, TileQuery},
            response::{QueryResult, TileMetadata},
            tile::{Tile, encode_tile},
        };
        let limits = Limits::default();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(1),
                &Request::TileQuery(TileQuery {
                    min_area: 0,
                    lease: LeaseId(1),
                    key,
                    rect: super::super::domain(),
                    lod: 1,
                    bounds: TileBounds::Source,
                    layers: vec![
                        sc_view::request::LayerKind::Pins,
                        sc_view::request::LayerKind::Rows,
                    ],
                    max_records: 1,
                }),
            )
            .unwrap();
        let metadata = QueryResult {
            key,
            data: TileMetadata {
                tile_id: 7,
                unavailable_layers: vec![],
                technology_layers: vec![],
            },
            truncated: false,
            next: None,
        };
        let json =
            serde_json::to_vec(&serde_json::json!({"jsonrpc":"2.0", "id":"1", "result":metadata}))
                .unwrap();
        let frame = |kind, payload| {
            encode_frame(
                &Frame {
                    kind,
                    request_id: 1,
                    payload,
                },
                &limits,
            )
            .unwrap()
        };
        assert!(
            decoder
                .feed(&frame(FrameKind::Json, json))
                .unwrap()
                .is_empty()
        );
        let tile = Tile {
            key,
            tile_id: 7,
            lod: 1,
            records: vec![],
            label_pool: vec![],
        };
        let result = decoder
            .feed(&frame(
                FrameKind::Tile,
                encode_tile(&tile, &limits).unwrap(),
            ))
            .unwrap();
        let Ok(ViewReply::Tile(reply)) = result.into_iter().next().unwrap().1 else {
            panic!("expected coarse tile")
        };
        sc_render::Scene::from_tile(key, reply).unwrap()
    }
    use super::*;
    use sc_view::LeaseId;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }
    fn live_status_with_coarse_rows() -> super::super::Session {
        let mut session = super::super::test_support::live_status_session();
        let authority = session.display.unwrap();
        let exact = TileKey {
            layer: LayerKind::Rows,
            ..key(0)
        };
        let coarse = TileKey { lod: 1, ..exact };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(4).unwrap());
        scheduler.set_visible(vec![exact]).unwrap();
        scheduler.cache.insert(coarse, coarse_scene(authority.key));
        let mut stable = StableTiles {
            authority,
            scheduler,
            catalog: None,
            cells: vec![exact.cell],
            layers: vec![exact.layer],
            cover: None,
            detail_complete: false,
            incomplete: false,
            source_partial: false,
            current_ready: false,
            displayed: true,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: 128,
            cover_capacity: 4,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 1,
            #[cfg(feature = "review-metrics")]
            review: None,
        };
        stable.rebuild_cover().unwrap();
        assert!(stable.current_ready);
        assert!(!stable.detail_complete);
        assert!(!stable.settled());
        assert_eq!(stable.cover.as_ref().unwrap().regions().len(), 1);
        session.cover = stable.cover.clone();
        session.stable = Some(stable);
        session
    }
    fn add_exact_row_ancestor(session: &mut super::super::Session) {
        let stable = session.stable.as_mut().unwrap();
        let parent = TileKey {
            cell: GridCell {
                level: 4,
                x: 0,
                y: 0,
            },
            layer: LayerKind::Rows,
            ..key(0)
        };
        let source = Scene::from_tile(
            parent.view,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        stable.scheduler.cache.insert(parent, source);
        stable.rebuild_cover().unwrap();
        assert!(stable.current_ready);
        assert!(!stable.detail_complete);
        assert!(!stable.settled());
        assert!(
            stable
                .cover
                .as_ref()
                .unwrap()
                .regions()
                .iter()
                .all(|region| region.scene.lod() >= 2)
        );
        session.cover = stable.cover.clone();
    }
    #[test]
    fn checkpoint_status_keeps_coarse_rows_pending_and_exact_ancestor_calm() {
        let mut session = live_status_with_coarse_rows();
        let stable = session.stable.as_mut().unwrap();
        assert_eq!(stable.status(), "Loading geometry detail…");
        stable.source_partial = true;
        assert_eq!(
            stable.status(),
            "Loading geometry detail… · some layers unavailable"
        );
        add_exact_row_ancestor(&mut session);
        let stable = session.stable.as_ref().unwrap();
        assert_eq!(stable.status(), "Ready · local checkpoint");
    }
    #[test]
    fn live_status_keeps_usable_current_cover_calm_during_refinement() {
        let mut session = live_status_with_coarse_rows();
        session.refresh_text();
        assert_eq!(session.status, "Live · up to date · geometry pending");
        session.stable.as_mut().unwrap().source_partial = true;
        session.refresh_text();
        assert_eq!(
            session.status,
            "Live · up to date · geometry pending · some layers unavailable"
        );
        add_exact_row_ancestor(&mut session);
        session.refresh_text();
        assert_eq!(session.status, "Live · up to date");
        session.stable.as_mut().unwrap().source_partial = true;
        session.refresh_text();
        assert_eq!(
            session.status,
            "Live · up to date · some layers unavailable"
        );
        session.stable.as_mut().unwrap().incomplete = true;
        session.refresh_text();
        assert_eq!(
            session.status,
            "Live · up to date · geometry incomplete · some layers unavailable"
        );
        let stable = session.stable.as_mut().unwrap();
        stable.incomplete = false;
        stable
            .interest(rect(-8, 0, 8, 8), 64.0, &[LayerKind::Rows])
            .unwrap();
        assert!(!stable.current_ready);
        assert_eq!(stable.cover.as_ref().unwrap().regions().len(), 1);
        session.refresh_text();
        assert_eq!(session.status, "Live · up to date · geometry pending");
        session.acquiring = Some(sc_view::RequestId(99));
        session.refresh_text();
        assert_eq!(
            session.status,
            "Live · staging accepted data · geometry pending"
        );
        session.scene = None;
        session.refresh_text();
        assert_eq!(session.status, "Live · staging accepted data");
        session.acquiring = None;
        session.refresh_text();
        assert_eq!(session.status, "Live · waiting for accepted data");
    }
    #[test]
    fn physical_cutoff_refines_with_zoom_and_stays_stable_on_pan() {
        let view = super::super::test_support::key();
        let layers = [LayerKind::Pins, LayerKind::Instances];
        let at = |bounds, scale| demanded_keys(view, bounds, scale, &layers, 100, 32).unwrap();
        let first = at(rect(0, 0, 512, 1), 0.25);
        let panned = at(rect(1, 0, 513, 1), 0.25);
        let zoomed = at(rect(0, 0, 512, 1), 0.5);
        let pin = |keys: &[TileKey]| {
            keys.iter()
                .find(|key| key.layer == LayerKind::Pins && key.lod == 2)
                .copied()
                .unwrap()
        };
        assert_eq!(pin(&first), pin(&panned));
        assert_eq!(pin(&first).min_area(), Some(16));
        assert_eq!(pin(&panned).min_area(), Some(16));
        assert_eq!(pin(&zoomed).min_area(), Some(4));
        assert_eq!(
            first
                .iter()
                .find(|key| key.layer == LayerKind::Instances && key.lod == 2)
                .unwrap()
                .min_area(),
            Some(0)
        );
    }

    #[test]
    fn coarse_parent_filtered_at_higher_cutoff_is_not_exact_child() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut child = key(0);
        child.layer = LayerKind::Pins;
        child.lod = 2;
        child.cell.level = 10;
        let mut parent = child;
        parent.cell.level = 11;
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(2).unwrap());
        cache.insert(parent, scene);
        assert!(exact_ancestor(&mut cache, authority, child, child.cell).is_none());
    }

    #[test]
    fn visible_demand_requests_coverage_then_exact_and_labels_at_selected_level() {
        let view = super::super::test_support::key();
        let layers = [
            LayerKind::Die,
            LayerKind::Pins,
            LayerKind::Instances,
            LayerKind::Labels,
        ];
        let keys = demanded_keys(view, rect(-1, 0, 513, 1), 1.0, &layers, 100, 32).unwrap();
        assert_eq!(keys.len(), 18);
        assert!(keys.iter().all(|key| key.cell.level == 9
            && key.view == view
            && key.bounds == TileBounds::Source
            && key.max_records == 100));
        assert!(
            keys[..6]
                .iter()
                .all(|key| key.lod == 1
                    && matches!(key.layer, LayerKind::Pins | LayerKind::Instances))
        );
        assert!(keys[6..15].iter().all(|key| key.lod == 2));
        assert!(
            keys[15..]
                .iter()
                .all(|key| key.layer == LayerKind::Labels && key.lod == 3)
        );
        assert_eq!(
            demanded_keys(view, rect(-1, 0, 513, 1), 1.0, &layers, 100, 17),
            Err(GridError::Capacity)
        );
        assert!(
            demanded_keys(view, rect(-1, 0, 513, 1), 0.5, &layers, 100, 32)
                .unwrap()
                .iter()
                .all(|key| key.cell.level == 10)
        );
    }
    #[test]
    fn full_cover_waits_for_every_geometry_layer_and_keeps_labels_optional() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: super::super::test_support::key(),
        };
        let layers = [LayerKind::Pins, LayerKind::Instances, LayerKind::Labels];
        let rect = rect(0, 0, 1024, 1);
        let cells = TileGrid::cover(rect, 9, 4).unwrap();
        let keys = demanded_keys(authority.key, rect, 1.0, &layers, 100, 16).unwrap();
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(16).unwrap());
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let coarse: Vec<_> = keys.iter().copied().filter(|key| key.lod == 1).collect();
        for key in coarse.iter().skip(1) {
            cache.insert(*key, scene.clone());
        }
        assert!(matches!(
            coherent_cover(&mut cache, authority, &keys, &cells, &layers, 16),
            Err(GridError::Incomplete)
        ));
        cache.insert(coarse[0], scene.clone());
        let (_, complete) =
            coherent_cover(&mut cache, authority, &keys, &cells, &layers, 16).unwrap();
        assert!(
            !complete,
            "coarse cover and absent labels are not exact detail"
        );
        for key in keys.iter().filter(|key| key.lod >= 2) {
            cache.insert(*key, scene.clone());
        }
        let (_, complete) =
            coherent_cover(&mut cache, authority, &keys, &cells, &layers, 16).unwrap();
        assert!(complete);
    }
    #[test]
    fn established_cover_exposes_new_regions_before_all_layers_arrive() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: super::super::test_support::key(),
        };
        let layers = [LayerKind::Instances];
        let rect = rect(0, 0, 1024, 1);
        let cells = TileGrid::cover(rect, 9, 2).unwrap();
        let keys = demanded_keys(authority.key, rect, 1.0, &layers, 100, 4).unwrap();
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(4).unwrap());
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        cache.insert(keys[0], scene.clone());
        assert_eq!(
            displayed_partial_cover(&mut cache, authority, &keys, &cells, &layers, 4).unwrap(),
            1
        );
        cache.insert(keys[1], scene);
        assert_eq!(
            displayed_partial_cover(&mut cache, authority, &keys, &cells, &layers, 4).unwrap(),
            2
        );
    }
    #[test]
    fn zoom_out_retains_finer_incumbent_until_replacement_covers_it() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: super::super::test_support::key(),
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let old = sc_render::SceneCover::new(
            authority.key,
            vec![sc_render::CoverRegion {
                scene: scene.clone(),
                layer: LayerKind::Instances,
                clip: sc_render::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 512.0,
                    height: 512.0,
                },
            }],
        )
        .unwrap();
        let viewport = rect(0, 0, 2048, 512);
        let cells = TileGrid::cover(viewport, 10, 2).unwrap();
        let layers = [LayerKind::Instances];
        let keys = demanded_keys(authority.key, viewport, 0.5, &layers, 100, 4).unwrap();
        let scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(4).unwrap());
        let mut stable = StableTiles {
            authority,
            scheduler,
            catalog: None,
            cells: Vec::new(),
            layers: Vec::new(),
            cover: Some(old.clone()),
            detail_complete: true,
            incomplete: false,
            source_partial: false,
            current_ready: true,
            displayed: true,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: 100,
            cover_capacity: 4,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 0,
            #[cfg(feature = "review-metrics")]
            review: None,
        };
        stable.interest(viewport, 0.5, &layers).unwrap();
        assert_eq!(stable.cover.as_ref().unwrap().regions().len(), 1);
        assert_eq!(
            stable.cover.as_ref().unwrap().regions()[0].clip,
            old.regions()[0].clip
        );
        stable.scheduler.cache.insert(keys[1], scene);
        stable.rebuild_cover().unwrap();
        let partial = stable.cover.as_ref().unwrap();
        assert_eq!(partial.regions().len(), 2);
        assert!(
            partial
                .regions()
                .iter()
                .any(|region| region.clip == old.regions()[0].clip)
        );
        assert_eq!(cells.len(), 2);
        let previous = partial.regions().len();
        assert_eq!(
            stable.interest(rect(0, 0, 1_000_000, 1_000_000), 1.0, &layers),
            Err(GridError::Capacity)
        );
        assert_eq!(stable.cover.as_ref().unwrap().regions().len(), previous);
        assert!(
            stable.incomplete && !stable.current_ready,
            "an oversized resize must retain the cover and report incompleteness"
        );
    }
    #[test]
    fn zoom_in_clips_coarser_incumbent_to_disjoint_demand_cells() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: super::super::test_support::key(),
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let old = sc_render::SceneCover::new(
            authority.key,
            vec![sc_render::CoverRegion {
                scene,
                layer: LayerKind::Instances,
                clip: sc_render::Rect {
                    x: -1024.0,
                    y: -1024.0,
                    width: 1024.0,
                    height: 1024.0,
                },
            }],
        )
        .unwrap();
        let bounds = rect(-1024, -512, 0, 0);
        let mut stable = StableTiles {
            authority,
            scheduler: TileScheduler::new(authority, std::num::NonZeroUsize::new(4).unwrap()),
            catalog: None,
            cells: Vec::new(),
            layers: Vec::new(),
            cover: Some(old),
            detail_complete: true,
            incomplete: false,
            source_partial: false,
            current_ready: true,
            displayed: true,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: 100,
            cover_capacity: 4,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 0,
            #[cfg(feature = "review-metrics")]
            review: None,
        };
        stable
            .interest(bounds, 1.0, &[LayerKind::Instances])
            .unwrap();
        let regions = stable.cover.as_ref().unwrap().regions();
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].clip.width, 512.0);
        assert_eq!(regions[1].clip.width, 512.0);
        assert!(
            !stable.current_ready,
            "old fallback must not claim current coverage is complete"
        );
    }
    #[test]
    fn signed_domain_edge_clips_remain_grid_addressable() {
        for cell in [
            GridCell {
                level: 9,
                x: (i64::from(i32::MAX) - 1).div_euclid(512),
                y: -1,
            },
            GridCell {
                level: 32,
                x: -1,
                y: 0,
            },
        ] {
            let bounds = TileGrid::bounds(cell).unwrap();
            let clip = sc_render::Rect {
                x: f64::from(bounds.lo.x),
                y: f64::from(bounds.lo.y),
                width: f64::from(bounds.hi.x) - f64::from(bounds.lo.x),
                height: f64::from(bounds.hi.y) - f64::from(bounds.lo.y),
            };
            assert_eq!(
                TileGrid::bounds(cell_from_clip(clip).unwrap()).unwrap(),
                bounds
            );
        }
    }

    #[test]
    fn level_uses_screen_profile_and_rejects_invalid_scale() {
        for (scale, level) in [
            (1.0, 9),
            (0.5, 10),
            (2.0, 8),
            (512.0, 0),
            (1024.0, 0),
            (1.0e-20, 32),
        ] {
            assert_eq!(TileGrid::level(scale), Ok(level));
        }
        for scale in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(TileGrid::level(scale), Err(GridError::InvalidScale));
        }
    }

    #[test]
    fn negative_coordinates_and_half_open_edges_are_stable() {
        let cell = |x| GridCell { level: 3, x, y: 0 };
        assert_eq!(TileGrid::cover(rect(-1, 0, 0, 1), 3, 1), Ok(vec![cell(-1)]));
        assert_eq!(
            TileGrid::cover(rect(-8, 0, -7, 1), 3, 1),
            Ok(vec![cell(-1)])
        );
        assert_eq!(
            TileGrid::cover(rect(-9, 0, -8, 1), 3, 1),
            Ok(vec![cell(-2)])
        );
        assert_eq!(TileGrid::bounds(cell(-1)), Ok(rect(-8, 0, 0, 8)));
        assert_eq!(
            TileGrid::cover(rect(-1, 0, 8, 1), 3, 2),
            Ok(vec![cell(-1), cell(0)])
        );
    }

    #[test]
    fn full_domain_is_checked_before_bounded_enumeration() {
        let domain = rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        let cells = TileGrid::cover(domain, 32, 4).unwrap();
        assert_eq!(cells.len(), 4);
        assert_eq!(
            cells[0],
            GridCell {
                level: 32,
                x: -1,
                y: -1
            }
        );
        assert_eq!(
            cells[3],
            GridCell {
                level: 32,
                x: 0,
                y: 0
            }
        );
        assert_eq!(
            TileGrid::bounds(GridCell {
                level: 0,
                x: i64::from(i32::MAX) - 1,
                y: 0
            }),
            Ok(rect(i32::MAX - 1, 0, i32::MAX, 1))
        );
        assert_eq!(
            TileGrid::bounds(GridCell {
                level: 0,
                x: i64::from(i32::MAX),
                y: 0
            }),
            Err(GridError::InvalidBounds)
        );
        assert_eq!(TileGrid::cover(domain, 0, 4), Err(GridError::Capacity));
        assert_eq!(
            TileGrid::cover(rect(0, 0, 1, 1), 0, 0),
            Err(GridError::Capacity)
        );
        assert_eq!(
            TileGrid::cover(rect(0, 0, 0, 1), 0, 1),
            Err(GridError::InvalidBounds)
        );
    }

    fn key(x: i64) -> TileKey {
        TileKey {
            view: super::super::test_support::key(),
            grid: 1,
            cell: GridCell { level: 3, x, y: 0 },
            layer: LayerKind::Instances,
            bounds: TileBounds::Source,
            lod: 2,
            max_records: 128,
        }
    }

    #[test]
    fn capped_exact_parent_schedules_stable_children() {
        let parent = key(-1);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(16).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        let children: Vec<_> = [(-2, 0), (-1, 0), (-2, 1), (-1, 1)]
            .into_iter()
            .map(|(x, y)| TileKey {
                cell: GridCell { level: 2, x, y },
                ..parent
            })
            .collect();
        assert_eq!(
            scheduler.wanted, children,
            "a truncated exact parent must be replaced by its disjoint children"
        );
        assert_eq!(scheduler.next(), Some(children[0]));
    }

    #[test]
    fn refined_interest_reuses_split_and_rejects_capacity_exhaustion() {
        let parent = key(-1);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(4).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        let leaves = scheduler.wanted.clone();
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.wanted, leaves);
        let child = scheduler.next().unwrap();
        assert!(scheduler.capped(child));
        assert!(scheduler.terminal.contains(&child));
        assert_eq!(scheduler.wanted, leaves);
        scheduler.set_visible(vec![parent]).unwrap();
        assert!(
            scheduler.terminal.contains(&child),
            "reconstructed leaves retain terminal outcomes"
        );
        assert_ne!(scheduler.next(), Some(child));
    }
    #[test]
    fn complete_exact_cover_clears_superseded_coarse_failure() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut coarse = parent;
        coarse.lod = 1;
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![coarse, parent]).unwrap();
        scheduler.terminal.insert(coarse);
        scheduler.cache.insert(parent, scene);
        let mut stable = StableTiles {
            authority,
            scheduler,
            catalog: None,
            cells: vec![parent.cell],
            layers: vec![LayerKind::Instances],
            cover: None,
            detail_complete: false,
            incomplete: true,
            source_partial: false,
            current_ready: false,
            displayed: false,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: parent.max_records,
            cover_capacity: 8,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 1,
            #[cfg(feature = "review-metrics")]
            review: None,
        };
        stable.rebuild_cover().unwrap();
        assert!(stable.detail_complete);
        assert!(
            !stable.incomplete,
            "a superseded coarse failure cannot mark complete exact coverage incomplete"
        );
    }
    #[test]
    fn cover_capacity_failure_preserves_cover_and_reports_incomplete() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let bounds = TileGrid::bounds(parent.cell).unwrap();
        let old = sc_render::SceneCover::new(
            authority.key,
            vec![sc_render::CoverRegion {
                scene: scene.clone(),
                layer: LayerKind::Instances,
                clip: sc_render::Rect {
                    x: f64::from(bounds.lo.x),
                    y: f64::from(bounds.lo.y),
                    width: f64::from(bounds.hi.x - bounds.lo.x),
                    height: f64::from(bounds.hi.y - bounds.lo.y),
                },
            }],
        )
        .unwrap();
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        for child in scheduler.wanted.iter().copied() {
            scheduler.cache.insert(child, scene.clone());
        }
        let mut stable = StableTiles {
            authority,
            scheduler,
            catalog: None,
            cells: vec![parent.cell],
            layers: vec![LayerKind::Instances],
            cover: Some(old.clone()),
            detail_complete: false,
            incomplete: false,
            source_partial: false,
            current_ready: true,
            displayed: true,
            interest_rejected: false,
            index_budget_blocked: false,
            interest_bounds: None,
            pending: None,
            max_records: parent.max_records,
            cover_capacity: 1,
            requests: 0,
            evictions: 0,
            retirements: 0,
            interest_generation: 1,
            #[cfg(feature = "review-metrics")]
            review: None,
        };
        assert_eq!(stable.rebuild_cover(), Err(GridError::Capacity));
        assert!(stable.incomplete, "cover capacity refusal must be visible");
        assert_eq!(
            stable.cover.as_ref().unwrap().regions()[0].clip,
            old.regions()[0].clip
        );
    }
    #[test]
    fn remembered_split_capacity_refusal_preserves_previous_interest() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(4).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        let old_wanted = scheduler.wanted.clone();
        let old_roots = scheduler.roots.clone();
        assert_eq!(
            scheduler.set_visible(vec![parent, key(2)]),
            Err(GridError::Capacity)
        );
        assert_eq!(scheduler.wanted, old_wanted);
        assert_eq!(scheduler.roots, old_roots);
        assert_eq!(scheduler.next(), Some(old_wanted[0]));
    }
    #[test]
    fn split_clips_domain_edges_and_stops_at_finest_level() {
        let mut parent = key(0);
        parent.cell = GridCell {
            level: 32,
            x: 0,
            y: 0,
        };
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        assert_eq!(scheduler.wanted.len(), 1);
        assert_eq!(
            scheduler.wanted[0].cell,
            GridCell {
                level: 31,
                x: 0,
                y: 0
            }
        );
        assert_eq!(
            TileGrid::bounds(scheduler.wanted[0].cell),
            TileGrid::bounds(parent.cell)
        );
        let mut finest = parent;
        finest.cell = GridCell {
            level: 0,
            x: -1,
            y: 0,
        };
        scheduler.set_visible(vec![finest]).unwrap();
        assert_eq!(scheduler.next(), Some(finest));
        assert!(scheduler.capped(finest));
        assert!(scheduler.terminal.contains(&finest));
        assert_eq!(scheduler.next(), None);
    }
    #[test]
    fn late_cap_does_not_split_new_interest() {
        let parent = key(-1);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        let next = key(2);
        scheduler.set_visible(vec![next]).unwrap();
        assert!(!scheduler.capped(parent));
        assert_eq!(scheduler.wanted, vec![next]);
        assert_eq!(scheduler.next(), Some(next));
    }
    #[test]
    fn refined_pins_promote_only_when_every_leaf_is_complete() {
        let mut parent = key(0);
        parent.layer = LayerKind::Pins;
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let coarse = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let exact = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        let leaves = scheduler.wanted.clone();
        let mut ancestor = parent;
        ancestor.lod = 1;
        scheduler.cache.insert(ancestor, coarse.clone());
        for child in &leaves[..3] {
            scheduler.cache.insert(*child, exact.clone());
        }
        let cells: Vec<_> = leaves.iter().map(|key| key.cell).collect();
        let staged = compose_layer(&mut scheduler.cache, authority, parent, &cells, 8).unwrap();
        assert!(!staged.detail_complete);
        assert!(
            staged
                .regions
                .iter()
                .all(|region| std::ptr::eq(region.scene.metadata(), coarse.metadata()))
        );
        scheduler.cache.insert(leaves[3], exact.clone());
        let promoted = compose_layer(&mut scheduler.cache, authority, parent, &cells, 8).unwrap();
        assert!(promoted.detail_complete);
        assert!(
            promoted
                .regions
                .iter()
                .all(|region| std::ptr::eq(region.scene.metadata(), exact.metadata()))
        );
        sc_render::SceneCover::new(authority.key, promoted.regions).unwrap();
    }
    #[test]
    fn pending_refined_labels_do_not_block_complete_instance_cover() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let bounds = TileGrid::bounds(parent.cell).unwrap();
        let old = sc_render::SceneCover::new(
            authority.key,
            vec![sc_render::CoverRegion {
                scene: scene.clone(),
                layer: LayerKind::Instances,
                clip: sc_render::Rect {
                    x: f64::from(bounds.lo.x),
                    y: f64::from(bounds.lo.y),
                    width: f64::from(bounds.hi.x - bounds.lo.x),
                    height: f64::from(bounds.hi.y - bounds.lo.y),
                },
            }],
        )
        .unwrap();
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(16).unwrap());
        let mut labels = parent;
        labels.layer = LayerKind::Labels;
        labels.lod = 3;
        scheduler.set_visible(vec![parent, labels]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        for child in scheduler
            .wanted
            .iter()
            .copied()
            .filter(|key| key.layer == LayerKind::Instances)
        {
            scheduler.cache.insert(child, scene.clone());
        }
        let (cover, complete, full, _) = compose_cover(
            &mut scheduler.cache,
            authority,
            &scheduler.wanted,
            &[parent.cell],
            &[LayerKind::Instances, LayerKind::Labels],
            16,
            false,
            Some(&old),
        )
        .unwrap();
        assert!(full);
        assert!(!complete);
        assert_eq!(
            cover
                .regions()
                .iter()
                .filter(|region| region.layer == LayerKind::Instances)
                .count(),
            4
        );
    }
    #[test]
    fn mixed_level_exact_leaves_compose_disjoint_coverage() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(16).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        let first = scheduler.next().unwrap();
        assert!(scheduler.capped(first));
        for key in scheduler.wanted.iter().copied() {
            scheduler.cache.insert(key, scene.clone());
        }
        let cover = compose_layer(
            &mut scheduler.cache,
            authority,
            parent,
            &scheduler
                .wanted
                .iter()
                .map(|key| key.cell)
                .collect::<Vec<_>>(),
            16,
        )
        .unwrap();
        assert!(cover.detail_complete);
        assert_eq!(cover.regions.len(), 7);
        sc_render::SceneCover::new(authority.key, cover.regions).unwrap();
    }
    #[test]
    fn escrow_does_not_retire_wanted_pin_children() {
        let mut child = key(0);
        child.layer = LayerKind::Pins;
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: child.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        cache.insert(child, scene.clone());
        let candidates =
            retirement_ranks(&cache, &std::collections::HashSet::new(), &[child]).unwrap();
        assert!(
            !candidates.contains_key(&scene.owner_id()),
            "an exact pin child awaiting coherent layer promotion must not be retired"
        );
    }
    #[test]
    fn coarse_root_is_fulfilled_by_exact_refined_descendants() {
        let parent = key(0);
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: parent.view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut coarse = parent;
        coarse.lod = 1;
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        scheduler.set_visible(vec![parent]).unwrap();
        assert_eq!(scheduler.next(), Some(parent));
        assert!(scheduler.capped(parent));
        for child in scheduler.wanted.iter().copied() {
            scheduler.cache.insert(child, scene.clone());
        }
        assert!(
            scheduler.fulfilled(&coarse),
            "complete exact child partition supersedes its aggregate parent"
        );
    }
    #[test]
    fn tile_key_distinguishes_source_and_output_profile() {
        let base = key(0);
        let mut variants = Vec::new();
        let mut other = base;
        other.view.epoch += 1;
        variants.push(other);
        let mut other = base;
        other.view.revision += 1;
        variants.push(other);
        let mut other = base;
        other.grid += 1;
        variants.push(other);
        let mut other = base;
        other.cell.level += 1;
        variants.push(other);
        let mut other = base;
        other.cell.x -= 1;
        variants.push(other);
        let mut other = base;
        other.layer = LayerKind::Pins;
        variants.push(other);
        let mut other = base;
        other.bounds = TileBounds::Clipped;
        variants.push(other);
        let mut other = base;
        other.lod = 3;
        variants.push(other);
        let mut other = base;
        other.max_records += 1;
        variants.push(other);
        let keys: std::collections::HashSet<_> = variants.into_iter().chain([base]).collect();
        assert_eq!(keys.len(), 10);
    }

    #[test]
    fn bookkeeping_bound_covers_lru_table_sentinels_and_entries() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        for capacity in [1_usize, 3, 16, 127] {
            let ((), measurement) = sc_alloc_probe::measure_peak(|| {
                let mut scheduler =
                    TileScheduler::new(authority, std::num::NonZeroUsize::new(capacity).unwrap());
                let keys: Vec<_> = (0..capacity)
                    .map(|x| key(i64::try_from(x).unwrap()))
                    .collect();
                let cells: Vec<_> = keys.iter().map(|key| key.cell).collect();
                scheduler.set_visible(keys.clone()).unwrap();
                for key in keys {
                    scheduler.cache.insert(key, scene.clone());
                }
                let layer =
                    compose_layer(&mut scheduler.cache, authority, key(0), &cells, capacity)
                        .unwrap();
                let cover = sc_render::SceneCover::new(authority.key, layer.regions).unwrap();
                std::hint::black_box((scheduler, cover));
            });
            assert!(measurement.valid, "{measurement:?}");
            let admitted = bookkeeping_bound(capacity, capacity).unwrap();
            assert!(
                measurement.peak_bytes <= usize::try_from(admitted).unwrap(),
                "{capacity}: {measurement:?}, bound={admitted}"
            );
        }
        assert_eq!(bookkeeping_bound(usize::MAX, 1), Err(GridError::Capacity));
    }

    #[test]
    fn profile_reserves_decode_peak_separately_from_retained_tile() {
        let limits = sc_view::limits::Limits::default();
        let pool = 77_420_000;
        let profile = ForegroundProfile::derive(&limits, pool, 569_120, 48_805_006, 16_781_312)
            .expect("retained tile capacity fits alongside the unchanged decode peak");
        assert!(profile.max_records > 0);
        let frame = (64 + u64::from(profile.max_records) * 32 + limits.tile_label_bytes)
            .min(limits.frame_bytes);
        let peak = 569_120 + 16 * limits.json_bytes + 4096 + 16 * frame + 4096;
        assert!(
            profile.headroom >= peak,
            "full metadata and binary peak remain prepaid"
        );
        assert_eq!(profile.resident + profile.headroom, pool);
    }
    #[test]
    fn foreground_profile_selects_largest_provably_fitting_record_cap() {
        let limits = sc_view::limits::Limits::default();
        let p = 100 * 1024 * 1024;
        let profile =
            ForegroundProfile::derive(&limits, p, 8192, 50 * 1024 * 1024, 16 * 1024 * 1024)
                .unwrap();
        let next = profile.max_records.saturating_add(1);
        assert!(profile.max_records > 0);
        if u64::from(next) <= limits.tile_records {
            let frame =
                (64 + 32 * u64::from(next) + limits.tile_label_bytes).min(limits.frame_bytes);
            let peak = 8192 + 16 * limits.json_bytes + 4096 + 16 * frame + 4096;
            let headroom = peak.max(50 * 1024 * 1024);
            let retained = sc_view::client::Client::maximum_retained_tile_credit(&limits, next)
                .unwrap()
                .max(16 * 1024 * 1024);
            assert!(
                headroom + retained > p,
                "the next record limit must not fit"
            );
        }
        assert_eq!(profile.resident + profile.headroom, p);
        assert_eq!(
            ForegroundProfile::derive(&limits, 1, 8192, 50 * 1024 * 1024, 16 * 1024 * 1024),
            Err(GridError::Capacity)
        );
    }

    #[test]
    fn coverage_separates_response_cap_and_source_availability() {
        let partial = LayerUnavailable {
            layer: LayerKind::Pins,
            reason: "missing shapes".into(),
            partial: true,
        };
        let unavailable = LayerUnavailable {
            partial: false,
            ..partial.clone()
        };
        assert_eq!(
            Coverage::classify(2, false, None),
            Coverage {
                completeness: Completeness::Exact,
                availability: Availability::Available
            }
        );
        assert_eq!(
            Coverage::classify(2, false, Some(&partial)),
            Coverage {
                completeness: Completeness::Exact,
                availability: Availability::Partial
            }
        );
        assert_eq!(
            Coverage::classify(2, false, Some(&unavailable)),
            Coverage {
                completeness: Completeness::Exact,
                availability: Availability::Unavailable
            }
        );
        assert_eq!(
            Coverage::classify(1, false, None).completeness,
            Completeness::Aggregate
        );
        assert_eq!(
            Coverage::classify(2, true, Some(&partial)),
            Coverage {
                completeness: Completeness::CapPartial,
                availability: Availability::Partial
            }
        );
    }

    #[test]
    fn cache_reuses_only_current_authority_and_evicts_least_recently_used() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(2).unwrap());
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        cache.insert(key(0), scene.clone());
        cache.insert(key(1), scene.clone());
        assert!(std::ptr::eq(
            cache.get(authority, &key(0)).unwrap().metadata(),
            scene.metadata()
        ));
        cache.insert(key(2), scene.clone());
        assert!(cache.get(authority, &key(1)).is_none());
        assert!(cache.get(authority, &key(0)).is_some());
        let mut stale = authority;
        stale.generation += 1;
        assert!(cache.get(stale, &key(0)).is_none());
        assert!(cache.get(authority, &key(2)).is_some());
    }

    #[test]
    fn scheduler_reuses_pan_revisit_and_keeps_one_inflight_key() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(3).unwrap());
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(scheduler.next(), Some(key(0)));
        assert_eq!(scheduler.next(), None);
        scheduler.set_visible(vec![key(1)]).unwrap();
        assert_eq!(scheduler.next(), None);
        let mut stale = authority;
        stale.generation += 1;
        assert!(!scheduler.complete(stale, key(0), scene.clone()));
        assert!(scheduler.complete(authority, key(0), scene.clone()));
        assert_eq!(scheduler.next(), Some(key(1)));
        assert!(scheduler.complete(authority, key(1), scene));
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(scheduler.next(), None);
    }
    #[test]
    fn evicted_aggregate_is_satisfied_by_exact_without_refetching() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        let mut coarse = key(0);
        coarse.lod = 1;
        let mut exact = coarse;
        exact.lod = 2;
        scheduler.set_visible(vec![coarse, exact]).unwrap();
        scheduler.cache.insert(exact, scene.clone());
        assert_eq!(scheduler.next(), None);
        let mut pin0 = coarse;
        pin0.layer = LayerKind::Pins;
        let mut pin1 = pin0;
        pin1.cell.x += 1;
        let mut exact0 = pin0;
        exact0.lod = 2;
        let mut exact1 = pin1;
        exact1.lod = 2;
        scheduler
            .set_visible(vec![pin0, pin1, exact0, exact1])
            .unwrap();
        scheduler.cache.insert(exact0, scene.clone());
        assert_eq!(
            scheduler.next(),
            Some(pin0),
            "Pins need coherent aggregate coverage until every exact cell arrives"
        );
        scheduler.fail(pin0, WorkFailure::Retry);
        scheduler.cache.insert(exact1, scene);
        assert_eq!(scheduler.next(), None);
    }

    #[test]
    fn scheduler_capacity_failure_preserves_previous_interest() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(1).unwrap());
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(
            scheduler.set_visible(vec![key(0), key(1)]),
            Err(GridError::Capacity)
        );
        assert_eq!(scheduler.next(), Some(key(0)));
    }

    #[test]
    fn shared_index_budget_failure_stops_tiles_until_interest_changes() {
        use sc_view::error::{ErrorKind, ViewError};
        let mut session = live_status_with_coarse_rows();
        let stable = session.stable.as_mut().unwrap();
        let bounds = rect(16, 16, 496, 496);
        let layers = [LayerKind::Rows, LayerKind::Instances];
        stable.interest(bounds, 1.0, &layers).unwrap();
        let key = stable.next_work().unwrap();
        stable.pending = Some((sc_view::RequestId(42), key));
        stable.failed_with_error(
            sc_view::RequestId(42),
            &ViewError::new(ErrorKind::ResourceExhausted, "view byte budget exhausted"),
        );
        assert!(stable.incomplete);
        assert!(stable.cover.is_some(), "existing geometry stays visible");
        assert_eq!(
            stable.next_work(),
            None,
            "other tiles use the same failed index"
        );
        stable.interest(bounds, 1.0, &layers).unwrap();
        assert_eq!(
            stable.next_work(),
            None,
            "unchanged interest must not retry"
        );
        stable
            .interest(rect(17, 16, 497, 496), 1.0, &layers)
            .unwrap();
        assert!(
            stable.next_work().is_some(),
            "new viewport permits one retry"
        );
    }

    #[test]
    fn shared_index_failure_retries_when_category_filter_changes() {
        use sc_view::error::{ErrorKind, ViewError};
        let mut session = live_status_with_coarse_rows();
        let stable = session.stable.as_mut().unwrap();
        let bounds = rect(0, 0, 512, 512);
        stable
            .interest(bounds, 1.0, &[LayerKind::Rows, LayerKind::Instances])
            .unwrap();
        let key = stable.next_work().unwrap();
        stable.pending = Some((sc_view::RequestId(42), key));
        stable.failed_with_error(
            sc_view::RequestId(42),
            &ViewError::new(ErrorKind::ResourceExhausted, "view byte budget exhausted"),
        );
        assert_eq!(stable.next_work(), None);
        stable.interest(bounds, 1.0, &[LayerKind::Rows]).unwrap();
        assert!(stable.next_work().is_some(), "a new filter permits a retry");
    }

    #[test]
    fn busy_and_cancelled_tile_errors_remain_retryable() {
        use sc_view::error::{ErrorKind, ViewError};
        for kind in [ErrorKind::Busy, ErrorKind::Cancelled] {
            let mut session = live_status_with_coarse_rows();
            let stable = session.stable.as_mut().unwrap();
            stable
                .interest(rect(0, 0, 512, 512), 1.0, &[LayerKind::Rows])
                .unwrap();
            let key = stable.next_work().unwrap();
            stable.pending = Some((sc_view::RequestId(42), key));
            stable.failed_with_error(sc_view::RequestId(42), &ViewError::new(kind, "retry"));
            assert_eq!(stable.next_work(), Some(key), "{kind:?} should retry");
        }
    }

    #[test]
    fn scheduler_retries_busy_but_not_terminal_incomplete_while_interest_is_unchanged() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let mut scheduler = TileScheduler::new(authority, std::num::NonZeroUsize::new(2).unwrap());
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(scheduler.next(), Some(key(0)));
        assert!(scheduler.fail(key(0), WorkFailure::Retry));
        assert_eq!(scheduler.next(), Some(key(0)));
        assert!(scheduler.fail(key(0), WorkFailure::Incomplete));
        assert_eq!(scheduler.next(), None);
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(scheduler.next(), None);
        scheduler.set_visible(vec![key(1)]).unwrap();
        scheduler.set_visible(vec![key(0)]).unwrap();
        assert_eq!(scheduler.next(), Some(key(0)));
    }

    #[test]
    fn deferred_layer_readiness_requires_final_fallback_cover_of_each_root() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let old_scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let aggregate = coarse_scene(authority.key);
        let cells = [
            GridCell {
                level: 3,
                x: 0,
                y: 0,
            },
            GridCell {
                level: 3,
                x: 1,
                y: 0,
            },
        ];
        let mut parent = key(0);
        parent.layer = LayerKind::Rows;
        parent.cell = GridCell {
            level: 4,
            x: 0,
            y: 0,
        };
        parent.lod = 1;
        let keys: Vec<_> = cells
            .iter()
            .copied()
            .map(|cell| TileKey {
                cell,
                lod: 2,
                ..parent
            })
            .collect();
        for complete in [false, true] {
            let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(8).unwrap());
            cache.insert(parent, aggregate.clone());
            let old_regions = cells
                .iter()
                .take(if complete { 2 } else { 1 })
                .map(|cell| sc_render::CoverRegion {
                    scene: old_scene.clone(),
                    layer: LayerKind::Rows,
                    clip: sc_render::Rect {
                        x: if cell.x == 0 { 0.0 } else { 8.0 },
                        y: 0.0,
                        width: 8.0,
                        height: 8.0,
                    },
                })
                .collect();
            let old = sc_render::SceneCover::new(authority.key, old_regions).unwrap();
            let (cover, detail, full, _) = compose_cover(
                &mut cache,
                authority,
                &keys,
                &cells,
                &[LayerKind::Rows],
                8,
                false,
                Some(&old),
            )
            .unwrap();
            assert!(!detail);
            assert_eq!(cover.regions().len(), if complete { 2 } else { 1 });
            assert_eq!(
                full, complete,
                "partial fallback cannot certify current coverage"
            );
        }
    }
    #[test]
    fn zoom_keeps_prior_exact_rows_and_pins_when_only_coarse_tiles_are_ready() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let old_scene = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let coarse_scene = coarse_scene(authority.key);
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(16).unwrap());
        let cells = [
            GridCell {
                level: 3,
                x: 0,
                y: 0,
            },
            GridCell {
                level: 3,
                x: 1,
                y: 0,
            },
        ];
        let layers = [LayerKind::Rows, LayerKind::Pins];
        let old = sc_render::SceneCover::new(
            authority.key,
            layers
                .iter()
                .copied()
                .map(|layer| sc_render::CoverRegion {
                    scene: old_scene.clone(),
                    layer,
                    clip: sc_render::Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 16.0,
                        height: 16.0,
                    },
                })
                .collect(),
        )
        .unwrap();
        let mut keys = Vec::new();
        for layer in layers {
            let mut parent = key(0);
            parent.layer = layer;
            parent.cell = GridCell {
                level: 4,
                x: 0,
                y: 0,
            };
            parent.lod = 1;
            cache.insert(parent, coarse_scene.clone());
            for cell in cells {
                keys.push(TileKey {
                    cell,
                    lod: 2,
                    ..parent
                });
            }
        }
        let (cover, detail, _, _) = compose_cover(
            &mut cache,
            authority,
            &keys,
            &cells,
            &layers,
            16,
            false,
            Some(&old),
        )
        .unwrap();
        assert!(!detail);
        for layer in layers {
            let regions: Vec<_> = cover
                .regions()
                .iter()
                .filter(|region| region.layer == layer)
                .collect();
            assert_eq!(regions.len(), 2);
            assert!(
                regions
                    .iter()
                    .all(|region| std::ptr::eq(region.scene.metadata(), old_scene.metadata())),
                "previous exact {layer:?} must survive while only coarse unions are available"
            );
        }
    }
    #[test]
    fn zoom_fallback_prefers_complete_exact_ancestor_over_coarse_unions() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let exact_parent = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let coarse_parent = coarse_scene(authority.key);
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        let cells = [
            GridCell {
                level: 3,
                x: 0,
                y: 0,
            },
            GridCell {
                level: 3,
                x: 1,
                y: 0,
            },
        ];
        for layer in [LayerKind::Rows, LayerKind::Pins] {
            let mut parent = key(0);
            parent.layer = layer;
            parent.cell = GridCell {
                level: 4,
                x: 0,
                y: 0,
            };
            parent.lod = 2;
            cache.insert(parent, exact_parent.clone());
            parent.lod = 1;
            cache.insert(parent, coarse_parent.clone());
            let mut desired = parent;
            desired.lod = 2;
            desired.cell = cells[0];
            let cover = compose_layer(&mut cache, authority, desired, &cells, 2).unwrap();
            assert!(
                !cover.detail_complete,
                "cached ancestor must not claim new child replies settled"
            );
            assert_eq!(cover.regions.len(), 2);
            assert!(
                cover
                    .regions
                    .iter()
                    .all(|region| std::ptr::eq(region.scene.metadata(), exact_parent.metadata())),
                "complete exact source ancestor should win over coarse unions for {layer:?}"
            );
        }
    }
    #[test]
    fn grid_cover_keeps_pin_layer_coherent_until_all_exact_tiles_are_ready() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let coarse = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let fine = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        let cells = [
            GridCell {
                level: 3,
                x: 0,
                y: 0,
            },
            GridCell {
                level: 3,
                x: 1,
                y: 0,
            },
        ];
        let mut parent = key(0);
        parent.layer = LayerKind::Pins;
        parent.cell = GridCell {
            level: 4,
            x: 0,
            y: 0,
        };
        parent.lod = 1;
        cache.insert(parent, coarse.clone());
        let mut exact = parent;
        exact.cell = cells[0];
        exact.lod = 2;
        cache.insert(exact, fine.clone());
        let cover = compose_layer(&mut cache, authority, exact, &cells, 2).unwrap();
        assert!(!cover.detail_complete);
        assert_eq!(cover.regions.len(), 2);
        assert!(
            cover
                .regions
                .iter()
                .all(|region| std::ptr::eq(region.scene.metadata(), coarse.metadata()))
        );
        exact.cell = cells[1];
        cache.insert(exact, fine.clone());
        let cover = compose_layer(&mut cache, authority, exact, &cells, 2).unwrap();
        assert!(cover.detail_complete);
        assert!(
            cover
                .regions
                .iter()
                .all(|region| std::ptr::eq(region.scene.metadata(), fine.metadata()))
        );
        assert!(sc_render::SceneCover::new(authority.key, cover.regions).is_ok());
    }

    #[test]
    fn grid_cover_keeps_exact_region_with_coarse_ancestor_and_rejects_stale_or_cap() {
        let authority = DisplayRequest {
            connection: 3,
            generation: 4,
            lease: LeaseId(5),
            key: key(0).view,
        };
        let coarse = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let fine = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], false),
        )
        .unwrap();
        let capped = Scene::from_tile(
            authority.key,
            super::super::test_support::decode(vec![], true),
        )
        .unwrap();
        let mut cache = TileCache::new(authority, std::num::NonZeroUsize::new(8).unwrap());
        let cells = [
            GridCell {
                level: 3,
                x: 0,
                y: 0,
            },
            GridCell {
                level: 3,
                x: 1,
                y: 0,
            },
        ];
        let mut parent = key(0);
        parent.cell = GridCell {
            level: 4,
            x: 0,
            y: 0,
        };
        parent.lod = 1;
        cache.insert(parent, coarse.clone());
        let mut exact = parent;
        exact.cell = cells[0];
        exact.lod = 2;
        cache.insert(exact, fine.clone());
        exact.cell = cells[1];
        cache.insert(exact, capped);
        let cover = compose_layer(&mut cache, authority, exact, &cells, 2).unwrap();
        assert!(!cover.detail_complete);
        assert!(std::ptr::eq(
            cover.regions[0].scene.metadata(),
            fine.metadata()
        ));
        assert!(std::ptr::eq(
            cover.regions[1].scene.metadata(),
            coarse.metadata()
        ));
        assert!(sc_render::SceneCover::new(authority.key, cover.regions).is_ok());
        let mut stale = authority;
        stale.generation += 1;
        assert!(matches!(
            compose_layer(&mut cache, stale, exact, &cells, 2),
            Err(GridError::Stale)
        ));
        assert!(matches!(
            compose_layer(&mut cache, authority, exact, &cells, 1),
            Err(GridError::Capacity)
        ));
    }
}
