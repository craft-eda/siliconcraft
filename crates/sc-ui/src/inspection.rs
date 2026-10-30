#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::{ObjectId, ObjectKind, SessionId};
    fn key(epoch: u64) -> ViewKey {
        ViewKey {
            session: SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch,
            revision: 0,
        }
    }
    #[test]
    fn old_selection_and_page_replies_cannot_replace_newer_state() {
        let mut inspection = Inspection::default();
        let object = ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        };
        inspection.select(
            key(1),
            vec![ObjectRef {
                key: key(1),
                object,
            }],
        );
        inspection.property_request = Some(RequestId(4));
        inspection.select(key(1), vec![]);
        assert!(!inspection.wants_property(RequestId(4), key(1), object));
        inspection.select(
            key(2),
            vec![ObjectRef {
                key: key(2),
                object,
            }],
        );
        inspection.property_request = Some(RequestId(7));
        assert!(!inspection.wants_property(RequestId(7), key(1), object));
        assert!(inspection.wants_property(RequestId(7), key(2), object));
    }
}
use sc_view::{
    ObjectId, ObjectRef, RequestId, ViewKey,
    cache::ReplyHandle,
    response::{ObjectGeometry, PropertyPage, QueryResult, SelectionObject},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browse {
    Hierarchy(Option<ObjectId>),
    Search(String),
}

/// One source selection and one bounded page. Strings and rows borrow charged replies.
pub struct Inspection {
    pub selected: Vec<ObjectRef>,
    pub properties: Option<ReplyHandle<QueryResult<PropertyPage>>>,
    pub rows: Option<ReplyHandle<QueryResult<Vec<SelectionObject>>>>,
    pub property_request: Option<RequestId>,
    pub rows_request: Option<RequestId>,
    pub need_properties: bool,
    pub need_rows: bool,
    pub browse: Browse,
    pub filter: String,
    pub full_bounds: Option<[i32; 4]>,
    pub error: Option<String>,
    pub cursor: Option<sc_view::request::Cursor>,
    pub property_cursor: Option<sc_view::request::Cursor>,
}
impl Default for Inspection {
    fn default() -> Self {
        Self {
            selected: vec![],
            properties: None,
            rows: None,
            property_request: None,
            rows_request: None,
            need_properties: false,
            need_rows: true,
            browse: Browse::Hierarchy(None),
            filter: String::new(),
            full_bounds: None,
            error: None,
            cursor: None,
            property_cursor: None,
        }
    }
}
impl Inspection {
    pub fn select(&mut self, key: ViewKey, objects: Vec<ObjectRef>) {
        self.selected = objects.into_iter().filter(|o| o.key == key).collect();
        self.selected.sort();
        self.selected.dedup();
        self.properties = None;
        self.property_request = None;
        self.property_cursor = None;
        self.error = None;
        self.need_properties = !self.selected.is_empty();
        self.refresh_bounds();
    }
    pub fn wants_property(&self, request: RequestId, key: ViewKey, object: ObjectId) -> bool {
        self.property_request == Some(request)
            && self.selected.first() == Some(&ObjectRef { key, object })
    }
    pub fn refresh_bounds(&mut self) {
        if self.selected.len() != 1 {
            self.full_bounds = None;
            return;
        }
        self.full_bounds = self.selected.first().and_then(|selected| {
            let rows = self.rows.as_ref().filter(|rows| rows.key == selected.key)?;
            rows.data
                .iter()
                .find(|row| row.object == selected.object)
                .and_then(|row| match row.geometry {
                    ObjectGeometry::Available { bounds } => Some(bounds),
                    ObjectGeometry::Unavailable { .. } => None,
                })
        });
    }
    pub fn browse(&mut self, browse: Browse) {
        self.browse = browse;
        self.cursor = None;
        self.rows = None;
        self.rows_request = None;
        self.need_rows = true;
        self.error = None;
    }
}
