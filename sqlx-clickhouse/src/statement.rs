use either::Either;
use sqlx_core::sql_str::SqlStr;

use crate::column::{ColumnIndex, Columns};
use crate::error::Error;
use crate::{ClickHouse, ClickHouseArguments, ClickHouseColumn, ClickHouseTypeInfo};

pub(crate) use sqlx_core::statement::*;

/// Implementation of [`Statement`] for ClickHouse.
///
/// ClickHouse does not have prepared statements on the server. To prepare a statement, the driver
/// asks the server to analyze it.
#[derive(Debug, Clone)]
pub struct ClickHouseStatement {
    pub(crate) sql: SqlStr,
    pub(crate) columns: Columns,
    pub(crate) parameters: Either<Vec<ClickHouseTypeInfo>, usize>,
}

impl Statement for ClickHouseStatement {
    type Database = ClickHouse;

    fn into_sql(self) -> SqlStr {
        self.sql
    }

    fn sql(&self) -> &SqlStr {
        &self.sql
    }

    fn parameters(&self) -> Option<Either<&[ClickHouseTypeInfo], usize>> {
        Some(match &self.parameters {
            Either::Left(types) => Either::Left(types),
            Either::Right(count) => Either::Right(*count),
        })
    }

    fn columns(&self) -> &[ClickHouseColumn] {
        &self.columns.columns
    }

    impl_statement_query!(ClickHouseArguments);
}

impl ColumnIndex<ClickHouseStatement> for &'_ str {
    fn index(&self, statement: &ClickHouseStatement) -> Result<usize, Error> {
        statement
            .columns
            .names
            .get(*self)
            .ok_or_else(|| Error::ColumnNotFound((*self).into()))
            .copied()
    }
}
