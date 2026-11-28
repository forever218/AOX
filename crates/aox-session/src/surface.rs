use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use aox_types::EventSeq;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SurfaceOp {
    Append,
    Replace { start: EventSeq, end: EventSeq },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SurfaceIntent {
    pub op: SurfaceOp,
}

impl SurfaceIntent {
    #[must_use]
    pub fn append() -> Self {
        Self {
            op: SurfaceOp::Append,
        }
    }

    #[must_use]
    pub fn replace(start: EventSeq, end: EventSeq) -> Self {
        Self {
            op: SurfaceOp::Replace { start, end },
        }
    }
}

impl Serialize for SurfaceIntent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut object = serde_json::Map::new();
        match self.op {
            SurfaceOp::Append => {
                object.insert("op".to_string(), Value::String("append".to_string()));
            }
            SurfaceOp::Replace { start, end } => {
                object.insert("op".to_string(), Value::String("replace".to_string()));
                object.insert("start".to_string(), Value::from(start.get()));
                object.insert("end".to_string(), Value::from(end.get()));
            }
        }
        Value::Object(object).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SurfaceIntent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let object = value
            .as_object()
            .ok_or_else(|| D::Error::custom("surface intent must be an object"))?;
        let op = object
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| D::Error::custom("surface intent requires an op"))?;
        match op {
            "append" => Ok(Self::append()),
            "replace" => {
                let start = object
                    .get("start")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| D::Error::custom("replace requires start"))?;
                let end = object
                    .get("end")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| D::Error::custom("replace requires end"))?;
                Ok(Self::replace(EventSeq::new(start), EventSeq::new(end)))
            }
            other => Err(D::Error::unknown_variant(other, &["append", "replace"])),
        }
    }
}
