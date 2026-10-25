//! Design database storage: chunked copy-on-write columns and, on top of them, tables.

pub mod column;

pub use column::{Column, ColumnError};
