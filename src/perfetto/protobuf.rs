#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    /// An integer, or the bits of a 64-bit float.
    Number(u64),
    /// A text or a nested message.
    Bytes(&'a [u8]),
}

impl<'a> Value<'a> {
    pub fn number(self) -> Option<u64> {
        match self {
            Self::Number(number) => Some(number),
            Self::Bytes(_) => None,
        }
    }

    pub fn bytes(self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(bytes) => Some(bytes),
            Self::Number(_) => None,
        }
    }
}

fn take_varint(message: &mut &[u8]) -> Option<u64> {
    let mut number = 0;
    for shift in (0..u64::BITS).step_by(7) {
        let (byte, rest) = message.split_first()?;
        *message = rest;
        number |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(number);
        }
    }
    None
}

fn take_field<'a>(message: &mut &'a [u8]) -> Option<(u64, Value<'a>)> {
    let key = take_varint(message)?;
    let value = match key & 7 {
        0 => Value::Number(take_varint(message)?),
        1 => {
            let (bytes, rest) = message.split_first_chunk()?;
            *message = rest;
            Value::Number(u64::from_le_bytes(*bytes))
        },
        2 => {
            let length = take_varint(message)? as usize;
            let (bytes, rest) = message.split_at_checked(length)?;
            *message = rest;
            Value::Bytes(bytes)
        },
        5 => {
            let (bytes, rest) = message.split_first_chunk()?;
            *message = rest;
            Value::Number(u32::from_le_bytes(*bytes).into())
        },
        _ => return None,
    };
    Some((key >> 3, value))
}

/// The numbered fields of a message, up to its end or to where it was cut off.
pub fn fields(mut message: &[u8]) -> impl Iterator<Item = (u64, Value<'_>)> {
    std::iter::from_fn(move || take_field(&mut message))
}
