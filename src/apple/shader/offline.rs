use std::{
    path::{Path, PathBuf},
    process::Command,
};

use object::{Object, ObjectSection};
use serde_json::{Value, json};

use crate::apple::shader::{
    Error,
    constant::{ConstantId, ConstantSpec, ConstantValue},
    metadata::parse_gpu_metadata,
    pipeline::StaticShaderStats,
};

pub fn compile_metal_to_metallib(
    input: &Path,
    includes: &[PathBuf],
    defines: &[String],
    staging: &Path,
) -> Result<PathBuf, Error> {
    let air_path = staging.join("shader.air");
    let metallib_path = staging.join("shader.metallib");
    let mut metal_args = vec!["-c".to_owned(), input.to_string_lossy().into_owned()];
    for include in includes {
        metal_args.push("-I".to_owned());
        metal_args.push(include.to_string_lossy().into_owned());
    }
    for define in defines {
        metal_args.push("-D".to_owned());
        metal_args.push(define.clone());
    }
    metal_args.push("-o".to_owned());
    metal_args.push(air_path.to_string_lossy().into_owned());
    run_xcrun_tool("metal", &metal_args)?;
    run_xcrun_tool(
        "metallib",
        &[air_path.to_string_lossy().into_owned(), "-o".to_owned(), metallib_path.to_string_lossy().into_owned()],
    )?;
    Ok(metallib_path)
}

pub fn resolve_metallib_function_name(metallib: &Path) -> Result<String, Error> {
    let stdout = run_xcrun_tool("metal-nm", &[metallib.to_string_lossy().into_owned()])?;
    let mut defined = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(_addr) = parts.next() else {
            continue;
        };
        let Some(kind) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        if kind == "T" {
            defined.push(name.to_owned());
        }
    }
    match defined.len() {
        0 => Err(Error::NoFunctions(metallib.to_owned())),
        1 => Ok(defined.remove(0)),
        _ => Err(Error::AmbiguousFunction {
            path: metallib.to_owned(),
            functions: defined,
        }),
    }
}

pub fn run_xcrun_tool(
    tool: &str,
    args: &[String],
) -> Result<String, Error> {
    let output = Command::new("xcrun").arg(tool).args(args).output().map_err(|source| Error::Spawn {
        program: format!("xcrun {tool}"),
        source,
    })?;
    if !output.status.success() {
        return Err(Error::ToolFailed {
            tool: format!("xcrun {tool}"),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub fn build_pipelines_script(
    metallib: &Path,
    function_name: &str,
    constants: &[ConstantSpec],
) -> Result<Value, Error> {
    let lib_path = metallib.to_string_lossy().into_owned();
    if constants.is_empty() {
        return Ok(json!({
            "libraries": {
                "paths": [{ "label": "lib", "path": lib_path }],
            },
            "pipelines": {
                "compute_pipelines": [{ "compute_function": format!("alias:lib#{function_name}") }],
            },
        }));
    }

    let mut constant_values = Vec::with_capacity(constants.len());
    for constant in constants {
        let index = match &constant.id {
            ConstantId::Index(index) => *index,
            ConstantId::Name(name) => return Err(Error::OfflineNamedConstant(name.clone())),
        };
        let (value_type, value_data) = match constant.value {
            ConstantValue::Bool(v) => ("ConstantBool", json!(v)),
            ConstantValue::U32(v) => ("ConstantUInt", json!(v)),
            ConstantValue::I32(v) => ("ConstantInt", json!(v)),
            ConstantValue::F32(v) => ("ConstantFloat", json!(v)),
            ConstantValue::U16(v) => ("ConstantUShort", json!(v)),
            ConstantValue::I16(v) => ("ConstantShort", json!(v)),
            ConstantValue::U8(v) => ("ConstantUChar", json!(v)),
        };
        constant_values.push(json!({
            "id_type": "FunctionConstantIndex",
            "id": { "data": index },
            "value_type": value_type,
            "value": { "data": value_data },
        }));
    }

    Ok(json!({
        "libraries": {
            "paths": [{ "label": "lib", "path": lib_path }],
            "specialized_functions": [{
                "label": "spec",
                "function": format!("alias:lib#{function_name}"),
                "specialized_name": "spec_fn",
                "constant_values": constant_values,
            }],
        },
        "pipelines": {
            "compute_pipelines": [{ "compute_function": "alias:spec#spec_fn" }],
        },
    }))
}

pub fn parse_offline_macho(outer_bytes: &[u8]) -> Result<StaticShaderStats, Error> {
    let outer = object::File::parse(outer_bytes)?;
    let compute_section = find_macho_section(&outer, "__TEXT", "__compute").ok_or(Error::MissingSection {
        container: "outer Mach-O",
        segment: "__TEXT",
        section: "__compute",
    })?;
    let inner_bytes = compute_section.data()?;
    let inner = object::File::parse(inner_bytes)?;
    let text_section = find_macho_section(&inner, "__TEXT", "__text").ok_or(Error::MissingSection {
        container: "inner __compute Mach-O",
        segment: "__TEXT",
        section: "__text",
    })?;
    let metadata_section = find_macho_section(&inner, "__GPU_METADATA", "__compute").ok_or(Error::MissingSection {
        container: "inner __compute Mach-O",
        segment: "__GPU_METADATA",
        section: "__compute",
    })?;
    let metadata = parse_gpu_metadata(metadata_section.data()?)?;

    Ok(StaticShaderStats {
        temp_registers: metadata.temp_registers,
        uniform_registers: Some(metadata.uniform_registers),
        const_temp_registers: Some(metadata.const_temp_registers),
        spilled_bytes: metadata.spilled_bytes,
        invariant_spilled_bytes: Some(metadata.invariant_spilled_bytes),
        threadgroup_memory_bytes: metadata.threadgroup_memory_bytes,
        max_threads_per_tg: None,
        simd_width: None,
        machine_code_bytes: Some(text_section.size()),
        nax_scratch_bytes: metadata.nax_scratch_bytes,
        instruction_mix: None,
        buffer_prefetch: Vec::new(),
        remarks: None,
    })
}

fn find_macho_section<'data, 'file>(
    file: &'file object::File<'data>,
    target_segment: &str,
    target_section: &str,
) -> Option<object::Section<'data, 'file>> {
    file.sections().find(|section| {
        section.segment_name().ok().flatten() == Some(target_segment) && section.name().ok() == Some(target_section)
    })
}
