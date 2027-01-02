//! The `metrics.parquet` sink: one row per metric, deterministic.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::event::Metric;
use parquet::basic::Compression;
use parquet::data_type::{ByteArray, DoubleType, Int32Type};
use parquet::errors::ParquetError;
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use parquet::schema::parser::parse_message_type;
use parquet::schema::types::TypePtr;

use super::{Sink, io_error};

/// The `created_by` string in the file footer. It is fixed, so the bytes do not change
/// between builds.
pub const CREATED_BY: &str = "siliconcraft";

/// The columns of `metrics.parquet`: `step` (string), `seq` (u32), `iter` (u32, nullable),
/// `name` (string), `value` (f64). All but `iter` are not null.
const SCHEMA: &str = "message metrics {
    REQUIRED BYTE_ARRAY step (UTF8);
    REQUIRED INT32 seq (INTEGER(32, false));
    OPTIONAL INT32 iter (INTEGER(32, false));
    REQUIRED BYTE_ARRAY name (UTF8);
    REQUIRED DOUBLE value;
}";

/// The columns of `metrics.parquet` as (name, type, nullable). Used by the reference pages.
pub const METRICS_COLUMNS: &[(&str, &str, bool)] = &[
    ("step", "string", false),
    ("seq", "u32", false),
    ("iter", "u32", true),
    ("name", "string", false),
    ("value", "f64", false),
];

/// The schema of `metrics.parquet`.
///
/// # Panics
///
/// Never: the schema text is fixed and covered by a test.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "the schema text is a constant that the tests parse"
)]
pub fn metrics_schema() -> TypePtr {
    Arc::new(parse_message_type(SCHEMA).expect("the metrics schema parses"))
}

/// Buffers metrics and writes one uncompressed Parquet file with one row group in `finish`.
/// Rows keep the order they were given in.
#[derive(Debug)]
pub struct ParquetSink {
    path: PathBuf,
    rows: Vec<Metric>,
}

/// Reinterprets a `u32` as the `i32` that Parquet stores for an unsigned 32-bit column.
fn as_i32(v: u32) -> i32 {
    i32::from_ne_bytes(v.to_ne_bytes())
}

impl ParquetSink {
    /// Checks that the file can be created. An existing file is replaced in `finish`.
    ///
    /// # Errors
    ///
    /// `IO0002` if the file cannot be created.
    pub fn create(path: &Path) -> Result<Self, Diagnostic> {
        File::create(path).map_err(|e| io_error("create", path, &e))?;
        Ok(Self {
            path: path.to_path_buf(),
            rows: Vec::new(),
        })
    }

    fn write(&self) -> Result<(), ParquetError> {
        let props = WriterProperties::builder()
            .set_compression(Compression::UNCOMPRESSED)
            .set_created_by(CREATED_BY.to_owned())
            .build();
        let file = File::create(&self.path)?;
        let mut w = SerializedFileWriter::new(file, metrics_schema(), Arc::new(props))?;
        let mut group = w.next_row_group()?;
        let rows = &self.rows;

        let steps: Vec<ByteArray> = rows
            .iter()
            .map(|m| ByteArray::from(m.step.as_str()))
            .collect();
        let seqs: Vec<i32> = rows.iter().map(|m| as_i32(m.seq)).collect();
        let iters: Vec<i32> = rows.iter().filter_map(|m| m.iter.map(as_i32)).collect();
        let iter_defs: Vec<i16> = rows.iter().map(|m| i16::from(m.iter.is_some())).collect();
        let names: Vec<ByteArray> = rows
            .iter()
            .map(|m| ByteArray::from(m.name.as_str()))
            .collect();
        let values: Vec<f64> = rows.iter().map(|m| m.value).collect();

        let mut c = group.next_column()?.ok_or_else(missing)?;
        c.typed::<parquet::data_type::ByteArrayType>()
            .write_batch(&steps, None, None)?;
        c.close()?;
        let mut c = group.next_column()?.ok_or_else(missing)?;
        c.typed::<Int32Type>().write_batch(&seqs, None, None)?;
        c.close()?;
        let mut c = group.next_column()?.ok_or_else(missing)?;
        c.typed::<Int32Type>()
            .write_batch(&iters, Some(&iter_defs), None)?;
        c.close()?;
        let mut c = group.next_column()?.ok_or_else(missing)?;
        c.typed::<parquet::data_type::ByteArrayType>()
            .write_batch(&names, None, None)?;
        c.close()?;
        let mut c = group.next_column()?.ok_or_else(missing)?;
        c.typed::<DoubleType>().write_batch(&values, None, None)?;
        c.close()?;
        group.close()?;
        w.close()?;
        Ok(())
    }
}

fn missing() -> ParquetError {
    ParquetError::General("the metrics schema has fewer columns than written".to_owned())
}

impl Sink for ParquetSink {
    fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
        self.rows.extend_from_slice(metrics);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.write()
            .map_err(|e| io_error("write", &self.path, &std::io::Error::other(e.to_string())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parquet::file::reader::{FileReader, SerializedFileReader};
    use parquet::record::Field;

    fn rows() -> Vec<Metric> {
        let m = |step: &str, seq, iter, name: &str, value| Metric {
            step: step.into(),
            seq,
            iter,
            name: name.into(),
            value,
        };
        vec![
            m("place", 0, Some(0), "hpwl", 12.5),
            m("place", 1, Some(1), "hpwl", 11.0),
            m("route", 2, None, "wires", 3.0),
        ]
    }

    fn write(path: &Path, rows: &[Metric]) {
        let mut s = ParquetSink::create(path).unwrap();
        s.metrics(rows).unwrap();
        s.finish().unwrap();
    }

    fn read(path: &Path) -> Vec<Metric> {
        let r = SerializedFileReader::new(File::open(path).unwrap()).unwrap();
        r.get_row_iter(None)
            .unwrap()
            .map(|row| {
                let f: Vec<Field> = row
                    .unwrap()
                    .get_column_iter()
                    .map(|(_, f)| f.clone())
                    .collect();
                let (Field::Str(step), Field::UInt(seq), Field::Str(name), Field::Double(value)) =
                    (&f[0], &f[1], &f[3], &f[4])
                else {
                    panic!("unexpected column types: {f:?}");
                };
                let iter = match &f[2] {
                    Field::UInt(i) => Some(*i),
                    Field::Null => None,
                    other => panic!("unexpected iter: {other:?}"),
                };
                Metric {
                    step: step.clone(),
                    seq: *seq,
                    iter,
                    name: name.clone(),
                    value: *value,
                }
            })
            .collect()
    }

    #[test]
    fn schema_parses_with_expected_columns() {
        let s = metrics_schema();
        let names: Vec<&str> = s.get_fields().iter().map(|f| f.name()).collect();
        assert_eq!(names, ["step", "seq", "iter", "name", "value"]);
        let nullable: Vec<bool> = s.get_fields().iter().map(|f| f.is_optional()).collect();
        assert_eq!(nullable, [false, false, true, false, false]);
    }

    #[test]
    fn columns_table_matches_schema() {
        use parquet::basic::{ConvertedType, Type as Physical};
        let s = metrics_schema();
        assert_eq!(s.get_fields().len(), METRICS_COLUMNS.len());
        for (f, (name, ty, nullable)) in s.get_fields().iter().zip(METRICS_COLUMNS) {
            assert_eq!(f.name(), *name);
            assert_eq!(f.is_optional(), *nullable);
            let want = match (f.get_physical_type(), f.get_basic_info().converted_type()) {
                (Physical::BYTE_ARRAY, ConvertedType::UTF8) => "string",
                (Physical::INT32, ConvertedType::UINT_32) => "u32",
                (Physical::DOUBLE, ConvertedType::NONE) => "f64",
                other => panic!("unmapped column type {other:?}"),
            };
            assert_eq!(want, *ty, "{name}");
        }
    }

    #[test]
    fn parquet_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("metrics.parquet");
        write(&path, &rows());
        assert_eq!(read(&path), rows());
        let r = SerializedFileReader::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(r.metadata().num_row_groups(), 1);
    }

    #[test]
    fn parquet_bytes_stable() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.parquet");
        let b = t.path().join("b.parquet");
        write(&a, &rows());
        write(&b, &rows());
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        let r = SerializedFileReader::new(File::open(&a).unwrap()).unwrap();
        assert_eq!(
            r.metadata().file_metadata().created_by(),
            Some("siliconcraft")
        );
    }

    #[test]
    fn parquet_golden_bytes() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.parquet");
        write(&a, &rows());
        let bytes = std::fs::read(&a).unwrap();
        assert_eq!(
            blake3::hash(&bytes).to_hex().as_str(),
            "b7c1f42794c7a17fc8cfe804346b63a4483cee518a732a13117c85c5cfc2be8c",
            "len {}",
            bytes.len()
        );
    }

    #[test]
    fn many_rows_are_stable_and_in_order() {
        let many: Vec<Metric> = (0..200_000_u32)
            .map(|i| Metric {
                step: format!("s{}", i % 7),
                seq: i,
                iter: (i % 3 != 0).then_some(i),
                name: format!("m{}", i % 11),
                value: f64::from(i) * 0.5,
            })
            .collect();
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a.parquet");
        let b = t.path().join("b.parquet");
        write(&a, &many);
        write(&b, &many);
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        assert_eq!(read(&a), many);
    }

    #[test]
    fn empty_file_reads_back() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("m.parquet");
        write(&path, &[]);
        let r = SerializedFileReader::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(r.metadata().file_metadata().num_rows(), 0);
    }

    #[test]
    fn create_in_missing_dir_is_io_error() {
        let t = tempfile::tempdir().unwrap();
        let e = ParquetSink::create(&t.path().join("no/such/m.parquet")).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
    }
}
