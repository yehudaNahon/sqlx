use futures_util::TryStreamExt;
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

    async fn describe_statement(&mut self, statement: &str) -> Result<Columns, Error> {
        match sql::kind(statement) {
            StatementKind::Select => {
                let columns = self.describe_table(&format!("({statement}\n)")).await?;
                Ok(Columns::new(
                    columns.into_iter().map(|column| (column.name, column.ty)),
                ))
            }
            // These statements are fast and do not change data.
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
            StatementKind::Session | StatementKind::Other => {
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
        let sql = format!("DESCRIBE TABLE {table}");
        (&mut *self)
            .fetch(AssertSqlSafe(sql))
            .and_then(|row| async move {
                Ok(TableColumn {
                    name: row.try_get("name")?,
                    ty: row.try_get::<&str, _>("type")?.parse()?,
                    default_kind: row.try_get("default_type")?,
                })
            })
            .try_collect()
            .await
    }
}

pub(crate) struct TableColumn {
    pub(crate) name: String,
    pub(crate) ty: ClickHouseTypeInfo,
    /// The kind of the default expression, such as `MATERIALIZED`, or an empty string.
    pub(crate) default_kind: String,
}
