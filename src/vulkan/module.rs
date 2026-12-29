use std::{collections::BTreeMap, fs};

use ash::vk;

use crate::{
    constant::{ConstantId, ConstantSpec, ConstantValue},
    shader::{Error, ShaderRequest},
};

const MAGIC: u32 = 0x0723_0203;
const HEADER_WORDS: usize = 5;
const GL_COMPUTE: u32 = 5;

mod op {
    pub const NAME: u32 = 5;
    pub const ENTRY_POINT: u32 = 15;
    pub const TYPE_BOOL: u32 = 20;
    pub const TYPE_INT: u32 = 21;
    pub const TYPE_FLOAT: u32 = 22;
    pub const TYPE_VECTOR: u32 = 23;
    pub const TYPE_MATRIX: u32 = 24;
    pub const TYPE_IMAGE: u32 = 25;
    pub const TYPE_SAMPLER: u32 = 26;
    pub const TYPE_SAMPLED_IMAGE: u32 = 27;
    pub const TYPE_ARRAY: u32 = 28;
    pub const TYPE_STRUCT: u32 = 30;
    pub const TYPE_POINTER: u32 = 32;
    pub const CONSTANT: u32 = 43;
    pub const SPEC_CONSTANT_TRUE: u32 = 48;
    pub const SPEC_CONSTANT_FALSE: u32 = 49;
    pub const SPEC_CONSTANT: u32 = 50;
    pub const VARIABLE: u32 = 59;
    pub const DECORATE: u32 = 71;
}

mod decoration {
    pub const SPEC_ID: u32 = 1;
    pub const BUFFER_BLOCK: u32 = 3;
    pub const BINDING: u32 = 33;
    pub const DESCRIPTOR_SET: u32 = 34;
}

mod storage {
    pub const UNIFORM: u32 = 2;
    pub const WORKGROUP: u32 = 4;
    pub const STORAGE_BUFFER: u32 = 12;
}

/// The parts of a SPIR-V module that a pipeline needs to know. Everything is keyed by the module's own ids.
#[derive(Default)]
pub struct Module {
    pub words: Vec<u32>,
    pub kernels: Vec<String>,
    /// Ids and bytes of the specialization constants that were changed, for the pipeline.
    pub specialized: Vec<(u32, Vec<u8>)>,
    names: BTreeMap<u32, String>,
    decorations: BTreeMap<(u32, u32), u32>,
    /// Opcode and operands of every type.
    types: BTreeMap<u32, (u32, Vec<u32>)>,
    /// Type and value of every scalar constant.
    constants: BTreeMap<u32, (u32, u32)>,
    /// Pointer type and storage class.
    variables: BTreeMap<u32, (u32, u32)>,
}

/// A descriptor binding of the module.
pub struct Binding {
    pub set: u32,
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub count: u32,
}

/// Decodes a null-terminated string and drops what follows it.
fn text(words: &[u32]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).take_while(|&byte| byte != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Module {
    /// Reads and specializes the module that `request` names. Also returns the name of the kernel.
    pub fn load(request: &ShaderRequest) -> Result<(Self, String), Error> {
        let bytes = fs::read(&request.input).map_err(|source| Error::Read {
            path: request.input.clone(),
            source,
        })?;
        let mut module = Self::parse(&bytes)?;
        let function = match (&request.function, module.kernels.as_slice()) {
            (Some(name), kernels) if kernels.contains(name) => name.clone(),
            (Some(name), _) => return Err(Error::MissingFunction(name.clone())),
            (None, [kernel]) => kernel.clone(),
            (None, kernels) => return Err(Error::AmbiguousFunction(kernels.to_vec())),
        };
        for spec in &request.constants {
            module.specialize(spec)?;
        }
        Ok((module, function))
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let (chunks, rest) = bytes.as_chunks();
        let words: Vec<u32> = chunks.iter().map(|&word| u32::from_le_bytes(word)).collect();
        if !rest.is_empty() || words.len() < HEADER_WORDS || words[0] != MAGIC {
            return Err(Error::NotSpirv);
        }
        let mut module = Self::default();
        let mut remaining = &words[HEADER_WORDS..];
        while let Some(&first) = remaining.first() {
            let (instruction, next) = remaining.split_at_checked((first >> 16) as usize).ok_or(Error::NotSpirv)?;
            let operands = instruction.get(1..).ok_or(Error::NotSpirv)?;
            module.read(first & 0xffff, operands);
            remaining = next;
        }
        module.words = words;
        Ok(module)
    }

    fn read(
        &mut self,
        opcode: u32,
        operands: &[u32],
    ) {
        match (opcode, operands) {
            (op::NAME, [id, name @ ..]) => {
                self.names.insert(*id, text(name));
            },
            (op::ENTRY_POINT, [GL_COMPUTE, _, name @ ..]) => self.kernels.push(text(name)),
            (op::DECORATE, [id, decoration, value @ ..]) => {
                self.decorations.insert((*id, *decoration), value.first().copied().unwrap_or_default());
            },
            (op::TYPE_BOOL..=op::TYPE_POINTER, [id, rest @ ..]) => {
                self.types.insert(*id, (opcode, rest.to_vec()));
            },
            (op::CONSTANT | op::SPEC_CONSTANT, [kind, id, value, ..]) => {
                self.constants.insert(*id, (*kind, *value));
            },
            (op::SPEC_CONSTANT_TRUE | op::SPEC_CONSTANT_FALSE, [kind, id]) => {
                self.constants.insert(*id, (*kind, u32::from(opcode == op::SPEC_CONSTANT_TRUE)));
            },
            (op::VARIABLE, [pointer, id, class, ..]) => {
                self.variables.insert(*id, (*pointer, *class));
            },
            _ => {},
        }
    }

    fn specialize(
        &mut self,
        spec: &ConstantSpec,
    ) -> Result<(), Error> {
        let mut specialized = self
            .decorations
            .iter()
            .filter(|((_, decoration), _)| *decoration == decoration::SPEC_ID)
            .map(|((target, _), &id)| (*target, id));
        let (label, found) = match &spec.id {
            ConstantId::Index(index) => (index.to_string(), specialized.find(|&(_, id)| id as usize == *index)),
            ConstantId::Name(name) => {
                (name.clone(), specialized.find(|(target, _)| self.names.get(target) == Some(name)))
            },
        };
        let (target, id) = found.ok_or_else(|| Error::MissingConstant(label.clone()))?;
        let constant = self.constants.get_mut(&target).ok_or_else(|| Error::MissingConstant(label.clone()))?;
        let (opcode, operands) = &self.types[&constant.0];
        let bits = if *opcode == op::TYPE_BOOL {
            1
        } else {
            operands[0]
        };
        let bytes = spec.value.to_bytes();
        let given = if matches!(spec.value, ConstantValue::Bool(_)) {
            1
        } else {
            8 * bytes.len() as u32
        };
        if given != bits {
            return Err(Error::ConstantType {
                name: label,
                bits,
            });
        }
        let mut word = [0; size_of::<u32>()];
        word[..bytes.len()].copy_from_slice(&bytes);
        constant.1 = u32::from_ne_bytes(word);
        self.specialized.push((id, bytes));
        Ok(())
    }

    /// Bytes of shared memory that the kernels declare, `None` if a size depends on a calculation.
    pub fn shared_memory_bytes(&self) -> Option<u64> {
        let shared = self.variables.values().filter(|(_, class)| *class == storage::WORKGROUP);
        shared.map(|(pointer, _)| self.size(self.types.get(pointer)?.1[1])).sum()
    }

    fn size(
        &self,
        kind: u32,
    ) -> Option<u64> {
        let (opcode, operands) = self.types.get(&kind)?;
        match *opcode {
            op::TYPE_BOOL => Some(4),
            op::TYPE_INT | op::TYPE_FLOAT => Some(u64::from(operands[0] / 8)),
            op::TYPE_VECTOR | op::TYPE_MATRIX => Some(self.size(operands[0])? * u64::from(operands[1])),
            op::TYPE_ARRAY => Some(self.size(operands[0])? * u64::from(self.constants.get(&operands[1])?.1)),
            op::TYPE_STRUCT => operands.iter().map(|&member| self.size(member)).sum(),
            _ => None,
        }
    }

    pub fn bindings(&self) -> Result<Vec<Binding>, Error> {
        let mut bindings = Vec::new();
        for (id, &(pointer, class)) in &self.variables {
            let decorated = |decoration| self.decorations.get(&(*id, decoration)).copied();
            let Some((set, binding)) = decorated(decoration::DESCRIPTOR_SET).zip(decorated(decoration::BINDING)) else {
                continue;
            };
            let unknown = Error::UnknownBinding {
                set,
                binding,
            };
            let Some(mut kind) = self.types.get(&pointer).map(|(_, operands)| operands[1]) else {
                return Err(unknown);
            };
            let mut count = 1;
            while let Some((op::TYPE_ARRAY, operands)) = self.types.get(&kind) {
                let Some(&(_, length)) = self.constants.get(&operands[1]) else {
                    return Err(unknown);
                };
                kind = operands[0];
                count *= length;
            }
            let old_storage = self.decorations.contains_key(&(kind, decoration::BUFFER_BLOCK));
            let kind = match (class, self.types.get(&kind)) {
                (storage::STORAGE_BUFFER, _) => vk::DescriptorType::STORAGE_BUFFER,
                (storage::UNIFORM, _) if old_storage => vk::DescriptorType::STORAGE_BUFFER,
                (storage::UNIFORM, _) => vk::DescriptorType::UNIFORM_BUFFER,
                (_, Some((op::TYPE_SAMPLER, _))) => vk::DescriptorType::SAMPLER,
                (_, Some((op::TYPE_SAMPLED_IMAGE, _))) => vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                // The sixth operand is 2 for images that are read and written without a sampler.
                (_, Some((op::TYPE_IMAGE, operands))) if operands[5] == 2 => vk::DescriptorType::STORAGE_IMAGE,
                (_, Some((op::TYPE_IMAGE, _))) => vk::DescriptorType::SAMPLED_IMAGE,
                _ => return Err(unknown),
            };
            bindings.push(Binding {
                set,
                binding,
                kind,
                count,
            });
        }
        Ok(bindings)
    }
}

#[cfg(test)]
mod tests {
    use crate::vulkan::{module::Module, shader::Error};

    fn int8_products() -> Module {
        Module::parse(include_bytes!("../roofline/vulkan/kernels/matrix_int8.spv")).unwrap()
    }

    #[test]
    fn specializes_constants_of_the_right_type() {
        let mut module = int8_products();
        assert_eq!(module.kernels, ["main"]);
        module.specialize(&"1=u32:16".parse().unwrap()).unwrap();
        assert_eq!(module.specialized, [(1, 16u32.to_ne_bytes().to_vec())]);
        assert!(matches!(
            module.specialize(&"1=u16:16".parse().unwrap()),
            Err(Error::ConstantType {
                bits: 32,
                ..
            })
        ));
        assert!(matches!(module.specialize(&"99=u32:1".parse().unwrap()), Err(Error::MissingConstant(_))));
    }

    #[test]
    fn rejects_data_that_is_no_module() {
        let kernel = include_bytes!("../roofline/vulkan/kernels/read.spv");
        assert!(matches!(Module::parse(&kernel[..24]), Err(Error::NotSpirv)));
        assert!(matches!(Module::parse(b"\x7fELF"), Err(Error::NotSpirv)));
    }
}
