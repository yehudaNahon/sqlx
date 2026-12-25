use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl ClickHouseHasArrayType for Ipv4Addr {}
impl ClickHouseHasArrayType for Ipv6Addr {}
impl ClickHouseHasArrayType for IpAddr {}

impl Type<ClickHouse> for Ipv4Addr {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Ipv4.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| *kind == TypeKind::Ipv4)
    }
}

impl Encode<'_, ClickHouse> for Ipv4Addr {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Ipv4(*self))
    }
}

impl Decode<'_, ClickHouse> for Ipv4Addr {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Ipv4 => Ok(u32::from_le_bytes(value.fixed()?).into()),
            _ => Err(value.mismatch("`Ipv4Addr`")),
        }
    }
}

impl Type<ClickHouse> for Ipv6Addr {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Ipv6.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| *kind == TypeKind::Ipv6)
    }
}

impl Encode<'_, ClickHouse> for Ipv6Addr {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Ipv6(*self))
    }
}

impl Decode<'_, ClickHouse> for Ipv6Addr {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Ipv6 => Ok(value.fixed::<16>()?.into()),
            _ => Err(value.mismatch("`Ipv6Addr`")),
        }
    }
}

/// An IPv4 address has the form `::ffff:1.2.3.4` in an `IPv6` column. The driver sends all
/// addresses as `IPv6`, and decodes an address in this form as [`IpAddr::V4`].
impl Type<ClickHouse> for IpAddr {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Ipv6.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Ipv4 | TypeKind::Ipv6))
    }
}

impl Encode<'_, ClickHouse> for IpAddr {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Ipv6(match self {
            IpAddr::V4(address) => address.to_ipv6_mapped(),
            IpAddr::V6(address) => *address,
        }))
    }
}

impl Decode<'_, ClickHouse> for IpAddr {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Ipv4 => <Ipv4Addr as Decode<ClickHouse>>::decode(value).map(IpAddr::V4),
            _ => {
                let address = <Ipv6Addr as Decode<ClickHouse>>::decode(value)?;
                Ok(address
                    .to_ipv4_mapped()
                    .map_or(IpAddr::V6(address), IpAddr::V4))
            }
        }
    }
}
