pub mod postgres;

use crate::models::{DatabaseEngineKind, HostConfig};

#[derive(Debug, Clone)]
pub struct ColumnInfo {
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct TableDataQuery<'a> {
    pub schema: &'a str,
    pub table: &'a str,
    pub limit: usize,
    pub offset: usize,
    pub where_clause: &'a str,
    pub order_by: &'a str,
    pub sort_column: Option<&'a str>,
    pub sort_direction: &'a str,
}

#[derive(Debug, Clone)]
pub struct TableDataResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<serde_json::Value>,
    pub total_rows: usize,
}

#[derive(Debug, Clone)]
pub struct TerminalLaunchSpec {
    pub task_id: String,
    pub label: String,
    pub command_label: String,
    pub command: String,
    pub args: Vec<String>,
}

pub trait DatabaseEngine: Send + Sync {
    fn list_schemas(&self, connection_string: &str) -> Result<Vec<String>, String>;
    fn list_tables(&self, connection_string: &str, schema: &str) -> Result<Vec<String>, String>;
    fn fetch_table_data(
        &self,
        connection_string: &str,
        query: &TableDataQuery<'_>,
    ) -> Result<TableDataResult, String>;
    fn fetch_ddl(
        &self,
        connection_string: &str,
        schema: &str,
        table: &str,
    ) -> Result<String, String>;
    fn terminal_command(&self, host: &HostConfig) -> TerminalLaunchSpec;
}

static POSTGRES_ENGINE: postgres::PostgresEngine = postgres::PostgresEngine;

pub fn engine_for(kind: DatabaseEngineKind) -> &'static dyn DatabaseEngine {
    match kind {
        DatabaseEngineKind::Postgres => &POSTGRES_ENGINE,
    }
}
