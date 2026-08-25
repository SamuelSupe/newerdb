use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{DataType, EngineError, EngineResult, Value};
use newerdb_sql::{CreateTrigger, Expr, Query};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    pub format_version: u16,
    pub databases: BTreeMap<String, DatabaseCatalog>,
    pub users: BTreeMap<String, UserCatalog>,
    pub roles: BTreeMap<String, RoleCatalog>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self {
            format_version: 1,
            databases: BTreeMap::new(),
            users: BTreeMap::new(),
            roles: BTreeMap::new(),
        }
    }
}

impl Catalog {
    pub fn create_database(&mut self, name: &str) -> EngineResult<Uuid> {
        let name = canonical_identifier(name);
        if self.databases.contains_key(&name) {
            return Err(EngineError::new(
                "42P04",
                format!("database {name} already exists"),
            ));
        }
        let id = Uuid::now_v7();
        self.databases
            .insert(name.clone(), DatabaseCatalog::new(id, name));
        Ok(id)
    }

    pub fn database(&self, name: &str) -> EngineResult<&DatabaseCatalog> {
        let name = canonical_identifier(name);
        self.databases
            .get(&name)
            .ok_or_else(|| EngineError::new("3D000", format!("database {name} does not exist")))
    }

    pub fn database_mut(&mut self, name: &str) -> EngineResult<&mut DatabaseCatalog> {
        let name = canonical_identifier(name);
        self.databases
            .get_mut(&name)
            .ok_or_else(|| EngineError::new("3D000", format!("database {name} does not exist")))
    }

    pub fn create_user(&mut self, name: &str, password_hash: String) -> EngineResult<()> {
        let name = canonical_identifier(name);
        if self.users.contains_key(&name) {
            return Err(EngineError::new(
                "42710",
                format!("user {name} already exists"),
            ));
        }
        self.users.insert(
            name.clone(),
            UserCatalog {
                name,
                password_hash,
                roles: BTreeSet::new(),
                grants: Vec::new(),
                disabled: false,
            },
        );
        Ok(())
    }

    pub fn create_role(&mut self, name: &str) -> EngineResult<()> {
        let name = canonical_identifier(name);
        if self.roles.contains_key(&name) {
            return Err(EngineError::new(
                "42710",
                format!("role {name} already exists"),
            ));
        }
        self.roles.insert(
            name.clone(),
            RoleCatalog {
                name,
                grants: Vec::new(),
            },
        );
        Ok(())
    }

    pub fn grant_instance_admin(&mut self, username: &str) -> EngineResult<()> {
        const ADMIN_ROLE: &str = "NEWERDB_ADMIN";
        if !self.roles.contains_key(ADMIN_ROLE) {
            self.create_role(ADMIN_ROLE)?;
            self.roles
                .get_mut(ADMIN_ROLE)
                .expect("role was created")
                .grants
                .push(Grant {
                    object: "INSTANCE".to_owned(),
                    privilege: Privilege::InstanceAdmin,
                    with_grant_option: true,
                });
        }
        self.users
            .get_mut(&canonical_identifier(username))
            .ok_or_else(|| EngineError::new("42704", "user does not exist"))?
            .roles
            .insert(ADMIN_ROLE.to_owned());
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DatabaseCatalog {
    pub id: Uuid,
    pub name: String,
    pub schema_version: u64,
    pub schemas: BTreeMap<String, SchemaCatalog>,
}

impl DatabaseCatalog {
    #[must_use]
    pub fn new(id: Uuid, name: String) -> Self {
        let mut schemas = BTreeMap::new();
        schemas.insert("PUBLIC".to_owned(), SchemaCatalog::new("PUBLIC"));
        Self {
            id,
            name,
            schema_version: 1,
            schemas,
        }
    }

    pub fn create_schema(&mut self, name: &str) -> EngineResult<()> {
        let name = canonical_identifier(name);
        if self.schemas.contains_key(&name) {
            return Err(EngineError::new(
                "42P06",
                format!("schema {name} already exists"),
            ));
        }
        self.schemas.insert(name.clone(), SchemaCatalog::new(name));
        self.schema_version += 1;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaCatalog {
    pub id: Uuid,
    pub name: String,
    pub tables: BTreeMap<String, TableCatalog>,
    #[serde(default)]
    pub views: BTreeMap<String, ViewCatalog>,
}

impl SchemaCatalog {
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::now_v7(),
            name: name.into(),
            tables: BTreeMap::new(),
            views: BTreeMap::new(),
        }
    }

    pub fn create_table(
        &mut self,
        name: &str,
        columns: Vec<ColumnDefinition>,
        primary_key: Vec<String>,
        unique_constraints: Vec<Vec<String>>,
        checks: Vec<Expr>,
        foreign_keys: Vec<ForeignKeyDefinition>,
    ) -> EngineResult<Uuid> {
        let name = canonical_identifier(name);
        if self.tables.contains_key(&name) || self.views.contains_key(&name) {
            return Err(EngineError::new(
                "42P07",
                format!("table {name} already exists"),
            ));
        }
        validate_columns(&columns, &primary_key, &unique_constraints)?;
        let id = Uuid::now_v7();
        self.tables.insert(
            name.clone(),
            TableCatalog {
                id,
                name,
                schema_version: 1,
                columns,
                primary_key: primary_key
                    .into_iter()
                    .map(|column| canonical_identifier(&column))
                    .collect(),
                unique_constraints,
                checks,
                foreign_keys,
                indexes: BTreeMap::new(),
                triggers: BTreeMap::new(),
                statistics: TableStatistics::default(),
            },
        );
        Ok(id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewCatalog {
    pub id: Uuid,
    pub name: String,
    pub columns: Vec<String>,
    pub query: Query,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableCatalog {
    pub id: Uuid,
    pub name: String,
    pub schema_version: u64,
    pub columns: Vec<ColumnDefinition>,
    pub primary_key: Vec<String>,
    pub unique_constraints: Vec<Vec<String>>,
    pub checks: Vec<Expr>,
    pub foreign_keys: Vec<ForeignKeyDefinition>,
    pub indexes: BTreeMap<String, IndexCatalog>,
    pub triggers: BTreeMap<String, TriggerCatalog>,
    #[serde(default)]
    pub statistics: TableStatistics,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableStatistics {
    pub row_count: u64,
    pub analyzed_sequence: u64,
    pub columns: BTreeMap<String, ColumnStatistics>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnStatistics {
    pub null_count: u64,
    pub distinct_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDefinition {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
    pub default: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexCatalog {
    pub id: Uuid,
    pub name: String,
    pub columns: Vec<String>,
    #[serde(default)]
    pub key_expressions: Vec<Expr>,
    #[serde(default)]
    pub predicate: Option<Expr>,
    pub unique: bool,
    #[serde(default)]
    pub enforces_unique: bool,
    pub state: IndexState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum IndexState {
    Building,
    CatchingUp,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKeyDefinition {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_table: Uuid,
    pub referenced_columns: Vec<String>,
    pub on_delete: ForeignKeyAction,
    pub on_update: ForeignKeyAction,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum ForeignKeyAction {
    Restrict,
    Cascade,
    SetNull,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriggerCatalog {
    pub id: Uuid,
    pub name: String,
    pub creation_sequence: u64,
    pub definition: CreateTrigger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserCatalog {
    pub name: String,
    pub password_hash: String,
    pub roles: BTreeSet<String>,
    #[serde(default)]
    pub grants: Vec<Grant>,
    pub disabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleCatalog {
    pub name: String,
    pub grants: Vec<Grant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    pub object: String,
    pub privilege: Privilege,
    #[serde(default)]
    pub with_grant_option: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Privilege {
    InstanceAdmin,
    Connect,
    Usage,
    Create,
    Select,
    Insert,
    Update,
    Delete,
    References,
    Execute,
}

fn validate_columns(
    columns: &[ColumnDefinition],
    primary_key: &[String],
    unique_constraints: &[Vec<String>],
) -> EngineResult<()> {
    if columns.is_empty() {
        return Err(EngineError::new(
            "42601",
            "table must contain at least one column",
        ));
    }
    let names: BTreeSet<String> = columns
        .iter()
        .map(|column| canonical_identifier(&column.name))
        .collect();
    if names.len() != columns.len() {
        return Err(EngineError::new("42701", "duplicate column name"));
    }
    for column in primary_key {
        if !names.contains(&canonical_identifier(column)) {
            return Err(EngineError::new(
                "42703",
                format!("primary-key column {column} does not exist"),
            ));
        }
    }
    for constraint in unique_constraints {
        if constraint.is_empty() {
            return Err(EngineError::new(
                "42601",
                "UNIQUE constraint must contain a column",
            ));
        }
        for column in constraint {
            if !names.contains(&canonical_identifier(column)) {
                return Err(EngineError::new(
                    "42703",
                    format!("unique-constraint column {column} does not exist"),
                ));
            }
        }
    }
    Ok(())
}

fn canonical_identifier(name: &str) -> String {
    name.to_uppercase()
}
