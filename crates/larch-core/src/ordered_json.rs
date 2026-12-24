//! JSON parsing that preserves the source order of object members.

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{Error as _, MapAccess, SeqAccess, Visitor},
    ser::{SerializeMap, SerializeSeq},
};
use serde_json::Number;

/// A JSON value that retains the object-member order produced by `json.loads`.
#[derive(Clone, Debug)]
pub enum OrderedJson {
    /// JSON null.
    Null,
    /// A JSON Boolean.
    Bool(bool),
    /// A JSON number.
    Number(Number),
    /// A JSON string.
    String(String),
    /// A JSON array.
    Array(Vec<Self>),
    /// A JSON object, in source-member order.
    Object(Vec<(String, Self)>),
}

impl Serialize for OrderedJson {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Number(value) => value.serialize(serializer),
            Self::String(value) => serializer.serialize_str(value),
            Self::Array(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(value)?;
                }
                sequence.end()
            }
            Self::Object(members) => {
                let mut map = serializer.serialize_map(Some(members.len()))?;
                for (key, value) in members {
                    map.serialize_entry(key, value)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for OrderedJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(OrderedJsonVisitor {
            duplicate_policy: DuplicatePolicy::KeepLast,
        })
    }
}

impl OrderedJson {
    /// Parse JSON while rejecting duplicate object keys at every depth.
    ///
    /// The default [`Deserialize`] implementation retains the first key's
    /// position and its last value, which is appropriate for ordered
    /// transcript rewrites. Security-sensitive schema parsers can opt into
    /// this strict variant instead.
    ///
    /// # Errors
    ///
    /// Returns the source JSON error when `input` is malformed or contains a
    /// duplicate object key.
    pub fn parse_unique(input: &str) -> serde_json::Result<Self> {
        serde_json::from_str::<UniqueOrderedJson>(input).map(|value| value.0)
    }
}

/// Return the value of the first member of `object` named `field`.
#[must_use]
pub fn ordered_field<'a>(
    object: &'a [(String, OrderedJson)],
    field: &str,
) -> Option<&'a OrderedJson> {
    object
        .iter()
        .find_map(|(key, value)| (key == field).then_some(value))
}

/// Replace the value of `field` in place, or append it as the last member.
pub fn ordered_insert(object: &mut Vec<(String, OrderedJson)>, field: &str, value: OrderedJson) {
    if let Some((_, existing)) = object.iter_mut().find(|(key, _)| key == field) {
        *existing = value;
    } else {
        object.push((field.to_owned(), value));
    }
}

/// Report Python truthiness; a number with no `f64` value is false.
#[must_use]
pub fn ordered_value_is_truthy(value: &OrderedJson) -> bool {
    match value {
        OrderedJson::Null => false,
        OrderedJson::Bool(value) => *value,
        OrderedJson::Number(value) => value.as_f64().is_some_and(|value| value != 0.0),
        OrderedJson::String(value) => !value.is_empty(),
        OrderedJson::Array(value) => !value.is_empty(),
        OrderedJson::Object(value) => !value.is_empty(),
    }
}

#[derive(Clone, Copy)]
enum DuplicatePolicy {
    KeepLast,
    Reject,
}

struct OrderedJsonVisitor {
    duplicate_policy: DuplicatePolicy,
}

struct UniqueOrderedJson(OrderedJson);

impl<'de> Deserialize<'de> for UniqueOrderedJson {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer
            .deserialize_any(OrderedJsonVisitor {
                duplicate_policy: DuplicatePolicy::Reject,
            })
            .map(Self)
    }
}

impl<'de> Visitor<'de> for OrderedJsonVisitor {
    type Value = OrderedJson;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::Number(Number::from(value)))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::Number(Number::from(value)))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Number::from_f64(value)
            .map(OrderedJson::Number)
            .ok_or_else(|| E::custom("JSON number must be finite"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::String(value.to_owned()))
    }

    fn visit_borrowed_str<E>(self, value: &'de str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.visit_str(value)
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::String(value))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::Null)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(OrderedJson::Null)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = match self.duplicate_policy {
            DuplicatePolicy::KeepLast => sequence.next_element::<OrderedJson>()?,
            DuplicatePolicy::Reject => sequence
                .next_element::<UniqueOrderedJson>()?
                .map(|value| value.0),
        } {
            values.push(value);
        }
        Ok(OrderedJson::Array(values))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some((key, value)) = match self.duplicate_policy {
            DuplicatePolicy::KeepLast => map.next_entry::<String, OrderedJson>()?,
            DuplicatePolicy::Reject => map
                .next_entry::<String, UniqueOrderedJson>()?
                .map(|(key, value)| (key, value.0)),
        } {
            if let Some((_, prior)) = values.iter_mut().find(|(prior_key, _)| *prior_key == key) {
                match self.duplicate_policy {
                    DuplicatePolicy::KeepLast => *prior = value,
                    DuplicatePolicy::Reject => {
                        return Err(A::Error::custom(format!("duplicate JSON key: {key}")));
                    }
                }
            } else {
                values.push((key, value));
            }
        }
        if let [(key, OrderedJson::String(raw))] = values.as_slice()
            && key == "$serde_json::private::Number"
            && let Ok(number) = serde_json::from_str::<Number>(raw)
        {
            return Ok(OrderedJson::Number(number));
        }
        Ok(OrderedJson::Object(values))
    }
}

#[cfg(test)]
mod tests {
    use super::{OrderedJson, ordered_field, ordered_insert, ordered_value_is_truthy};

    #[test]
    fn preserves_object_order_duplicate_keys_and_large_numbers() {
        let value: OrderedJson = serde_json::from_str(
            r#"{"z":1,"z":2,"large":123456789012345678901234567890,"nested":{"first":true}}"#,
        )
        .expect("valid JSON");
        let OrderedJson::Object(values) = value else {
            panic!("root must be an object");
        };
        assert_eq!(
            values
                .iter()
                .map(|(key, _value)| key.as_str())
                .collect::<Vec<_>>(),
            ["z", "large", "nested"]
        );
        assert!(matches!(&values[0].1, OrderedJson::Number(number) if number.to_string() == "2"));
        assert!(
            matches!(&values[1].1, OrderedJson::Number(number) if number.to_string() == "123456789012345678901234567890")
        );
    }

    #[test]
    fn insert_replaces_in_place_and_appends_missing_fields_last() {
        let OrderedJson::Object(mut object) =
            serde_json::from_str(r#"{"z":false,"a":[]}"#).expect("valid JSON")
        else {
            panic!("root must be an object");
        };
        assert!(matches!(
            ordered_field(&object, "z"),
            Some(OrderedJson::Bool(false))
        ));
        assert!(ordered_field(&object, "missing").is_none());

        ordered_insert(&mut object, "z", OrderedJson::Null);
        ordered_insert(&mut object, "missing", OrderedJson::Bool(true));

        assert_eq!(
            serde_json::to_string(&OrderedJson::Object(object)).expect("ordered JSON"),
            r#"{"z":null,"a":[],"missing":true}"#
        );
    }

    #[test]
    fn truthiness_follows_python_for_every_kind() {
        for (text, expected) in [
            ("null", false),
            ("false", false),
            ("true", true),
            ("0", false),
            ("0.0", false),
            ("1", true),
            (r#""""#, false),
            (r#""0""#, true),
            ("[]", false),
            ("[null]", true),
            ("{}", false),
            (r#"{"key":null}"#, true),
        ] {
            let value: OrderedJson = serde_json::from_str(text).expect("valid JSON");
            assert_eq!(ordered_value_is_truthy(&value), expected, "{text}");
        }
    }

    #[test]
    fn strict_parser_rejects_duplicate_keys_at_any_depth() {
        assert!(OrderedJson::parse_unique(r#"{"outer":{"same":1,"same":2}}"#).is_err());
        assert!(OrderedJson::parse_unique(r#"[{"same":1,"same":2}]"#).is_err());
    }
}
