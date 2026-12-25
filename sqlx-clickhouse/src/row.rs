use std::borrow::Cow;

use bytes::Bytes;

use crate::column::{ColumnIndex, Columns};
use crate::error::Error;
use crate::protocol::reader::Reader;
use crate::{ClickHouse, ClickHouseColumn, ClickHouseValueRef};

pub(crate) use sqlx_core::row::*;

/// Implementation of [`Row`] for ClickHouse.
pub struct ClickHouseRow {
    pub(crate) columns: Columns,
    pub(crate) data: Bytes,
    /// The end of each value in `data`.
    pub(crate) ends: Box<[usize]>,
}

impl Row for ClickHouseRow {
    type Database = ClickHouse;

    fn columns(&self) -> &[ClickHouseColumn] {
        &self.columns.columns
    }

    fn try_get_raw<I>(&self, index: I) -> Result<ClickHouseValueRef<'_>, Error>
    where
        I: ColumnIndex<Self>,
    {
        let index = index.index(self)?;
        let start = index.checked_sub(1).map_or(0, |i| self.ends[i]);
        let ty = Cow::Borrowed(&self.columns.columns[index].type_info);

        Reader::new(&self.data[start..self.ends[index]])
            .value(ty)
            .map(|value| value.with_row(&self.data))
            .map_err(|source| Error::ColumnDecode {
                index: format!("{index:?}"),
                source: source.into(),
            })
    }
}

impl ColumnIndex<ClickHouseRow> for &'_ str {
    fn index(&self, row: &ClickHouseRow) -> Result<usize, Error> {
        row.columns
            .names
            .get(*self)
            .ok_or_else(|| Error::ColumnNotFound((*self).into()))
            .copied()
    }
}

impl std::fmt::Debug for ClickHouseRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        debug_row(self, f)
    }
}
