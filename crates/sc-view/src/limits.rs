//! Explicit application-policy limits. Omitted settings are reported together.

use crate::{error::ViewError, invalid};
use serde::{Deserialize, Serialize};

macro_rules! limit_fields {
    ($($field:ident = $value:literal),+ $(,)?) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct Limits { $(pub $field: u64),+ }

        impl Default for Limits {
            fn default() -> Self { Self { $($field: $value),+ } }
        }

        /// Optional startup configuration. No query uses these defaults implicitly.
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct LimitConfig { $(pub $field: Option<u64>),+ }

        impl LimitConfig {
            /// Resolves every omitted value and returns one deterministic note.
            ///
            /// # Errors
            /// Rejects zero limits and inconsistent budgets.
            pub fn resolve(self) -> Result<ResolvedLimits, ViewError> {
                let mut selected = Vec::new();
                let limits = Limits { $($field: self.$field.unwrap_or_else(|| {
                    selected.push(format!("{}={}", stringify!($field), $value));
                    $value
                })),+ };
                limits.validate_config()?;
                selected.sort();
                let startup_note = (!selected.is_empty()).then(|| {
                    format!("Selected application-policy defaults: {}.", selected.join(", "))
                });
                Ok(ResolvedLimits { limits, startup_note })
            }
        }

        impl Limits {
            /// Validates an explicit set of limits.
            ///
            /// # Errors
            /// Rejects zero limits and inconsistent budgets.
            pub fn validate_config(&self) -> Result<(), ViewError> {
                $(if self.$field == 0 { return Err(invalid(concat!(stringify!($field), " must be positive"))); })+
                self.validate_relationships()
            }
        }
    };
}

limit_fields! {
    frame_bytes = 8_388_608,
    json_bytes = 1_048_576,
    connections = 8,
    requests_per_client = 8,
    query_workers = 2,
    query_queue = 16,
    view_bytes = 536_870_912,
    lease_per_client = 1,
    lease_global = 8,
    lease_idle_ms = 60000,
    lease_renew_ms = 20000,
    cache_bytes = 134_217_728,
    tile_requests = 8,
    prefetch_requests = 2,
    page_client_request = 256,
    page_server_max = 1024,
    string_bytes = 4096,
    tile_records = 65536,
    timing_points = 65536,
    histogram_edges = 1023,
    tile_label_bytes = 1_048_576,
    output_bytes_per_client = 8_388_608,
    transient_entries = 1024,
    transient_bytes = 1_048_576,
    refresh_ms = 200,
    query_soft_deadline_ms = 2000,
    query_check_visits = 1024,
}

impl Limits {
    fn validate_relationships(&self) -> Result<(), ViewError> {
        for (field, valid) in [
            ("json_bytes", self.json_bytes <= self.frame_bytes),
            ("frame_bytes", self.frame_bytes <= 8_388_608),
            (
                "prefetch_requests",
                self.prefetch_requests <= self.tile_requests,
            ),
            (
                "lease_per_client",
                self.lease_per_client <= self.lease_global,
            ),
            ("lease_renew_ms", self.lease_renew_ms < self.lease_idle_ms),
            (
                "page_client_request",
                self.page_client_request <= self.page_server_max,
            ),
            ("page_server_max", self.page_server_max <= 1024),
            ("tile_records", self.tile_records <= 65536),
            ("timing_points", self.timing_points <= 65536),
            ("histogram_edges", self.histogram_edges <= 1023),
            ("string_bytes", self.string_bytes <= 4096),
        ] {
            if !valid {
                return Err(invalid(format!(
                    "{field} exceeds its protocol or related limit"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLimits {
    pub limits: Limits,
    pub startup_note: Option<String>,
}

impl Limits {
    /// Apply stricter negotiated server values without raising caller policy.
    /// # Errors
    /// Rejects invalid server settings or inconsistent negotiated relationships.
    pub fn negotiate(&mut self, server: &Self) -> Result<(), ViewError> {
        server.validate_config()?;
        macro_rules! restrict {($($field:ident),+)=>{$(self.$field=self.$field.min(server.$field);)+};}
        restrict!(
            frame_bytes,
            json_bytes,
            connections,
            requests_per_client,
            query_workers,
            query_queue,
            view_bytes,
            lease_per_client,
            lease_global,
            lease_idle_ms,
            lease_renew_ms,
            cache_bytes,
            tile_requests,
            prefetch_requests,
            page_client_request,
            page_server_max,
            string_bytes,
            tile_records,
            timing_points,
            histogram_edges,
            tile_label_bytes,
            output_bytes_per_client,
            transient_entries,
            transient_bytes,
            refresh_ms,
            query_soft_deadline_ms,
            query_check_visits
        );
        self.validate_config()
    }
}
