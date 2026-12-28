use crate::apple::shader::Error;

/// Register and memory use that the compiler embeds in a GPU binary. FlatBuffers leave out fields that are zero.
#[derive(Debug, PartialEq, Eq)]
pub struct GpuMetadata {
    pub temp_registers: u32,
    pub uniform_registers: u32,
    pub const_temp_registers: u32,
    pub spilled_bytes: u32,
    pub threadgroup_memory_bytes: u32,
    pub invariant_spilled_bytes: u32,
    pub nax_scratch_bytes: Option<[u32; 2]>,
}

pub fn parse_gpu_metadata(bytes: &[u8]) -> Result<GpuMetadata, Error> {
    let root = u32_le(bytes, 0).ok_or(Error::MalformedMetadata("missing root offset"))? as usize;
    let vt = table_vtable(bytes, root).ok_or(Error::MalformedMetadata("invalid root vtable"))?;
    let f0 = slot_offset(bytes, root, vt, 0).ok_or(Error::MalformedMetadata("missing root slot 0"))?;
    let sub_rel = u32_le(bytes, f0).ok_or(Error::MalformedMetadata("missing subtable offset"))? as usize;
    let sub = f0.checked_add(sub_rel).ok_or(Error::MalformedMetadata("subtable offset overflow"))?;
    let svt = table_vtable(bytes, sub).ok_or(Error::MalformedMetadata("invalid subtable vtable"))?;

    let temp_registers = slot_u32(bytes, sub, svt, 0).unwrap_or(0);
    let uniform_registers = slot_u32(bytes, sub, svt, 1).unwrap_or(0);
    let const_temp_registers = parse_const_temp_registers(bytes, sub, svt).unwrap_or(0);
    let spilled_bytes = slot_u32(bytes, sub, svt, 14).unwrap_or(0);
    let threadgroup_memory_bytes = slot_u32(bytes, sub, svt, 28).unwrap_or(0);
    let invariant_spilled_bytes = slot_u32(bytes, sub, svt, 31).unwrap_or(0);
    let nax_scratch_bytes = if slot_offset(bytes, sub, svt, 56).is_some() || slot_offset(bytes, sub, svt, 57).is_some()
    {
        Some([slot_u32(bytes, sub, svt, 56).unwrap_or(0), slot_u32(bytes, sub, svt, 57).unwrap_or(0)])
    } else {
        None
    };

    Ok(GpuMetadata {
        temp_registers,
        uniform_registers,
        const_temp_registers,
        spilled_bytes,
        threadgroup_memory_bytes,
        invariant_spilled_bytes,
        nax_scratch_bytes,
    })
}

fn parse_const_temp_registers(
    bytes: &[u8],
    sub: usize,
    svt: usize,
) -> Option<u32> {
    if let Some(f26) = slot_offset(bytes, sub, svt, 26)
        && let Some(vec_off) = f26.checked_add(u32_le(bytes, f26)? as usize)
        && let Some(count) = u32_le(bytes, vec_off).map(|n| n as usize)
    {
        for index in 0..count {
            let elem_ptr = vec_off.checked_add(4 + index.checked_mul(4)?)?;
            let elem = elem_ptr.checked_add(u32_le(bytes, elem_ptr)? as usize)?;
            let Some(evt) = table_vtable(bytes, elem) else {
                continue;
            };
            if let Some(name) = slot_string(bytes, elem, evt, 0)
                && name.ends_with("constant_program")
                && let Some(regs) = slot_u32(bytes, elem, evt, 2)
            {
                return Some(regs);
            }
        }
    }
    let f2 = slot_offset(bytes, sub, svt, 2)?;
    let cp = f2.checked_add(u32_le(bytes, f2)? as usize)?;
    let cp_vt = table_vtable(bytes, cp)?;
    let cp_vt_len = u16_le(bytes, cp_vt)? as usize;
    if cp_vt_len >= 6 && cp_vt_len.is_multiple_of(2) && cp_vt + cp_vt_len <= cp {
        return slot_u32(bytes, cp, cp_vt, 0);
    }
    None
}

fn u16_le(
    bytes: &[u8],
    offset: usize,
) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_le(
    bytes: &[u8],
    offset: usize,
) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn i32_le(
    bytes: &[u8],
    offset: usize,
) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn table_vtable(
    bytes: &[u8],
    table_offset: usize,
) -> Option<usize> {
    let rel = i32_le(bytes, table_offset)?;
    let vt = isize::try_from(table_offset).ok()?.checked_sub(rel as isize)?;
    let vt = usize::try_from(vt).ok()?;
    let len = u16_le(bytes, vt)? as usize;
    (len >= 4 && vt.checked_add(len)? <= bytes.len()).then_some(vt)
}

fn slot_offset(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<usize> {
    let vt_len = u16_le(bytes, vt_offset)? as usize;
    let entry_offset = 4usize.checked_add(index.checked_mul(2)?)?;
    if entry_offset.checked_add(2)? > vt_len {
        return None;
    }
    let field_offset = u16_le(bytes, vt_offset + entry_offset)? as usize;
    if field_offset == 0 {
        return None;
    }
    table_offset.checked_add(field_offset)
}

fn slot_u32(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<u32> {
    u32_le(bytes, slot_offset(bytes, table_offset, vt_offset, index)?)
}

fn slot_string(
    bytes: &[u8],
    table_offset: usize,
    vt_offset: usize,
    index: usize,
) -> Option<&str> {
    let field = slot_offset(bytes, table_offset, vt_offset, index)?;
    let str_off = field.checked_add(u32_le(bytes, field)? as usize)?;
    let len = u32_le(bytes, str_off)? as usize;
    let data = bytes.get(str_off.checked_add(4)?..str_off.checked_add(4 + len)?)?;
    std::str::from_utf8(data).ok()
}

#[cfg(test)]
mod tests {
    use crate::apple::shader::metadata::{GpuMetadata, parse_gpu_metadata};

    #[test]
    fn parses_flatbuffer_gpu_metadata_slots() {
        // Build a synthetic FlatBuffer matching root -> subtable (slots 0,1,2,14,28,31,56,57)
        // and constant_program subtable (slot 0 = const_temp_registers).
        let mut buf = vec![0u8; 512];
        let write_u16 = |b: &mut [u8], off: usize, v: u16| b[off..off + 2].copy_from_slice(&v.to_le_bytes());
        let write_u32 = |b: &mut [u8], off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        let write_i32 = |b: &mut [u8], off: usize, v: i32| b[off..off + 4].copy_from_slice(&v.to_le_bytes());

        // root at 16, root_vt at 8 (rel = 8), root[0] at field_off 4 (table_off+4 = 20 -> sub at 160)
        write_u32(&mut buf, 0, 16);
        write_u16(&mut buf, 8, 6); // vt_len
        write_u16(&mut buf, 10, 8); // object size
        write_u16(&mut buf, 12, 4); // slot 0 -> +4
        write_i32(&mut buf, 16, 8); // root - 8 = 8 (vt)
        write_u32(&mut buf, 20, 140); // 20 + 140 = 160 (sub)

        // sub at 160, svt at 32 (rel = 128), svt_len = 4 + 58*2 = 120 (32..152)
        write_i32(&mut buf, 160, 128); // 160 - 128 = 32
        write_u16(&mut buf, 32, 120);
        write_u16(&mut buf, 34, 36);
        let set_svt = |b: &mut [u8], slot: usize, fo: u16| write_u16(b, 32 + 4 + slot * 2, fo);
        set_svt(&mut buf, 0, 4);
        set_svt(&mut buf, 1, 8);
        set_svt(&mut buf, 2, 12);
        set_svt(&mut buf, 14, 16);
        set_svt(&mut buf, 28, 20);
        set_svt(&mut buf, 31, 24);
        set_svt(&mut buf, 56, 28);
        set_svt(&mut buf, 57, 32);

        write_u32(&mut buf, 164, 57); // slot 0: temp_registers
        write_u32(&mut buf, 168, 12); // slot 1: uniform_registers
        write_u32(&mut buf, 172, 128); // slot 2: 172 + 128 = 300 (constant_program)
        write_u32(&mut buf, 176, 64); // slot 14: spilled_bytes
        write_u32(&mut buf, 180, 1024); // slot 28: threadgroup_memory_bytes
        write_u32(&mut buf, 184, 32); // slot 31: invariant_spilled_bytes
        write_u32(&mut buf, 188, 256); // slot 56: nax_scratch_bytes[0]
        write_u32(&mut buf, 192, 512); // slot 57: nax_scratch_bytes[1]

        // constant_program subtable at 300, cp_vt at 280 (rel = 20)
        write_i32(&mut buf, 300, 20);
        write_u16(&mut buf, 280, 6);
        write_u16(&mut buf, 282, 8);
        write_u16(&mut buf, 284, 4); // slot 0 -> +4
        write_u32(&mut buf, 304, 19); // const_temp_registers

        let parsed = parse_gpu_metadata(&buf).expect("valid synthetic metadata");
        assert_eq!(
            parsed,
            GpuMetadata {
                temp_registers: 57,
                uniform_registers: 12,
                const_temp_registers: 19,
                spilled_bytes: 64,
                threadgroup_memory_bytes: 1024,
                invariant_spilled_bytes: 32,
                nax_scratch_bytes: Some([256, 512]),
            }
        );
    }
}
