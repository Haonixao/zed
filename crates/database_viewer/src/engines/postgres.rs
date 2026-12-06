use std::process::Command;

use crate::engines::{
    ColumnInfo, DatabaseEngine, TableDataQuery, TableDataResult, TerminalLaunchSpec,
};
use crate::models::HostConfig;

pub struct PostgresEngine;

impl PostgresEngine {
    fn psql_command(connection_string: &str) -> Command {
        let mut cmd = Command::new("psql");
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        cmd.args([
            "-X",
            "-w",
            "-v",
            "ON_ERROR_STOP=1",
            "-d",
            connection_string,
        ]);
        cmd
    }

    fn quote_ident(ident: &str) -> String {
        format!("\"{}\"", ident.replace('"', "\"\""))
    }

    fn quote_literal(value: &str) -> String {
        format!("'{}'", value.replace('\'', "''"))
    }

    fn run_json(connection_string: &str, sql: &str) -> Result<Vec<serde_json::Value>, String> {
        let clean_sql = sql.trim().trim_end_matches(';');
        let wrapped_sql = format!(
            "SELECT COALESCE(json_agg(t), '[]'::json) FROM ({}) t",
            clean_sql
        );
        let output = Self::psql_command(connection_string)
            .args(["-q", "-t", "-A", "-c", &wrapped_sql])
            .output()
            .map_err(|e| format!("Failed to execute psql: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(if detail.is_empty() {
                format!("psql exited with status {}", output.status)
            } else {
                detail
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(vec![]);
        }

        serde_json::from_str::<Vec<serde_json::Value>>(trimmed)
            .map_err(|e| format!("JSON parse error: {}", e))
    }
}

impl DatabaseEngine for PostgresEngine {
    fn list_schemas(&self, connection_string: &str) -> Result<Vec<String>, String> {
        let sql = r#"
            SELECT nspname AS schema_name
            FROM pg_catalog.pg_namespace
            WHERE nspname !~ '^pg_'
            AND nspname <> 'information_schema'
            ORDER BY nspname
        "#;

        let data = Self::run_json(connection_string, sql)?;

        let schemas = data
            .iter()
            .filter_map(|row| {
                row.get("schema_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .collect();

        Ok(schemas)
    }

    fn list_tables(&self, connection_string: &str, schema: &str) -> Result<Vec<String>, String> {
        let sql = format!(
            r#"
                SELECT table_name
                FROM information_schema.tables
                WHERE table_schema = {}
                ORDER BY table_name
            "#,
            Self::quote_literal(schema)
        );

        let data = Self::run_json(connection_string, &sql)?;

        let tables = data
            .iter()
            .filter_map(|row| {
                row.get("table_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .collect();

        Ok(tables)
    }

    fn fetch_table_data(
        &self,
        connection_string: &str,
        query: &TableDataQuery<'_>,
    ) -> Result<TableDataResult, String> {
        let full_table = if query.schema.is_empty() {
            Self::quote_ident(query.table)
        } else {
            format!(
                "{}.{}",
                Self::quote_ident(query.schema),
                Self::quote_ident(query.table)
            )
        };

        let cols_sql = format!(
            "SELECT column_name FROM information_schema.columns
             WHERE table_schema = {} AND table_name = {} ORDER BY ordinal_position",
            Self::quote_literal(query.schema),
            Self::quote_literal(query.table)
        );

        let cols_rows = Self::run_json(connection_string, &cols_sql)?;
        let mut select = "*".to_string();

        let columns: Vec<ColumnInfo> = cols_rows
            .iter()
            .filter_map(|row| {
                let name = row.get("column_name")?.as_str()?.to_string();
                Some(ColumnInfo { name })
            })
            .collect();

        if !columns.is_empty() {
            select = columns
                .iter()
                .map(|c| Self::quote_ident(&c.name))
                .collect::<Vec<_>>()
                .join(", ");
        }

        let clean_where = query.where_clause.trim().trim_end_matches(';');
        let where_part = if clean_where.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clean_where)
        };

        let clean_order = query.order_by.trim().trim_end_matches(';');
        let order_part = if !clean_order.is_empty() {
            format!("ORDER BY {}", clean_order)
        } else if let Some(col) = query.sort_column {
            format!("ORDER BY {} {}", Self::quote_ident(col), query.sort_direction)
        } else {
            String::new()
        };

        let sql = format!(
            "SELECT {} FROM {} {} {} LIMIT {} OFFSET {}",
            select, full_table, where_part, order_part, query.limit, query.offset
        );

        let rows = Self::run_json(connection_string, &sql)?;

        let count_sql = format!("SELECT COUNT(*) AS cnt FROM {} {}", full_table, where_part);
        let count_rows = Self::run_json(connection_string, &count_sql)?;
        let total_rows = count_rows
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(rows.len());

        Ok(TableDataResult {
            columns,
            rows,
            total_rows,
        })
    }

    fn fetch_ddl(
        &self,
        connection_string: &str,
        schema: &str,
        table: &str,
    ) -> Result<String, String> {
        let target = if schema.is_empty() {
            Self::quote_ident(table)
        } else {
            format!("{}.{}", Self::quote_ident(schema), Self::quote_ident(table))
        };
        let meta_cmd = format!("\\d+ {}", target);

        let output = Self::psql_command(connection_string)
            .args(["-c", &meta_cmd])
            .output()
            .map_err(|e| format!("Failed to execute psql: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(if detail.is_empty() {
                format!("psql exited with status {}", output.status)
            } else {
                detail
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    fn terminal_command(&self, host: &HostConfig) -> TerminalLaunchSpec {
        TerminalLaunchSpec {
            task_id: format!("psql-{}", host.id),
            label: format!("psql — {}", host.name),
            command_label: format!("psql -d \"{}\"", host.name),
            command: "psql".to_string(),
            args: vec!["-d".to_string(), host.connection_string.clone()],
        }
    }
}
