use crate::error::Error;
use indexmap::IndexMap;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum LeanValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    String(String),
    Array(Vec<LeanValue>),
    Object(IndexMap<String, LeanValue>),
}

impl LeanValue {
    #[inline]
    pub fn is_scalar(&self) -> bool {
        matches!(
            self,
            LeanValue::Null
                | LeanValue::Bool(_)
                | LeanValue::Int(_)
                | LeanValue::UInt(_)
                | LeanValue::Float(_)
                | LeanValue::String(_)
        )
    }
}

impl Serialize for LeanValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            LeanValue::Null => serializer.serialize_unit(),
            LeanValue::Bool(b) => serializer.serialize_bool(*b),
            LeanValue::Int(i) => serializer.serialize_i64(*i),
            LeanValue::UInt(u) => serializer.serialize_u64(*u),
            LeanValue::Float(f) => serializer.serialize_f64(*f),
            LeanValue::String(s) => serializer.serialize_str(s),
            LeanValue::Array(arr) => {
                let mut seq = serializer.serialize_seq(Some(arr.len()))?;
                for item in arr {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            LeanValue::Object(map) => {
                let mut m = serializer.serialize_map(Some(map.len()))?;
                for (k, v) in map {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for LeanValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct LeanVisitor;

        impl<'de> Visitor<'de> for LeanVisitor {
            type Value = LeanValue;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("any valid LEAN value")
            }

            fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::Bool(v))
            }

            fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::Int(v))
            }

            fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::UInt(v))
            }

            fn visit_f64<E>(self, v: f64) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::Float(v))
            }

            fn visit_str<E: serde::de::Error>(self, v: &str) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::String(v.to_owned()))
            }

            fn visit_string<E>(self, v: String) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::String(v))
            }

            fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::Null)
            }

            fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                Ok(LeanValue::Null)
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut vec = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(elem) = seq.next_element()? {
                    vec.push(elem);
                }
                Ok(LeanValue::Array(vec))
            }

            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Self::Value, A::Error> {
                let mut obj = IndexMap::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((k, v)) = map.next_entry()? {
                    obj.insert(k, v);
                }
                Ok(LeanValue::Object(obj))
            }
        }

        deserializer.deserialize_any(LeanVisitor)
    }
}

impl TryFrom<&str> for LeanValue {
    type Error = Error;
    fn try_from(s: &str) -> std::result::Result<Self, Self::Error> {
        crate::de::from_str(s)
    }
}
