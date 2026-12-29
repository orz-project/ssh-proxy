use crate::{ProtocolError, Result};
use std::{collections::HashSet, fmt};

pub const MAX_DEPTH: usize = 32;

pub(crate) fn strict_object(bytes: &[u8]) -> Result<()> {
    let start = bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace());
    if start != Some(b'{') {
        return Err(ProtocolError::Invalid(
            "control payload must be a JSON object".into(),
        ));
    }
    strict_json(bytes)
}

/// Validates JSON without allowing serde_json's duplicate-key overwrite behavior.
pub fn strict_json(bytes: &[u8]) -> Result<()> {
    struct Checked(usize);
    impl<'de> serde::de::DeserializeSeed<'de> for Checked {
        type Value = ();
        fn deserialize<D: serde::Deserializer<'de>>(
            self,
            d: D,
        ) -> std::result::Result<(), D::Error> {
            if self.0 > MAX_DEPTH {
                return Err(serde::de::Error::custom("JSON nesting limit exceeded"));
            }
            struct Visitor(usize);
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = ();
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("valid JSON")
                }
                fn visit_bool<E>(self, _: bool) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_i64<E>(self, _: i64) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_u64<E>(self, _: u64) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_f64<E>(self, _: f64) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_str<E>(self, _: &str) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_unit<E>(self) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_none<E>(self) -> std::result::Result<(), E> {
                    Ok(())
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> std::result::Result<(), A::Error> {
                    while seq.next_element_seed(Checked(self.0 + 1))?.is_some() {}
                    Ok(())
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> std::result::Result<(), A::Error> {
                    let mut keys = HashSet::new();
                    while let Some(key) = map.next_key::<String>()? {
                        if !keys.insert(key) {
                            return Err(serde::de::Error::custom("duplicate JSON key"));
                        }
                        map.next_value_seed(Checked(self.0 + 1))?;
                    }
                    Ok(())
                }
            }
            d.deserialize_any(Visitor(self.0))
        }
    }
    use serde::de::DeserializeSeed;
    let mut d = serde_json::Deserializer::from_slice(bytes);
    Checked(0).deserialize(&mut d)?;
    d.end()?;
    Ok(())
}
