use std::collections::HashSet;

use newerdb_engine::{DatabaseRuntime, IsolationLevel, Key, Mutation, Transaction, Value};
use uuid::Uuid;

const TABLE_ID: Uuid = Uuid::from_u128(0xfeed);
const OTHER_TABLE_ID: Uuid = Uuid::from_u128(0xbeef);

fn key(value: u64) -> Key {
    Key(value.to_be_bytes().to_vec())
}

fn put(key_value: u64, value: i64) -> Mutation {
    Mutation::Put {
        table_id: TABLE_ID,
        key: key(key_value),
        row: vec![Value::BigInt(value)],
    }
}

fn put_for(table_id: Uuid, key_value: u64, value: i64) -> Mutation {
    Mutation::Put {
        table_id,
        key: key(key_value),
        row: vec![Value::BigInt(value)],
    }
}

fn delete(key_value: u64) -> Mutation {
    Mutation::Delete {
        table_id: TABLE_ID,
        key: key(key_value),
    }
}

fn current_value(runtime: &DatabaseRuntime, transaction: &Transaction, key_value: u64) -> i64 {
    match runtime
        .get(transaction, TABLE_ID, &key(key_value))
        .expect("row should be visible")
        .as_slice()
    {
        [Value::BigInt(value)] => *value,
        row => panic!("unexpected row shape: {row:?}"),
    }
}

#[test]
fn cloned_transactions_share_one_snapshot_lease() {
    let runtime = DatabaseRuntime::default();
    let transaction = runtime.begin(IsolationLevel::Serializable);
    assert_eq!(runtime.active_snapshot_count(), 1);
    assert_eq!(runtime.oldest_active_snapshot(), Some(0));

    let clone = transaction.clone();
    assert_eq!(runtime.active_snapshot_count(), 1);
    drop(transaction);
    assert_eq!(runtime.active_snapshot_count(), 1);
    assert_eq!(runtime.oldest_active_snapshot(), Some(0));

    drop(clone);
    assert_eq!(runtime.active_snapshot_count(), 0);
    assert_eq!(runtime.oldest_active_snapshot(), None);
}

#[test]
fn serializable_snapshot_retains_old_versions_until_release_then_prunes() {
    let mut runtime = DatabaseRuntime::default();
    runtime
        .apply(1, &[put(1, 1)])
        .expect("initial version should apply");
    let old_snapshot = runtime.begin(IsolationLevel::Serializable);
    assert_eq!(old_snapshot.read_sequence(), 1);
    assert_eq!(runtime.oldest_active_snapshot(), Some(1));

    for sequence in 2..=6 {
        runtime
            .apply(
                sequence,
                &[put(
                    1,
                    i64::try_from(sequence).expect("test sequence fits in BIGINT"),
                )],
            )
            .expect("version update should apply");
        assert_eq!(current_value(&runtime, &old_snapshot, 1), 1);
    }
    assert_eq!(runtime.retained_history_len(), 5);
    assert_eq!(runtime.retained_row_version_count(), 6);

    let latest = runtime.begin(IsolationLevel::ReadCommitted);
    assert_eq!(current_value(&runtime, &latest, 1), 6);
    drop(latest);
    drop(old_snapshot);
    assert_eq!(runtime.active_snapshot_count(), 0);

    runtime.prune_inactive_versions();
    assert_eq!(runtime.retained_history_len(), 0);
    assert_eq!(runtime.retained_row_version_count(), 1);
    let fresh = runtime.begin(IsolationLevel::Serializable);
    assert_eq!(current_value(&runtime, &fresh, 1), 6);
    drop(fresh);
}

#[test]
fn read_committed_refreshes_statement_snapshot_and_releases_lease() {
    let mut runtime = DatabaseRuntime::default();
    runtime
        .apply(1, &[put(1, 10)])
        .expect("initial version should apply");
    let mut transaction = runtime.begin(IsolationLevel::ReadCommitted);
    assert_eq!(runtime.active_snapshot_count(), 1);
    assert_eq!(runtime.oldest_active_snapshot(), Some(1));
    assert_eq!(current_value(&runtime, &transaction, 1), 10);

    runtime
        .apply(2, &[put(1, 20)])
        .expect("first update should apply");
    assert_eq!(
        current_value(&runtime, &transaction, 1),
        10,
        "READ COMMITTED keeps the current statement snapshot until it begins again"
    );
    assert_eq!(runtime.oldest_active_snapshot(), Some(1));
    transaction
        .begin_statement(runtime.committed_sequence)
        .expect("new READ COMMITTED statement should begin");
    assert_eq!(runtime.oldest_active_snapshot(), Some(2));
    assert_eq!(current_value(&runtime, &transaction, 1), 20);

    runtime
        .apply(3, &[put(1, 30)])
        .expect("second update should apply");
    assert_eq!(current_value(&runtime, &transaction, 1), 20);
    assert_eq!(runtime.oldest_active_snapshot(), Some(2));
    transaction
        .begin_statement(runtime.committed_sequence)
        .expect("third READ COMMITTED statement should begin");
    assert_eq!(runtime.oldest_active_snapshot(), Some(3));
    assert_eq!(current_value(&runtime, &transaction, 1), 30);

    runtime.prune_inactive_versions();
    assert_eq!(
        runtime.retained_history_len(),
        2,
        "OCC history remains pinned by the transaction start sequence"
    );
    assert_eq!(runtime.retained_row_version_count(), 1);

    drop(transaction);
    assert_eq!(runtime.active_snapshot_count(), 0);
    runtime.prune_inactive_versions();
    assert_eq!(runtime.retained_history_len(), 0);
    assert_eq!(runtime.retained_row_version_count(), 1);
}

#[test]
fn read_committed_refresh_prunes_rows_but_retains_occ_history() {
    let mut runtime = DatabaseRuntime::default();
    runtime
        .apply(1, &[put(1, 10)])
        .expect("initial version should apply");
    let mut transaction = runtime.begin(IsolationLevel::ReadCommitted);
    assert_eq!(transaction.started_at_sequence, 1);
    assert_eq!(transaction.read_sequence(), 1);

    runtime
        .apply(2, &[put(1, 20)])
        .expect("concurrent update should apply");
    assert_eq!(runtime.retained_history_len(), 1);
    assert_eq!(runtime.retained_row_version_count(), 2);

    transaction
        .begin_statement(runtime.committed_sequence)
        .expect("new READ COMMITTED statement should begin");
    assert_eq!(transaction.read_sequence(), 2);
    assert_eq!(current_value(&runtime, &transaction, 1), 20);

    runtime.prune_inactive_versions();
    assert_eq!(
        runtime.retained_row_version_count(),
        1,
        "row versions may follow the refreshed READ COMMITTED snapshot"
    );
    assert_eq!(
        runtime.retained_history_len(),
        1,
        "OCC history must remain until the active transaction started at sequence 1 ends"
    );

    transaction
        .put(TABLE_ID, key(1), vec![Value::BigInt(30)])
        .expect("conflicting write should stage before validation");
    let error = runtime
        .validate(&transaction)
        .expect_err("READ COMMITTED must reject a lost update after its snapshot refresh");
    assert_eq!(error.sqlstate, "40001");
    assert!(error.retryable);
}

#[test]
fn pruned_checkpoint_tombstone_survives_lazy_checkpoint_restore() {
    let mut source = DatabaseRuntime::default();
    source
        .apply(1, &[put(1, 99)])
        .expect("checkpoint source row should apply");
    let checkpoint_rows = source
        .checkpoint_rows()
        .remove(&TABLE_ID)
        .expect("checkpoint should contain the source row");
    source
        .apply(2, &[delete(1)])
        .expect("post-checkpoint delete should apply");
    source.prune_inactive_versions();
    assert_eq!(source.get_latest(TABLE_ID, &key(1)), None);

    let mut restored = DatabaseRuntime::default();
    restored
        .restore_checkpoint_sequence(1)
        .expect("checkpoint sequence should initialize an empty runtime");
    restored
        .apply(2, &[delete(1)])
        .expect("delete tombstone should replay after checkpoint");
    restored.prune_inactive_versions();
    assert_eq!(restored.get_latest(TABLE_ID, &key(1)), None);

    restored
        .restore_checkpoint_table(TABLE_ID, 1, checkpoint_rows)
        .expect("lazy checkpoint table restore should succeed");
    let transaction = restored.begin(IsolationLevel::Serializable);
    assert_eq!(
        restored.get(&transaction, TABLE_ID, &key(1)),
        None,
        "restoring an older checkpoint row must not resurrect a replayed delete"
    );
    assert_eq!(restored.get_latest(TABLE_ID, &key(1)), None);
    restored.prune_inactive_versions();
    assert_eq!(restored.get_latest(TABLE_ID, &key(1)), None);
}

#[test]
fn targeted_checkpoint_export_separates_full_rows_from_incremental_changes() {
    let mut runtime = DatabaseRuntime::default();
    runtime
        .apply(
            1,
            &[put_for(TABLE_ID, 1, 10), put_for(OTHER_TABLE_ID, 1, 20)],
        )
        .expect("baseline rows should apply");
    runtime
        .apply(
            2,
            &[put_for(TABLE_ID, 2, 11), put_for(OTHER_TABLE_ID, 2, 21)],
        )
        .expect("post-baseline rows should apply");

    let full_table_ids = HashSet::from([TABLE_ID]);
    let full_rows = runtime.checkpoint_rows_for(&full_table_ids);
    assert_eq!(full_rows.len(), 1);
    assert_eq!(
        full_rows
            .get(&TABLE_ID)
            .expect("target table should be fully cloned")
            .len(),
        2
    );
    assert!(
        !full_rows.contains_key(&OTHER_TABLE_ID),
        "non-target tables must not be copied into a runtime full clone"
    );

    let changes = runtime.checkpoint_changes_after_excluding(1, &full_table_ids);
    assert!(
        !changes.contains_key(&TABLE_ID),
        "a runtime full table must not also be emitted as incremental changes"
    );
    assert_eq!(
        changes
            .get(&OTHER_TABLE_ID)
            .expect("non-target changes should remain incremental"),
        &vec![(key(2), Some(vec![Value::BigInt(21)]))]
    );
}

#[test]
fn targeted_checkpoint_eviction_preserves_newer_versions_and_old_snapshots() {
    let mut runtime = DatabaseRuntime::default();
    runtime
        .restore_checkpoint_sequence(5)
        .expect("checkpoint sequence should initialize the runtime");
    runtime
        .restore_checkpoint_table(
            TABLE_ID,
            5,
            vec![
                (key(1), vec![Value::BigInt(10)]),
                (key(2), vec![Value::BigInt(20)]),
            ],
        )
        .expect("checkpoint rows should restore");
    runtime
        .apply(6, &[put(1, 11)])
        .expect("newer row version should apply");

    assert_eq!(runtime.evict_checkpoint_keys(TABLE_ID, 5, &[key(1)]), 0);
    assert_eq!(runtime.retained_row_version_count(), 2);
    let current = runtime.begin(IsolationLevel::Serializable);
    assert_eq!(current_value(&runtime, &current, 1), 11);
    assert_eq!(current_value(&runtime, &current, 2), 20);
    drop(current);

    let old_snapshot = runtime.begin(IsolationLevel::Serializable);
    runtime
        .apply(7, &[put(3, 30)])
        .expect("runtime should advance past the old snapshot");
    assert_eq!(runtime.evict_checkpoint_keys(TABLE_ID, 7, &[key(2)]), 0);
    assert_eq!(current_value(&runtime, &old_snapshot, 2), 20);
    drop(old_snapshot);
    assert_eq!(runtime.evict_checkpoint_keys(TABLE_ID, 7, &[key(2)]), 1);
}
