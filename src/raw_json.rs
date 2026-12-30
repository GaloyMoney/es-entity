use serde::{Serialize, de::DeserializeOwned};
use sqlx::{
    TypeInfo as _, ValueRef as _,
    error::BoxDynError,
    postgres::{PgHasArrayType, PgValueFormat, PgValueRef},
};

use crate::db;

/// Raw UTF-8 JSON bytes decoded directly from PostgreSQL `JSONB`/`JSON` columns
/// (or serialized directly for writes) without building an intermediate
/// `serde_json::Value` tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawJson(Vec<u8>);

impl RawJson {
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }

    pub fn to_json<T: Serialize + ?Sized>(value: &T) -> Result<Self, serde_json::Error> {
        Ok(Self(serde_json::to_vec(value)?))
    }

    pub fn deserialize<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_slice(&self.0)
    }

    pub fn into_value(self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_slice(&self.0)
    }
}

impl From<serde_json::Value> for RawJson {
    fn from(value: serde_json::Value) -> Self {
        Self(serde_json::to_vec(&value).expect("serde_json::Value always serializes to JSON"))
    }
}

impl sqlx::Type<db::Db> for RawJson {
    fn type_info() -> db::TypeInfo {
        <serde_json::Value as sqlx::Type<db::Db>>::type_info()
    }

    fn compatible(ty: &db::TypeInfo) -> bool {
        <serde_json::Value as sqlx::Type<db::Db>>::compatible(ty)
    }
}

impl PgHasArrayType for RawJson {
    fn array_type_info() -> db::TypeInfo {
        <serde_json::Value as PgHasArrayType>::array_type_info()
    }

    fn array_compatible(ty: &db::TypeInfo) -> bool {
        <serde_json::Value as PgHasArrayType>::array_compatible(ty)
    }
}

impl<'q> sqlx::Encode<'q, db::Db> for RawJson {
    fn encode_by_ref(
        &self,
        buf: &mut db::ArgumentBuffer,
    ) -> Result<sqlx::encode::IsNull, BoxDynError> {
        buf.push(1);
        buf.extend_from_slice(&self.0);
        Ok(sqlx::encode::IsNull::No)
    }

    fn size_hint(&self) -> usize {
        self.0.len() + 1
    }
}

impl<'r> sqlx::Decode<'r, db::Db> for RawJson {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        let is_binary_jsonb =
            value.format() == PgValueFormat::Binary && value.type_info().name() == "JSONB";
        let bytes = value.as_bytes()?;
        if is_binary_jsonb {
            let (&version, payload) = bytes.split_first().ok_or("empty binary JSONB payload")?;
            if version != 1 {
                return Err(format!("unsupported JSONB format version: {version}").into());
            }
            Ok(Self(payload.to_vec()))
        } else {
            Ok(Self(bytes.to_vec()))
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct SampleEvent {
        kind: String,
        amount: i64,
    }

    #[test]
    fn roundtrips_struct_without_value() {
        let ev = SampleEvent {
            kind: "created".into(),
            amount: 42,
        };
        let raw = RawJson::to_json(&ev).unwrap();
        let decoded: SampleEvent = raw.deserialize().unwrap();
        assert_eq!(decoded, ev);
    }

    #[test]
    fn converts_from_and_into_value() {
        let val = serde_json::json!({"kind": "updated", "amount": 7});
        let raw = RawJson::from(val.clone());
        let decoded: SampleEvent = raw.deserialize().unwrap();
        assert_eq!(
            decoded,
            SampleEvent {
                kind: "updated".into(),
                amount: 7,
            }
        );
        assert_eq!(raw.into_value().unwrap(), val);
    }
}
