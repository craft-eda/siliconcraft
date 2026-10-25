//! The `metrics.parquet` sink: one row per metric, deterministic.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arrow_array::{ArrayRef, Float64Array, RecordBatch, StringArray, UInt32Array};
use arrow_schema::{DataType, Field, Schema};
use parquet::arrow::ArrowWriter;
use parquet::basic::Compression;
use parquet::file::properties::WriterProperties;
use sc_api::diag::Diagnostic;
use sc_api::event::Metric;

use super::{Sink, io_error};

/// The `created_by` string in the file footer. It is fixed, so the bytes do not change
/// between builds.
pub const CREATED_BY: &str = "siliconcraft";

/// The schema of `metrics.parquet`.
#[must_use]
pub fn metrics_schema() -> Schema {
    Schema::new(vec![
        Field::new("step", DataType::Utf8, false),
        Field::new("seq", DataType::UInt32, false),
        Field::new("iter", DataType::UInt32, true),
        Field::new("name", DataType::Utf8, false),
        Field::new("value", DataType::Float64, false),
    ])
}

/// Buffers metrics and writes one uncompressed Parquet file in `finish`. Rows keep the order
/// they were given in.
#[derive(Debug)]
pub struct ParquetSink {
    path: PathBuf,
    rows: Vec<Metric>,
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

    fn batch(&self) -> Result<RecordBatch, arrow_schema::ArrowError> {
        let step = StringArray::from_iter_values(self.rows.iter().map(|m| m.step.as_str()));
        let seq = UInt32Array::from_iter_values(self.rows.iter().map(|m| m.seq));
        let iter: UInt32Array = self.rows.iter().map(|m| m.iter).collect();
        let name = StringArray::from_iter_values(self.rows.iter().map(|m| m.name.as_str()));
        let value = Float64Array::from_iter_values(self.rows.iter().map(|m| m.value));
        let cols: Vec<ArrayRef> = vec![
            Arc::new(step),
            Arc::new(seq),
            Arc::new(iter),
            Arc::new(name),
            Arc::new(value),
        ];
        RecordBatch::try_new(Arc::new(metrics_schema()), cols)
    }

    fn write(&self) -> Result<(), String> {
        let batch = self.batch().map_err(|e| e.to_string())?;
        let props = WriterProperties::builder()
            .set_compression(Compression::UNCOMPRESSED)
            .set_created_by(CREATED_BY.to_owned())
            .build();
        let file = File::create(&self.path).map_err(|e| e.to_string())?;
        let mut w =
            ArrowWriter::try_new(file, batch.schema(), Some(props)).map_err(|e| e.to_string())?;
        w.write(&batch).map_err(|e| e.to_string())?;
        w.close().map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl Sink for ParquetSink {
    fn metrics(&mut self, metrics: &[Metric]) -> Result<(), Diagnostic> {
        self.rows.extend_from_slice(metrics);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), Diagnostic> {
        self.write().map_err(|e| {
            Diagnostic::error(
                sc_io::IO0002,
                format!("cannot write `{}`: {e}", self.path.display()),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arrow_array::Array;
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use parquet::file::reader::{FileReader, SerializedFileReader};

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

    #[test]
    fn parquet_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join("metrics.parquet");
        write(&path, &rows());
        let r = ParquetRecordBatchReaderBuilder::try_new(File::open(&path).unwrap())
            .unwrap()
            .build()
            .unwrap();
        let batches: Vec<RecordBatch> = r.map(Result::unwrap).collect();
        assert_eq!(batches.len(), 1);
        let b = &batches[0];
        assert_eq!(b.schema().as_ref(), &metrics_schema());
        let step = b.column(0).as_any().downcast_ref::<StringArray>().unwrap();
        let seq = b.column(1).as_any().downcast_ref::<UInt32Array>().unwrap();
        let iter = b.column(2).as_any().downcast_ref::<UInt32Array>().unwrap();
        let name = b.column(3).as_any().downcast_ref::<StringArray>().unwrap();
        let value = b.column(4).as_any().downcast_ref::<Float64Array>().unwrap();
        let back: Vec<Metric> = (0..b.num_rows())
            .map(|i| Metric {
                step: step.value(i).to_owned(),
                seq: seq.value(i),
                iter: (!iter.is_null(i)).then(|| iter.value(i)),
                name: name.value(i).to_owned(),
                value: value.value(i),
            })
            .collect();
        assert_eq!(back, rows());
        assert!(iter.is_null(2));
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
        assert_eq!(e.code.as_str(), "IO0002");
    }
}
