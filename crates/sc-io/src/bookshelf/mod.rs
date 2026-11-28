//! Bookshelf: the loader into the database and the writer. The scanner, the model, the readers,
//! the masters and the construct table are the crate `sc-bookshelf`.

pub mod load;
pub mod write;

// Crate-private aliases keep the `crate::bookshelf::` paths of the loader and the writer valid.
pub(crate) use sc_bookshelf::{masters, model, scale_advice_counted};

pub use crate::codes::{
    BKS0101, BKS0102, BKS0103, BKS0104, BKS0105, BKS0106, BKS0107, BKS0108, BKS0109, BKS0113,
    BKS0114, BKS0115, BKS0116, BKS0117, BKS0119, BKS0201, BKS0202, BKS0203, BKS0204, BKS0205,
    BKS0206, BKS0207, BKS0208, BKS0209, BKS0210, BKS0211, BKS0212,
};
pub use load::{BookshelfSummary, load, site_size};
pub use write::{FileNames, WRITTEN, Written, write};
