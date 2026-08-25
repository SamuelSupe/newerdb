use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

use tokio::io::{AsyncBufReadExt, BufReader as AsyncBufReader};

use crate::{EngineError, EngineResult, Row};

pub(crate) const DEFAULT_QUERY_MEMORY_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const DEFAULT_QUERY_BATCH_ROWS: usize = 1_024;

#[derive(Debug)]
pub struct SpilledRows {
    paths: Vec<PathBuf>,
    row_count: usize,
    next_path: usize,
    reader: Option<AsyncBufReader<tokio::fs::File>>,
}

impl SpilledRows {
    fn new(paths: Vec<PathBuf>, row_count: usize) -> Self {
        Self {
            paths,
            row_count,
            next_path: 0,
            reader: None,
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.row_count
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.row_count == 0
    }

    pub async fn next_batch(&mut self, max_rows: usize) -> EngineResult<Option<Vec<Row>>> {
        if max_rows == 0 {
            return Err(EngineError::new(
                "22023",
                "spilled result batch size must be greater than zero",
            ));
        }
        let mut rows = Vec::with_capacity(max_rows.min(self.row_count));
        while rows.len() < max_rows {
            if self.reader.is_none() {
                let Some(path) = self.paths.get(self.next_path) else {
                    break;
                };
                let file = tokio::fs::File::open(path).await.map_err(|error| {
                    EngineError::new("58030", format!("open query spill file: {error}"))
                })?;
                self.next_path += 1;
                self.reader = Some(AsyncBufReader::new(file));
            }
            let mut line = String::new();
            let bytes = self
                .reader
                .as_mut()
                .expect("query spill reader was initialized")
                .read_line(&mut line)
                .await
                .map_err(|error| {
                    EngineError::new("58030", format!("read query spill file: {error}"))
                })?;
            if bytes == 0 {
                self.reader = None;
                continue;
            }
            rows.push(decode_row(&line)?);
        }
        Ok((!rows.is_empty()).then_some(rows))
    }
}

impl Drop for SpilledRows {
    fn drop(&mut self) {
        self.reader = None;
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Debug)]
pub(crate) enum RowStore {
    Memory(Vec<Row>),
    Spilled(SpilledRows),
}

impl RowStore {
    pub(crate) fn memory(rows: Vec<Row>) -> Self {
        Self::Memory(rows)
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Memory(rows) => rows.len(),
            Self::Spilled(rows) => rows.len(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::Memory(rows) => rows.is_empty(),
            Self::Spilled(rows) => rows.is_empty(),
        }
    }

    #[cfg(test)]
    pub(crate) fn owned_spill_paths(&self) -> Vec<PathBuf> {
        match self {
            Self::Memory(_) => Vec::new(),
            Self::Spilled(rows) => rows.paths.clone(),
        }
    }

    pub(crate) fn for_each_batch(
        &self,
        batch_rows: usize,
        mut consume: impl FnMut(Vec<Row>) -> EngineResult<()>,
    ) -> EngineResult<()> {
        if batch_rows == 0 {
            return Err(EngineError::new(
                "22023",
                "query batch size must be greater than zero",
            ));
        }
        match self {
            Self::Memory(rows) => {
                for batch in rows.chunks(batch_rows) {
                    consume(batch.to_vec())?;
                }
            }
            Self::Spilled(rows) => {
                for path in &rows.paths {
                    read_row_batches(path, batch_rows, &mut consume)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn into_vec_bounded(self, operator: &str) -> EngineResult<Vec<Row>> {
        match self {
            Self::Memory(rows) => Ok(rows),
            Self::Spilled(_) => Err(EngineError::new(
                "54000",
                format!(
                    "{operator} requires more than the {DEFAULT_QUERY_MEMORY_BYTES} byte query memory budget"
                ),
            )),
        }
    }

    pub(crate) fn read_all_bounded(&self, operator: &str) -> EngineResult<Vec<Row>> {
        match self {
            Self::Memory(rows) => Ok(rows.clone()),
            Self::Spilled(_) => Err(EngineError::new(
                "54000",
                format!(
                    "{operator} requires more than the {DEFAULT_QUERY_MEMORY_BYTES} byte query memory budget"
                ),
            )),
        }
    }

    pub(crate) fn read_all_with_memory_limit(
        &self,
        operator: &str,
        memory_limit: usize,
    ) -> EngineResult<Vec<Row>> {
        let memory_limit = memory_limit.max(1);
        let mut memory_bytes = 0_usize;
        let mut output = Vec::new();
        self.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for row in batch {
                memory_bytes = memory_bytes.saturating_add(row_storage_bytes(&row)?);
                if memory_bytes > memory_limit {
                    return Err(EngineError::new(
                        "54000",
                        format!(
                            "{operator} requires more than the {memory_limit} byte query memory budget"
                        ),
                    ));
                }
                output.push(row);
            }
            Ok(())
        })?;
        Ok(output)
    }

    pub(crate) fn slice(self, offset: usize, limit: usize) -> EngineResult<Self> {
        if offset == 0 && limit >= self.len() {
            return Ok(self);
        }
        let mut skipped = 0_usize;
        let mut remaining = limit;
        let mut output = RowStoreBuilder::default();
        self.for_each_batch(DEFAULT_QUERY_BATCH_ROWS, |batch| {
            for row in batch {
                if skipped < offset {
                    skipped += 1;
                } else if remaining > 0 {
                    output.push(row)?;
                    remaining -= 1;
                }
            }
            Ok(())
        })?;
        output.finish()
    }
}

#[derive(Debug)]
pub(crate) struct RowStoreBuilder {
    memory: Vec<Row>,
    memory_bytes: usize,
    memory_limit: usize,
    paths: Vec<PathBuf>,
    row_count: usize,
}

impl Default for RowStoreBuilder {
    fn default() -> Self {
        Self::with_memory_limit(DEFAULT_QUERY_MEMORY_BYTES)
    }
}

impl RowStoreBuilder {
    pub(crate) fn with_memory_limit(memory_limit: usize) -> Self {
        Self {
            memory: Vec::new(),
            memory_bytes: 0,
            memory_limit: memory_limit.max(1),
            paths: Vec::new(),
            row_count: 0,
        }
    }

    pub(crate) fn push(&mut self, row: Row) -> EngineResult<()> {
        let row_bytes = row_storage_bytes(&row)?;
        self.memory_bytes = self.memory_bytes.saturating_add(row_bytes);
        self.memory.push(row);
        self.row_count = self.row_count.saturating_add(1);
        if self.memory_bytes >= self.memory_limit {
            self.flush()?;
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> EngineResult<RowStore> {
        if self.paths.is_empty() {
            return Ok(RowStore::Memory(std::mem::take(&mut self.memory)));
        }
        self.flush()?;
        Ok(RowStore::Spilled(SpilledRows::new(
            std::mem::take(&mut self.paths),
            self.row_count,
        )))
    }

    fn flush(&mut self) -> EngineResult<()> {
        if self.memory.is_empty() {
            return Ok(());
        }
        let path = spill_path();
        let result = write_rows(&path, &mut self.memory);
        if let Err(error) = result {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        self.paths.push(path);
        self.memory_bytes = 0;
        Ok(())
    }
}

fn row_storage_bytes(row: &Row) -> EngineResult<usize> {
    serde_json::to_vec(row)
        .map_err(|error| EngineError::new("XX001", format!("size query row: {error}")))
        .map(|encoded| encoded.len().saturating_add(1))
}

impl Drop for RowStoreBuilder {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn spill_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "newerdb-query-spill-{}-{}.jsonl",
        std::process::id(),
        uuid::Uuid::now_v7()
    ))
}

fn write_rows(path: &Path, rows: &mut Vec<Row>) -> EngineResult<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path)
        .map_err(|error| EngineError::new("58030", format!("create query spill file: {error}")))?;
    let mut writer = BufWriter::new(file);
    for row in rows.drain(..) {
        serde_json::to_writer(&mut writer, &row).map_err(|error| {
            EngineError::new("58030", format!("write query spill row: {error}"))
        })?;
        writer.write_all(b"\n").map_err(|error| {
            EngineError::new("58030", format!("write query spill delimiter: {error}"))
        })?;
    }
    writer
        .flush()
        .map_err(|error| EngineError::new("58030", format!("flush query spill file: {error}")))
}

fn read_row_batches(
    path: &Path,
    batch_rows: usize,
    consume: &mut impl FnMut(Vec<Row>) -> EngineResult<()>,
) -> EngineResult<()> {
    let file = File::open(path)
        .map_err(|error| EngineError::new("58030", format!("open query spill file: {error}")))?;
    let mut reader = BufReader::new(file);
    let mut batch = Vec::with_capacity(batch_rows);
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line).map_err(|error| {
            EngineError::new("58030", format!("read query spill file: {error}"))
        })?;
        if bytes == 0 {
            break;
        }
        batch.push(decode_row(&line)?);
        if batch.len() == batch_rows {
            consume(std::mem::take(&mut batch))?;
            batch.reserve(batch_rows);
        }
    }
    if !batch.is_empty() {
        consume(batch)?;
    }
    Ok(())
}

fn decode_row(line: &str) -> EngineResult<Row> {
    serde_json::from_str(line)
        .map_err(|error| EngineError::new("58030", format!("decode query spill row: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    fn test_row(index: usize) -> Row {
        vec![
            Value::BigInt(i64::try_from(index).expect("test row index should fit in BIGINT")),
            Value::String(format!("row-{index}")),
        ]
    }

    #[tokio::test]
    async fn spilled_rows_read_ordered_batches_and_cleanup_files_on_drop() {
        let expected = (0..12).map(test_row).collect::<Vec<_>>();
        let mut builder = RowStoreBuilder::with_memory_limit(1);
        for row in expected.iter().cloned() {
            builder.push(row).expect("test row should spill");
        }

        let store = builder.finish().expect("spilled row store should finish");
        let RowStore::Spilled(mut spilled) = store else {
            panic!("small memory limit should create a spilled row store");
        };
        assert!(spilled.paths.len() > 1);
        let paths = spilled.paths.clone();
        assert!(paths.iter().all(|path| path.is_file()));

        let mut actual = Vec::new();
        while let Some(batch) = spilled
            .next_batch(3)
            .await
            .expect("spilled batch should decode")
        {
            assert!(!batch.is_empty());
            assert!(batch.len() <= 3);
            actual.extend(batch);
        }
        assert_eq!(actual, expected);
        assert!(paths.iter().all(|path| path.is_file()));

        drop(spilled);
        assert!(paths.iter().all(|path| !path.exists()));
    }

    #[test]
    fn read_all_with_memory_limit_replays_spill_and_cleans_up_on_drop() -> EngineResult<()> {
        let expected = (0..4).map(test_row).collect::<Vec<_>>();
        let mut builder = RowStoreBuilder::with_memory_limit(1);
        for row in expected.iter().cloned() {
            builder.push(row)?;
        }
        let store = builder.finish()?;
        let RowStore::Spilled(spilled) = &store else {
            panic!("small memory limit should create a spilled row store");
        };
        let paths = spilled.paths.clone();
        let memory_limit = expected
            .iter()
            .map(row_storage_bytes)
            .try_fold(0_usize, |total, bytes| {
                bytes.map(|bytes| total.saturating_add(bytes))
            })?;

        assert_eq!(
            store.read_all_with_memory_limit("row-store test", memory_limit)?,
            expected
        );
        assert_eq!(
            store.read_all_with_memory_limit("row-store test", memory_limit)?,
            expected
        );
        let error = store
            .read_all_with_memory_limit("row-store test", memory_limit - 1)
            .expect_err("one byte below the row budget should fail");
        assert_eq!(error.sqlstate, "54000");
        assert!(error.message.contains("row-store test"));
        assert!(paths.iter().all(|path| path.is_file()));

        drop(store);
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }
}
