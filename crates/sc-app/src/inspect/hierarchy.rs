use sc_db::{Design, MasterRef};

use super::{
    Entry, Error, Kind, Limits, Page, instance_live, invalid, module_live, not_found, page_limit,
    text,
};

fn instance_entry(d: &Design, raw: u32, limits: &Limits) -> Entry {
    Entry {
        kind: Kind::Instance,
        id: raw,
        name: text(d, d.insts.name.get(raw).raw(), limits),
        module: Some(text(
            d,
            d.modules.name.get(d.insts.parent.get(raw).raw()).raw(),
            limits,
        )),
        has_children: matches!(*d.insts.master.get(raw), MasterRef::Module(_)),
    }
}

/// The top module, or the live child instances of a module or of an instance of a module, in
/// creation order. `after` is the cursor of a previous page, 0 for the first.
///
/// # Errors
/// `InvalidParams` for a bad page size, cursor or parent; `NotFound` when there is no top.
pub fn hierarchy(
    d: &Design,
    parent: Option<(Kind, u32)>,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<Entry>, Error> {
    let limit = page_limit(limit, limits)?;
    let Some((kind, raw)) = parent else {
        if after != 0 {
            return Err(invalid("cursor does not belong to this request"));
        }
        let top = d
            .top
            .filter(|m| module_live(d, m.raw()))
            .ok_or_else(|| not_found("the design has no top module"))?;
        let name = text(d, d.modules.name.get(top.raw()).raw(), limits);
        return Ok(Page {
            items: vec![Entry {
                kind: Kind::Module,
                id: top.raw(),
                name,
                module: None,
                has_children: true,
            }],
            next: None,
        });
    };
    let module = match kind {
        Kind::Module if module_live(d, raw) => raw,
        Kind::Instance if instance_live(d, raw) => match *d.insts.master.get(raw) {
            MasterRef::Module(m) if module_live(d, m.raw()) => m.raw(),
            MasterRef::Module(_) => return Err(invalid("the master of the instance is deleted")),
            MasterRef::LibCell(_) => {
                return Ok(Page {
                    items: Vec::new(),
                    next: None,
                });
            }
        },
        _ => return Err(invalid("the parent is not a live module or instance")),
    };
    let rows = u64::from(d.insts.len());
    if after > rows {
        return Err(invalid("cursor is past the last row"));
    }
    let mut items = Vec::new();
    let mut at = after;
    while at < rows {
        // A row is a candidate; the page is full once one more match is found.
        let id = u32::try_from(at).map_err(|_| invalid("row id overflow"))?;
        at += 1;
        if instance_live(d, id) && d.insts.parent.get(id).raw() == module {
            if items.len() == limit {
                return Ok(Page {
                    items,
                    next: Some(at - 1),
                });
            }
            items.push(instance_entry(d, id, limits));
        }
    }
    Ok(Page { items, next: None })
}
