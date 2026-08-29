use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use tokio::sync::OwnedRwLockReadGuard;
use uuid::Uuid;

use crate::{EngineError, EngineResult, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IsolationLevel {
    Serializable,
    ReadCommitted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Active,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Key(pub Vec<u8>);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Mutation {
    Put { table_id: Uuid, key: Key, row: Row },
    Delete { table_id: Uuid, key: Key },
}

impl Mutation {
    #[must_use]
    pub const fn table_id(&self) -> Uuid {
        match self {
            Self::Put { table_id, .. } | Self::Delete { table_id, .. } => *table_id,
        }
    }

    #[must_use]
    pub const fn key(&self) -> &Key {
        match self {
            Self::Put { key, .. } | Self::Delete { key, .. } => key,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReadRange {
    pub table_id: Uuid,
    pub start: Option<Key>,
    pub end: Option<Key>,
}

impl ReadRange {
    #[must_use]
    pub fn point(table_id: Uuid, key: Key) -> Self {
        Self {
            table_id,
            start: Some(key.clone()),
            end: Some(key),
        }
    }

    #[must_use]
    pub fn full_table(table_id: Uuid) -> Self {
        Self {
            table_id,
            start: None,
            end: None,
        }
    }

    #[must_use]
    pub fn contains(&self, table_id: Uuid, key: &Key) -> bool {
        if self.table_id != table_id {
            return false;
        }
        self.start.as_ref().is_none_or(|start| key >= start)
            && self.end.as_ref().is_none_or(|end| key <= end)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RowVersion {
    pub sequence: u64,
    pub row: Option<Row>,
}

#[derive(Debug, Clone)]
pub struct CommittedWriteSet {
    pub sequence: u64,
    pub writes: Vec<(Uuid, Key)>,
}

#[derive(Debug, Default)]
struct ActiveSnapshots {
    sequences: Mutex<HashMap<Uuid, ActiveSnapshotSequence>>,
}

#[derive(Debug, Clone, Copy)]
struct ActiveSnapshotSequence {
    read: u64,
    validation: u64,
}

impl ActiveSnapshots {
    fn register(self: &Arc<Self>, transaction_id: Uuid, sequence: u64) -> Arc<SnapshotLease> {
        self.sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                transaction_id,
                ActiveSnapshotSequence {
                    read: sequence,
                    validation: sequence,
                },
            );
        Arc::new(SnapshotLease {
            transaction_id,
            snapshots: self.clone(),
        })
    }

    fn oldest_read_sequence(&self) -> Option<u64> {
        self.sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|sequence| sequence.read)
            .min()
    }

    fn oldest_validation_sequence(&self) -> Option<u64> {
        self.sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|sequence| sequence.validation)
            .min()
    }

    fn update_read_sequence(&self, transaction_id: Uuid, sequence: u64) {
        if let Some(snapshot) = self
            .sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(&transaction_id)
        {
            snapshot.read = sequence;
        }
    }

    fn len(&self) -> usize {
        self.sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[derive(Debug)]
struct SnapshotLease {
    transaction_id: Uuid,
    snapshots: Arc<ActiveSnapshots>,
}

impl Drop for SnapshotLease {
    fn drop(&mut self) {
        self.snapshots
            .sequences
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.transaction_id);
    }
}

impl SnapshotLease {
    fn update_read_sequence(&self, sequence: u64) {
        self.snapshots
            .update_read_sequence(self.transaction_id, sequence);
    }
}

#[derive(Debug, Clone)]
struct Savepoint {
    mutation_count: usize,
    read_range_count: usize,
    order: u64,
}

#[derive(Debug, Clone)]
pub struct Transaction {
    pub id: Uuid,
    pub isolation: IsolationLevel,
    pub started_at_sequence: u64,
    pub statement_sequence: u64,
    pub status: TransactionStatus,
    pub mutations: Vec<Mutation>,
    pub read_ranges: Vec<ReadRange>,
    savepoints: BTreeMap<String, Savepoint>,
    next_savepoint_order: u64,
    snapshot_lease: Option<Arc<SnapshotLease>>,
    execution_gate: Option<Arc<OwnedRwLockReadGuard<()>>>,
}

impl Transaction {
    #[must_use]
    pub fn new(isolation: IsolationLevel, current_sequence: u64) -> Self {
        Self {
            id: Uuid::now_v7(),
            isolation,
            started_at_sequence: current_sequence,
            statement_sequence: current_sequence,
            status: TransactionStatus::Active,
            mutations: Vec::new(),
            read_ranges: Vec::new(),
            savepoints: BTreeMap::new(),
            next_savepoint_order: 1,
            snapshot_lease: None,
            execution_gate: None,
        }
    }

    fn tracked(
        isolation: IsolationLevel,
        current_sequence: u64,
        snapshots: &Arc<ActiveSnapshots>,
    ) -> Self {
        let mut transaction = Self::new(isolation, current_sequence);
        transaction.snapshot_lease = Some(snapshots.register(transaction.id, current_sequence));
        transaction
    }

    pub(crate) fn with_execution_gate(mut self, gate: Arc<OwnedRwLockReadGuard<()>>) -> Self {
        self.execution_gate = Some(gate);
        self
    }

    pub fn begin_statement(&mut self, current_sequence: u64) -> EngineResult<()> {
        self.ensure_active()?;
        if self.isolation == IsolationLevel::ReadCommitted {
            self.statement_sequence = current_sequence;
            if let Some(snapshot_lease) = &self.snapshot_lease {
                snapshot_lease.update_read_sequence(current_sequence);
            }
        }
        Ok(())
    }

    #[must_use]
    pub const fn read_sequence(&self) -> u64 {
        match self.isolation {
            IsolationLevel::Serializable => self.started_at_sequence,
            IsolationLevel::ReadCommitted => self.statement_sequence,
        }
    }

    pub fn record_read(&mut self, range: ReadRange) -> EngineResult<()> {
        self.ensure_active()?;
        if self.isolation == IsolationLevel::Serializable {
            self.read_ranges.push(range);
        }
        Ok(())
    }

    pub fn put(&mut self, table_id: Uuid, key: Key, row: Row) -> EngineResult<()> {
        self.ensure_active()?;
        self.replace_mutation(Mutation::Put { table_id, key, row });
        Ok(())
    }

    pub fn delete(&mut self, table_id: Uuid, key: Key) -> EngineResult<()> {
        self.ensure_active()?;
        self.replace_mutation(Mutation::Delete { table_id, key });
        Ok(())
    }

    pub fn savepoint(&mut self, name: &str) -> EngineResult<()> {
        self.ensure_active()?;
        let order = self.next_savepoint_order;
        self.next_savepoint_order += 1;
        self.savepoints.insert(
            name.to_uppercase(),
            Savepoint {
                mutation_count: self.mutations.len(),
                read_range_count: self.read_ranges.len(),
                order,
            },
        );
        Ok(())
    }

    pub fn rollback_to(&mut self, name: &str) -> EngineResult<()> {
        let name = name.to_uppercase();
        let savepoint = self
            .savepoints
            .get(&name)
            .ok_or_else(|| EngineError::new("3B001", format!("savepoint {name} does not exist")))?
            .clone();
        self.mutations.truncate(savepoint.mutation_count);
        self.read_ranges.truncate(savepoint.read_range_count);
        self.savepoints
            .retain(|_, candidate| candidate.order <= savepoint.order);
        self.status = TransactionStatus::Active;
        Ok(())
    }

    pub fn release_savepoint(&mut self, name: &str) -> EngineResult<()> {
        let name = name.to_uppercase();
        if self.savepoints.remove(&name).is_none() {
            return Err(EngineError::new(
                "3B001",
                format!("savepoint {name} does not exist"),
            ));
        }
        Ok(())
    }

    pub fn mark_failed(&mut self) {
        self.status = TransactionStatus::Failed;
    }

    pub fn ensure_active(&self) -> EngineResult<()> {
        if self.status == TransactionStatus::Failed {
            return Err(EngineError::new(
                "25P02",
                "current transaction is failed; ROLLBACK is required",
            ));
        }
        Ok(())
    }

    fn replace_mutation(&mut self, mutation: Mutation) {
        let table_id = mutation.table_id();
        let key = mutation.key().clone();
        if let Some(existing) = self
            .mutations
            .iter_mut()
            .find(|candidate| candidate.table_id() == table_id && candidate.key() == &key)
        {
            *existing = mutation;
        } else {
            self.mutations.push(mutation);
        }
    }
}

#[derive(Debug, Default)]
pub struct DatabaseRuntime {
    pub committed_sequence: u64,
    tables: HashMap<Uuid, BTreeMap<Key, Vec<RowVersion>>>,
    table_row_counts: HashMap<Uuid, u64>,
    unknown_table_row_counts: HashSet<Uuid>,
    history: VecDeque<CommittedWriteSet>,
    active_snapshots: Arc<ActiveSnapshots>,
}

impl DatabaseRuntime {
    #[must_use]
    pub fn begin(&self, isolation: IsolationLevel) -> Transaction {
        Transaction::tracked(isolation, self.committed_sequence, &self.active_snapshots)
    }

    #[must_use]
    pub fn active_snapshot_count(&self) -> usize {
        self.active_snapshots.len()
    }

    #[must_use]
    pub fn oldest_active_snapshot(&self) -> Option<u64> {
        self.active_snapshots.oldest_read_sequence()
    }

    #[must_use]
    pub fn current_row_count(&self, table_id: Uuid) -> Option<u64> {
        (!self.unknown_table_row_counts.contains(&table_id))
            .then(|| self.table_row_counts.get(&table_id).copied().unwrap_or(0))
    }

    #[must_use]
    pub fn visible_row_count(&self, transaction: &Transaction, table_id: Uuid) -> Option<u64> {
        (transaction.read_sequence() == self.committed_sequence && transaction.mutations.is_empty())
            .then(|| self.current_row_count(table_id))
            .flatten()
    }

    pub fn restore_checkpoint_row_count(&mut self, table_id: Uuid, count: Option<u64>) {
        if let Some(count) = count {
            self.unknown_table_row_counts.remove(&table_id);
            self.table_row_counts.insert(table_id, count);
        } else {
            self.table_row_counts.remove(&table_id);
            self.unknown_table_row_counts.insert(table_id);
        }
    }

    pub fn invalidate_row_counts<'a>(&mut self, table_ids: impl IntoIterator<Item = &'a Uuid>) {
        for table_id in table_ids {
            self.restore_checkpoint_row_count(*table_id, None);
        }
    }

    #[must_use]
    pub fn get(&self, transaction: &Transaction, table_id: Uuid, key: &Key) -> Option<Row> {
        if let Some(mutation) = transaction
            .mutations
            .iter()
            .rev()
            .find(|mutation| mutation.table_id() == table_id && mutation.key() == key)
        {
            return match mutation {
                Mutation::Put { row, .. } => Some(row.clone()),
                Mutation::Delete { .. } => None,
            };
        }
        self.tables
            .get(&table_id)?
            .get(key)?
            .iter()
            .find(|version| version.sequence <= transaction.read_sequence())
            .and_then(|version| version.row.clone())
    }

    #[must_use]
    pub fn get_latest(&self, table_id: Uuid, key: &Key) -> Option<Row> {
        self.tables
            .get(&table_id)?
            .get(key)?
            .first()
            .and_then(|version| version.row.clone())
    }

    #[must_use]
    pub fn scan(&self, transaction: &Transaction, table_id: Uuid) -> Vec<(Key, Row)> {
        let mut visible = BTreeMap::new();
        if let Some(rows) = self.tables.get(&table_id) {
            for (key, versions) in rows {
                if let Some(row) = versions
                    .iter()
                    .find(|version| version.sequence <= transaction.read_sequence())
                    .and_then(|version| version.row.clone())
                {
                    visible.insert(key.clone(), row);
                }
            }
        }
        for mutation in &transaction.mutations {
            match mutation {
                Mutation::Put {
                    table_id: mutation_table,
                    key,
                    row,
                } if *mutation_table == table_id => {
                    visible.insert(key.clone(), row.clone());
                }
                Mutation::Delete {
                    table_id: mutation_table,
                    key,
                } if *mutation_table == table_id => {
                    visible.remove(key);
                }
                _ => {}
            }
        }
        visible.into_iter().collect()
    }

    pub fn scan_batches(
        &self,
        transaction: &Transaction,
        table_id: Uuid,
        batch_rows: usize,
        mut consume: impl FnMut(Vec<(Key, Row)>) -> EngineResult<()>,
    ) -> EngineResult<()> {
        if batch_rows == 0 {
            return Err(EngineError::new(
                "22023",
                "scan batch size must be greater than zero",
            ));
        }
        let mut overlay = BTreeMap::<Key, Option<Row>>::new();
        for mutation in &transaction.mutations {
            match mutation {
                Mutation::Put {
                    table_id: mutation_table,
                    key,
                    row,
                } if *mutation_table == table_id => {
                    overlay.insert(key.clone(), Some(row.clone()));
                }
                Mutation::Delete {
                    table_id: mutation_table,
                    key,
                } if *mutation_table == table_id => {
                    overlay.insert(key.clone(), None);
                }
                _ => {}
            }
        }

        let mut batch = Vec::with_capacity(batch_rows);
        if let Some(rows) = self.tables.get(&table_id) {
            for (key, versions) in rows {
                let row = overlay.remove(key).unwrap_or_else(|| {
                    versions
                        .iter()
                        .find(|version| version.sequence <= transaction.read_sequence())
                        .and_then(|version| version.row.clone())
                });
                if let Some(row) = row {
                    batch.push((key.clone(), row));
                    if batch.len() == batch_rows {
                        consume(std::mem::take(&mut batch))?;
                        batch.reserve(batch_rows);
                    }
                }
            }
        }
        for (key, row) in overlay {
            if let Some(row) = row {
                batch.push((key, row));
                if batch.len() == batch_rows {
                    consume(std::mem::take(&mut batch))?;
                    batch.reserve(batch_rows);
                }
            }
        }
        if !batch.is_empty() {
            consume(batch)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn scan_latest(&self, table_id: Uuid, mutations: &[Mutation]) -> Vec<(Key, Row)> {
        let mut visible = BTreeMap::new();
        if let Some(rows) = self.tables.get(&table_id) {
            for (key, versions) in rows {
                if let Some(row) = versions.first().and_then(|version| version.row.clone()) {
                    visible.insert(key.clone(), row);
                }
            }
        }
        for mutation in mutations {
            match mutation {
                Mutation::Put {
                    table_id: mutation_table,
                    key,
                    row,
                } if *mutation_table == table_id => {
                    visible.insert(key.clone(), row.clone());
                }
                Mutation::Delete {
                    table_id: mutation_table,
                    key,
                } if *mutation_table == table_id => {
                    visible.remove(key);
                }
                _ => {}
            }
        }
        visible.into_iter().collect()
    }

    pub fn validate(&self, transaction: &Transaction) -> EngineResult<()> {
        transaction.ensure_active()?;
        for committed in self
            .history
            .iter()
            .filter(|entry| entry.sequence > transaction.started_at_sequence)
        {
            for (table_id, key) in &committed.writes {
                if transaction
                    .mutations
                    .iter()
                    .any(|mutation| mutation.table_id() == *table_id && mutation.key() == key)
                {
                    return Err(EngineError::serialization_failure(
                        "concurrent write changed a row written by this transaction",
                    ));
                }
                if transaction.isolation == IsolationLevel::Serializable
                    && transaction
                        .read_ranges
                        .iter()
                        .any(|range| range.contains(*table_id, key))
                {
                    return Err(EngineError::serialization_failure(
                        "concurrent write intersects a serializable read range",
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn apply(&mut self, sequence: u64, mutations: &[Mutation]) -> EngineResult<()> {
        if sequence != self.committed_sequence + 1 {
            return Err(EngineError::new(
                "XX001",
                format!(
                    "commit sequence gap: expected {}, got {sequence}",
                    self.committed_sequence + 1
                ),
            ));
        }
        let oldest_read_sequence = self
            .active_snapshots
            .oldest_read_sequence()
            .unwrap_or(sequence);
        let mut writes = Vec::with_capacity(mutations.len());
        for mutation in mutations {
            let table_id = mutation.table_id();
            let key = mutation.key().clone();
            let existed = self.get_latest(table_id, &key).is_some();
            let row = match mutation {
                Mutation::Put { row, .. } => Some(row.clone()),
                Mutation::Delete { .. } => None,
            };
            if let Some(count) = self.table_row_counts.get_mut(&table_id)
                && !self.unknown_table_row_counts.contains(&table_id)
            {
                match (existed, row.is_some()) {
                    (false, true) => {
                        *count = count
                            .checked_add(1)
                            .ok_or_else(|| EngineError::new("22003", "table row count overflow"))?;
                    }
                    (true, false) => {
                        *count = count.checked_sub(1).ok_or_else(|| {
                            EngineError::new("XX001", "table row count underflow")
                        })?;
                    }
                    _ => {}
                }
            } else if !self.unknown_table_row_counts.contains(&table_id) {
                let count = u64::from(row.is_some() && !existed);
                self.table_row_counts.insert(table_id, count);
            }
            let versions = self
                .tables
                .entry(table_id)
                .or_default()
                .entry(key.clone())
                .or_default();
            versions.insert(0, RowVersion { sequence, row });
            truncate_inactive_versions(versions, oldest_read_sequence);
            writes.push((table_id, key));
        }
        self.committed_sequence = sequence;
        self.history
            .push_back(CommittedWriteSet { sequence, writes });
        self.prune_inactive_history();
        Ok(())
    }

    #[must_use]
    pub fn checkpoint_rows(&self) -> HashMap<Uuid, Vec<(Key, Row)>> {
        self.checkpoint_rows_for(&self.tables.keys().copied().collect())
    }

    #[must_use]
    pub fn checkpoint_rows_for(&self, table_ids: &HashSet<Uuid>) -> HashMap<Uuid, Vec<(Key, Row)>> {
        self.tables
            .iter()
            .filter(|(table_id, _)| table_ids.contains(table_id))
            .map(|(table_id, rows)| {
                let rows = rows
                    .iter()
                    .filter_map(|(key, versions)| {
                        versions
                            .first()
                            .and_then(|version| version.row.clone())
                            .map(|row| (key.clone(), row))
                    })
                    .collect();
                (*table_id, rows)
            })
            .collect()
    }

    #[must_use]
    pub fn checkpoint_changes_after(
        &self,
        sequence: u64,
    ) -> HashMap<Uuid, Vec<(Key, Option<Row>)>> {
        self.checkpoint_changes_after_excluding(sequence, &HashSet::new())
    }

    #[must_use]
    pub fn checkpoint_changes_after_excluding(
        &self,
        sequence: u64,
        excluded_table_ids: &HashSet<Uuid>,
    ) -> HashMap<Uuid, Vec<(Key, Option<Row>)>> {
        self.tables
            .iter()
            .filter(|(table_id, _)| !excluded_table_ids.contains(table_id))
            .filter_map(|(table_id, rows)| {
                let changes = rows
                    .iter()
                    .filter_map(|(key, versions)| {
                        versions
                            .first()
                            .filter(|version| version.sequence > sequence)
                            .map(|version| (key.clone(), version.row.clone()))
                    })
                    .collect::<Vec<_>>();
                (!changes.is_empty()).then_some((*table_id, changes))
            })
            .collect()
    }

    pub fn restore_checkpoint_sequence(&mut self, sequence: u64) -> EngineResult<()> {
        if self.committed_sequence != 0 {
            return Err(EngineError::new(
                "XX001",
                "checkpoint sequence can only initialize an empty runtime",
            ));
        }
        self.committed_sequence = sequence;
        Ok(())
    }

    pub fn restore_checkpoint_table(
        &mut self,
        table_id: Uuid,
        sequence: u64,
        rows: Vec<(Key, Row)>,
    ) -> EngineResult<()> {
        let row_count = u64::try_from(rows.len())
            .map_err(|_| EngineError::new("22003", "table row count overflow"))?;
        self.restore_checkpoint_row_count(table_id, Some(row_count));
        self.restore_checkpoint_entries(
            table_id,
            sequence,
            rows.into_iter().map(|(key, row)| (key, Some(row))),
        )
    }

    pub fn restore_checkpoint_entries(
        &mut self,
        table_id: Uuid,
        sequence: u64,
        entries: impl IntoIterator<Item = (Key, Option<Row>)>,
    ) -> EngineResult<()> {
        if sequence > self.committed_sequence {
            return Err(EngineError::new(
                "XX001",
                "checkpoint table is newer than the recovered runtime",
            ));
        }
        let oldest_read_sequence = self
            .active_snapshots
            .oldest_read_sequence()
            .unwrap_or(self.committed_sequence);
        let table = self.tables.entry(table_id).or_default();
        for (key, row) in entries {
            let versions = table.entry(key).or_default();
            if let Some(existing) = versions.iter().find(|version| version.sequence == sequence) {
                if existing.row != row {
                    return Err(EngineError::new(
                        "XX001",
                        "conflicting checkpoint entries share a table key and sequence",
                    ));
                }
                truncate_inactive_versions(versions, oldest_read_sequence);
                continue;
            }
            let position = versions
                .iter()
                .position(|version| version.sequence < sequence)
                .unwrap_or(versions.len());
            versions.insert(position, RowVersion { sequence, row });
            // Checkpoint restoration may be a point load from a single SST
            // block. Prune only this key here; scanning every row in every
            // table made each lazy block restore scale with the whole
            // database. A later explicit/global prune still handles keys that
            // were not touched by this restore.
            truncate_inactive_versions(versions, oldest_read_sequence);
        }
        self.prune_inactive_history();
        Ok(())
    }

    pub fn evict_checkpoint_table(&mut self, table_id: Uuid, sequence: u64) -> usize {
        // The checkpoint can serve snapshots at or after its sequence. Only an
        // older active snapshot still depends on the pre-checkpoint versions
        // retained in this runtime.
        if self
            .oldest_active_snapshot()
            .is_some_and(|oldest| oldest < sequence)
        {
            return 0;
        }
        self.prune_inactive_versions();
        let Some(rows) = self.tables.get_mut(&table_id) else {
            return 0;
        };
        let mut evicted = 0;
        rows.retain(|_, versions| {
            let before = versions.len();
            versions.retain(|version| version.sequence > sequence);
            evicted += before - versions.len();
            !versions.is_empty()
        });
        if rows.is_empty() {
            self.tables.remove(&table_id);
        }
        evicted
    }

    pub fn evict_checkpoint_keys(&mut self, table_id: Uuid, sequence: u64, keys: &[Key]) -> usize {
        if self
            .oldest_active_snapshot()
            .is_some_and(|oldest| oldest < sequence)
        {
            return 0;
        }
        let Some(rows) = self.tables.get_mut(&table_id) else {
            return 0;
        };
        let mut evicted = 0;
        for key in keys {
            let remove_key = if let Some(versions) = rows.get_mut(key) {
                let before = versions.len();
                versions.retain(|version| version.sequence > sequence);
                evicted += before - versions.len();
                versions.is_empty()
            } else {
                false
            };
            if remove_key {
                rows.remove(key);
            }
        }
        if rows.is_empty() {
            self.tables.remove(&table_id);
        }
        evicted
    }

    pub fn drop_table_data(&mut self, table_id: Uuid) {
        self.tables.remove(&table_id);
        self.table_row_counts.remove(&table_id);
        self.unknown_table_row_counts.remove(&table_id);
        for write_set in &mut self.history {
            write_set.writes.retain(|(table, _)| *table != table_id);
        }
    }

    pub fn prune_inactive_versions(&mut self) {
        self.prune_inactive_history();
        let oldest_read_sequence = self
            .active_snapshots
            .oldest_read_sequence()
            .unwrap_or(self.committed_sequence);
        for rows in self.tables.values_mut() {
            for versions in rows.values_mut() {
                truncate_inactive_versions(versions, oldest_read_sequence);
            }
        }
    }

    fn prune_inactive_history(&mut self) {
        let oldest_validation_sequence = self
            .active_snapshots
            .oldest_validation_sequence()
            .unwrap_or(self.committed_sequence);
        while self
            .history
            .front()
            .is_some_and(|entry| entry.sequence <= oldest_validation_sequence)
        {
            self.history.pop_front();
        }
    }

    #[doc(hidden)]
    #[must_use]
    pub fn retained_history_len(&self) -> usize {
        self.history.len()
    }

    #[doc(hidden)]
    #[must_use]
    pub fn retained_row_version_count(&self) -> usize {
        self.tables
            .values()
            .flat_map(BTreeMap::values)
            .map(Vec::len)
            .sum()
    }
}

fn truncate_inactive_versions(versions: &mut Vec<RowVersion>, oldest_read_sequence: u64) {
    let keep = versions
        .iter()
        .position(|version| version.sequence <= oldest_read_sequence)
        .map_or(versions.len(), |position| position + 1);
    versions.truncate(keep);
}
