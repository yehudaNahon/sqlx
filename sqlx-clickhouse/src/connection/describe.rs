use futures_util::TryStreamExt;
use serde::Deserialize;
use sqlx_core::query_scalar::query_scalar;
use sqlx_core::sql_str::{AssertSqlSafe, SqlStr};

use super::request::Query;
use crate::column::Columns;
use crate::error::Error;
use crate::executor::Executor;
use crate::protocol::bind;
use crate::protocol::sql::{self, StatementKind};
use crate::row::Row;
use crate::{ClickHouseConnection, ClickHouseStatement, ClickHouseTypeInfo};

impl ClickHouseConnection {
    /// Let the server check a statement, without its execution.
    pub(super) async fn analyze(
        &mut self,
        sql: SqlStr,
        types: &[ClickHouseTypeInfo],
    ) -> Result<ClickHouseStatement, Error> {
        let parameters = bind::parameters(sql.as_str(), types)?;
        let example = bind::with_example_values(sql.as_str(), types);
        let columns = match &sql::split(&example)[..] {
            [statement] => self.describe_statement(statement).await?,
            statements => {
                return Err(err_protocol!(
                    "expected one statement but the query has {}",
                    statements.len()
                ))
            }
        };
        Ok(ClickHouseStatement {
            sql,
            columns,
            parameters,
        })
    }

    /// Get the columns of a result. The driver runs a `Metadata` statement for this, because it is
    /// fast and does not change data.
    async fn describe_statement(&mut self, statement: &str) -> Result<Columns, Error> {
        match sql::kind(statement) {
            StatementKind::Select => {
                let columns = self.describe_table(&format!("({statement}\n)")).await?;
                Ok(Columns::new(
                    columns.into_iter().map(|column| (column.name, column.ty)),
                ))
            }
            StatementKind::Metadata => {
                let query = Query::new(statement, StatementKind::Metadata);
                let response = self.inner.execute(query).await?;
                let rows = self.inner.rows(&response).await?;
                Ok(rows.map(|rows| rows.columns).unwrap_or_default())
            }
            StatementKind::Insert => {
                self.check(&format!("EXPLAIN PIPELINE {}", sql::before_data(statement)))
                    .await
            }
            StatementKind::Session | StatementKind::Access | StatementKind::Other => {
                self.check(&format!("EXPLAIN AST {statement}")).await
            }
        }
    }

    async fn check(&mut self, statement: &str) -> Result<Columns, Error> {
        let query = Query::new(statement, StatementKind::Metadata);
        self.inner.execute(query).await?;
        Ok(Columns::default())
    }

    /// Get the columns of a table or of a query in parentheses.
    pub(crate) async fn describe_table(&mut self, table: &str) -> Result<Vec<TableColumn>, Error> {
        if self.inner.transaction.is_open() {
            return self.explain_table(table).await;
        }
        let sql = format!("DESCRIBE TABLE {table}");
        (&mut *self)
            .fetch(AssertSqlSafe(sql))
            .and_then(|row| async move {
                Ok(TableColumn {
                    name: row.try_get("name")?,
                    ty: row.try_get::<&str, _>("type")?.parse()?,
                    accepts_data: matches!(row.try_get("default_type")?, "" | "DEFAULT"),
                })
            })
            .try_collect()
            .await
    }

    /// The same as `describe_table()`, but for a transaction, where `DESCRIBE` is not possible.
    async fn explain_table(&mut self, table: &str) -> Result<Vec<TableColumn>, Error> {
        let sql = format!("EXPLAIN PLAN json = 1, header = 1 SELECT * FROM {table}");
        let lines: Vec<String> = query_scalar(AssertSqlSafe(sql)).fetch_all(self).await?;
        let [explain]: [Explain; 1] = serde_json::from_str(&lines.join("\n"))
            .map_err(|error| err_protocol!("cannot read the query plan: {error}"))?;
        explain
            .plan
            .header
            .into_iter()
            .map(|column| {
                Ok(TableColumn {
                    name: column.name,
                    ty: column.ty.parse()?,
                    accepts_data: true,
                })
            })
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Explain {
    plan: Plan,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Plan {
    header: Vec<PlanColumn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PlanColumn {
    name: String,
    #[serde(rename = "Type")]
    ty: String,
}

/// A column that the server calculates, such as a `MATERIALIZED` column, does not accept data.
pub(crate) struct TableColumn {
    pub(crate) name: String,
    pub(crate) ty: ClickHouseTypeInfo,
    pub(crate) accepts_data: bool,
}
