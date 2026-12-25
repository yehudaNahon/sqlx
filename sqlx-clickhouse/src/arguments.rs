use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::{refine, Value};
use crate::type_info::ClickHouseTypeInfo;
use crate::types::Type;
use crate::ClickHouse;

pub(crate) use sqlx_core::arguments::*;

/// Implementation of [`Arguments`] for ClickHouse.
#[derive(Debug, Default, Clone)]
pub struct ClickHouseArguments {
    pub(crate) values: Vec<Argument>,
}

#[derive(Debug, Clone)]
pub(crate) struct Argument {
    pub(crate) name: Option<String>,
    pub(crate) ty: ClickHouseTypeInfo,
    pub(crate) value: Value,
}

impl ClickHouseArguments {
    /// Add the value of the parameter `{name:Type}`.
    ///
    /// Values without a name go to the other parameters, in the order in which the parameters
    /// first occur in the query.
    pub fn add_named<'t, T>(&mut self, name: impl Into<String>, value: T) -> Result<(), BoxDynError>
    where
        T: Encode<'t, ClickHouse> + Type<ClickHouse>,
    {
        self.push(Some(name.into()), value)
    }

    fn push<'t, T>(&mut self, name: Option<String>, value: T) -> Result<(), BoxDynError>
    where
        T: Encode<'t, ClickHouse> + Type<ClickHouse>,
    {
        let ty = value.produces().unwrap_or_else(T::type_info);
        let value = ClickHouseArgumentBuffer::encode(value)?;

        self.values.push(Argument {
            name,
            ty: refine(&ty, &[&value]),
            value,
        });
        Ok(())
    }
}

impl Arguments for ClickHouseArguments {
    type Database = ClickHouse;

    fn reserve(&mut self, additional: usize, _size: usize) {
        self.values.reserve(additional);
    }

    fn add<'t, T>(&mut self, value: T) -> Result<(), BoxDynError>
    where
        T: Encode<'t, Self::Database> + Type<Self::Database>,
    {
        self.push(None, value)
    }

    fn len(&self) -> usize {
        self.values.len()
    }
}

/// The destination of [`Encode`] for ClickHouse.
///
/// The driver selects the format of the value later: text for a query parameter, or binary for a
/// [bulk insert][crate::ClickHouseBulkInsert]. To implement [`Encode`] for a custom type, convert
/// the value to a type that already implements it.
#[derive(Debug, Default)]
pub struct ClickHouseArgumentBuffer {
    value: Option<Value>,
}

impl ClickHouseArgumentBuffer {
    pub(crate) fn put(&mut self, value: Value) -> Result<IsNull, BoxDynError> {
        self.value = Some(value);
        Ok(IsNull::No)
    }

    pub(crate) fn encode<'t, T>(value: T) -> Result<Value, BoxDynError>
    where
        T: Encode<'t, ClickHouse>,
    {
        let mut buffer = Self::default();
        match value.encode(&mut buffer)? {
            IsNull::Yes => Ok(Value::Null),
            IsNull::No => buffer
                .value
                .ok_or_else(|| "the `Encode` implementation did not write a value".into()),
        }
    }
}
