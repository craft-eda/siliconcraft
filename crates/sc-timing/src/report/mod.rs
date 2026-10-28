//! Text views of paths and summaries.
//!
//! - `text`: one path in the classic static-timing layout.
//! - `summary`: the summary table and the slack histogram.
//!
//! The text rounds to [`ReportOpts::digits`] decimals. JSON and Parquet carry exact values and
//! are written by the caller from [`crate::path::Path`] and [`crate::path::SummaryRow`].

pub mod summary;
pub mod text;

/// The default number of decimals of a text report. Our choice, `proposed`, not measured: it
/// shows ps to a hundredth.
pub const DEFAULT_DIGITS: u32 = 2;

/// Which columns and rows a path report has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportOpts {
    /// Decimals of every number.
    pub digits: u32,
    /// The `Fanout` column.
    pub fanout: bool,
    /// The `Cap` column.
    pub cap: bool,
    /// The `(net)` rows.
    pub nets: bool,
}

impl Default for ReportOpts {
    fn default() -> Self {
        ReportOpts {
            digits: DEFAULT_DIGITS,
            fanout: false,
            cap: false,
            nets: false,
        }
    }
}

#[cfg(test)]
mod tests;
