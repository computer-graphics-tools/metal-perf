use std::str::FromStr;

/// A `--const` that is not `<index or name>=<type>:<value>`.
#[derive(Debug, thiserror::Error)]
#[error("invalid --const specification `{0}`; expected <index_or_name>=<bool|u32|i32|f32|u16|i16|u8>:<value>")]
pub struct InvalidConstant(String);

#[derive(Debug, Clone, PartialEq)]
pub enum ConstantId {
    Index(usize),
    Name(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConstantValue {
    Bool(bool),
    U32(u32),
    I32(i32),
    F32(f32),
    U16(u16),
    I16(i16),
    U8(u8),
}

/// A function constant of Metal or a specialization constant of SPIR-V, parsed from `<index or name>=<type>:<value>`.
#[derive(Debug, Clone, PartialEq)]
pub struct ConstantSpec {
    pub id: ConstantId,
    pub value: ConstantValue,
}

impl FromStr for ConstantSpec {
    type Err = InvalidConstant;

    fn from_str(spec: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidConstant(spec.to_owned());
        let (id_part, rhs) = spec.split_once('=').ok_or_else(invalid)?;
        if id_part.is_empty() {
            return Err(invalid());
        }
        let id = match id_part.parse::<usize>() {
            Ok(index) => ConstantId::Index(index),
            Err(_) => ConstantId::Name(id_part.to_owned()),
        };
        let (ty, val) = rhs.split_once(':').ok_or_else(invalid)?;
        let value = match ty {
            "bool" => match val {
                "true" | "1" => ConstantValue::Bool(true),
                "false" | "0" => ConstantValue::Bool(false),
                _ => return Err(invalid()),
            },
            "u32" => ConstantValue::U32(val.parse().map_err(|_| invalid())?),
            "i32" => ConstantValue::I32(val.parse().map_err(|_| invalid())?),
            "f32" => {
                let parsed: f32 = val.parse().map_err(|_| invalid())?;
                if !parsed.is_finite() {
                    return Err(invalid());
                }
                ConstantValue::F32(parsed)
            },
            "u16" => ConstantValue::U16(val.parse().map_err(|_| invalid())?),
            "i16" => ConstantValue::I16(val.parse().map_err(|_| invalid())?),
            "u8" => ConstantValue::U8(val.parse().map_err(|_| invalid())?),
            _ => return Err(invalid()),
        };
        Ok(ConstantSpec {
            id,
            value,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::constant::{ConstantId, ConstantSpec, ConstantValue};

    #[test]
    fn parses_ids_and_values() {
        assert_eq!(
            "0=bool:true".parse::<ConstantSpec>().expect("bool const"),
            ConstantSpec {
                id: ConstantId::Index(0),
                value: ConstantValue::Bool(true),
            }
        );
        assert_eq!(
            "TILE_K=u32:64".parse::<ConstantSpec>().expect("named u32 const"),
            ConstantSpec {
                id: ConstantId::Name("TILE_K".to_owned()),
                value: ConstantValue::U32(64),
            }
        );
        assert!("0=f32:NaN".parse::<ConstantSpec>().is_err());
        assert!("=u32:1".parse::<ConstantSpec>().is_err());
    }
}
