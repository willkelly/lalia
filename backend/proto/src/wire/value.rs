use minicbor::Decoder;

/// App checks each field this way, including unknown fields. Leave older
/// features on their original skip rules so peers judge the same bytes alike.
/// A break can finish an indefinite collection only between its elements
/// (between pairs for maps). Decoder::skip alone accepts it as a value.
/// Count definite children without recursion, even for deeply nested input.
pub(crate) fn value(d: &mut Decoder<'_>) -> Option<()> {
    use minicbor::data::Type;

    let mut left = 1u64;
    let mut indefinite = Vec::new();
    loop {
        if left == 0 {
            let Some(&(outer, width)) = indefinite.last() else {
                return Some(());
            };
            if d.datatype().ok()? == Type::Break {
                d.skip().ok()?;
                indefinite.pop();
                left = outer;
                continue;
            }
            left = width;
        }
        left -= 1;
        let (count, width) = match d.datatype().ok()? {
            Type::Break | Type::Unknown(_) => return None,
            Type::Tag => {
                d.tag().ok()?;
                (Some(1), 1)
            }
            Type::Array | Type::ArrayIndef => (d.array().ok()?, 1),
            Type::Map | Type::MapIndef => (d.map().ok()?, 2),
            Type::Simple => {
                let start = d.position();
                if d.simple().ok()? < 32 && d.position() != start + 1 {
                    return None;
                }
                continue;
            }
            Type::Bool
            | Type::Null
            | Type::Undefined
            | Type::U8
            | Type::U16
            | Type::U32
            | Type::U64
            | Type::I8
            | Type::I16
            | Type::I32
            | Type::I64
            | Type::Int
            | Type::F16
            | Type::F32
            | Type::F64
            | Type::Bytes
            | Type::BytesIndef
            | Type::String
            | Type::StringIndef => {
                d.skip().ok()?;
                continue;
            }
        };
        if let Some(n) = count {
            left = left.checked_add(n.checked_mul(width)?)?;
        } else {
            indefinite.push((left, width));
            left = 0;
        }
    }
}
