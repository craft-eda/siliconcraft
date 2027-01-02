use craft_db::Design;

use super::{Entry, Error, Kind, Limits, Page, instance_live, invalid, net_live, page_limit, text};

/// Case-sensitive substring search over live instance names, then live net names, in creation
/// order. `after` is the cursor of a previous page, 0 for the first.
///
/// # Errors
/// `InvalidParams` for an empty or too long query, a bad page size or a cursor past the end.
pub fn search(
    d: &Design,
    needle: &str,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<Entry>, Error> {
    let limit = page_limit(limit, limits)?;
    if needle.is_empty() || needle.len() > limits.max_text {
        return Err(invalid("the query is empty or too long"));
    }
    let insts = u64::from(d.insts.len());
    let rows = insts + u64::from(d.nets.len());
    if after > rows {
        return Err(invalid("cursor is past the last row"));
    }
    let mut items = Vec::new();
    let mut at = after;
    while at < rows {
        let (kind, id) = if at < insts {
            (
                Kind::Instance,
                u32::try_from(at).map_err(|_| invalid("row id overflow"))?,
            )
        } else {
            (
                Kind::Net,
                u32::try_from(at - insts).map_err(|_| invalid("row id overflow"))?,
            )
        };
        at += 1;
        let (live, name_id, module, children) = match kind {
            Kind::Instance => (
                instance_live(d, id),
                d.inst_local_id(id).raw(),
                d.insts.parent.get(id).raw(),
                matches!(*d.insts.master.get(id), craft_db::MasterRef::Module(_)),
            ),
            _ => (
                net_live(d, id),
                d.net_local_id(id).raw(),
                d.nets.parent.get(id).raw(),
                false,
            ),
        };
        if !live {
            continue;
        }
        let name: &str = d.names.get(name_id);
        if !name.contains(needle) {
            continue;
        }
        if items.len() == limit {
            return Ok(Page {
                items,
                next: Some(at - 1),
            });
        }
        items.push(Entry {
            kind,
            id,
            name: text(d, name_id, limits),
            module: Some(text(d, d.modules.name.get(module).raw(), limits)),
            has_children: children,
        });
    }
    Ok(Page { items, next: None })
}
