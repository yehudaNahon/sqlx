use std::sync::Arc;

use crate::ext::ustr::UStr;
use crate::HashMap;
use crate::{ClickHouse, ClickHouseTypeInfo};

pub(crate) use sqlx_core::column::*;

/// Implementation of [`Column`] for ClickHouse.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "offline", derive(serde::Serialize, serde::Deserialize))]
pub struct ClickHouseColumn {
    pub(crate) ordinal: usize,
    pub(crate) name: UStr,
    pub(crate) type_info: ClickHouseTypeInfo,

    #[cfg_attr(feature = "offline", serde(default))]
    pub(crate) origin: ColumnOrigin,
}

impl Column for ClickHouseColumn {
    type Database = ClickHouse;

    fn ordinal(&self) -> usize {
        self.ordinal
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn type_info(&self) -> &ClickHouseTypeInfo {
        &self.type_info
    }

    fn origin(&self) -> ColumnOrigin {
        self.origin.clone()
    }
}

/// The columns of a result, shared by its rows.
#[derive(Debug, Clone, Default)]
pub(crate) struct Columns {
    pub(crate) columns: Arc<Vec<ClickHouseColumn>>,
    pub(crate) names: Arc<HashMap<UStr, usize>>,
}

impl Columns {
    pub(crate) fn new(columns: impl IntoIterator<Item = (String, ClickHouseTypeInfo)>) -> Self {
        let columns: Vec<_> = columns
            .into_iter()
            .enumerate()
            .map(|(ordinal, (name, type_info))| ClickHouseColumn {
                ordinal,
                name: UStr::new(&name),
                type_info,
                origin: ColumnOrigin::Unknown,
            })
            .collect();
        let names = columns
            .iter()
            .map(|column| (column.name.clone(), column.ordinal))
            .collect();
        Self {
            columns: Arc::new(columns),
            names: Arc::new(names),
        }
    }
}
