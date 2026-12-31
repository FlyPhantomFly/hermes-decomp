use serde::Deserialize;

use crate::error::{Error, Result};
use crate::io::ByteReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum OperandType {
    Reg8,
    Reg32,
    UInt8,
    UInt16,
    UInt32,
    UInt8S,
    UInt16S,
    UInt32S,
    Addr8,
    Addr32,
    Imm32,
    Double,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OperandValue {
    U8(u8),
    U16(u16),
    U32(u32),
    I8(i8),
    I32(i32),
    F64(f64),
}

impl OperandValue {
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            OperandValue::U8(v) => Some(*v as u32),
            OperandValue::U16(v) => Some(*v as u32),
            OperandValue::U32(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i32(&self) -> Option<i32> {
        match self {
            OperandValue::I8(v) => Some(*v as i32),
            OperandValue::I32(v) => Some(*v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operand {
    pub ty: OperandType,
    pub value: OperandValue,
}

impl OperandType {
    pub fn read(self, reader: &mut ByteReader<'_>) -> Result<OperandValue> {
        let value = match self {
            OperandType::Reg8 | OperandType::UInt8 | OperandType::UInt8S => {
                OperandValue::U8(reader.read_u8()?)
            }
            OperandType::Reg32 | OperandType::UInt32 | OperandType::UInt32S => {
                OperandValue::U32(reader.read_u32()?)
            }
            OperandType::UInt16 | OperandType::UInt16S => OperandValue::U16(reader.read_u16()?),
            OperandType::Addr8 => OperandValue::I8(reader.read_i8()?),
            OperandType::Addr32 => OperandValue::I32(reader.read_i32()?),
            OperandType::Imm32 => OperandValue::I32(reader.read_i32()?),
            OperandType::Double => OperandValue::F64(reader.read_f64()?),
        };
        Ok(value)
    }
}

#[derive(Debug, Clone)]
pub struct InstructionDef {
    pub opcode: u8,
    pub name: String,
    pub operand_types: Vec<OperandType>,
    pub is_jump: bool,
    pub abstract_definition: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct AbstractDefinition {
    pub name: String,
    pub variant_opcodes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct BytecodeFormat {
    pub version: u32,
    pub definitions: Vec<InstructionDef>,
    pub abstract_definitions: Vec<AbstractDefinition>,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case)]
struct JsonFormat {
    Version: u32,
    Definitions: Vec<JsonDefinition>,
    #[serde(default)]
    AbstractDefinitions: Vec<JsonAbstractDefinition>,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case)]
struct JsonDefinition {
    Opcode: u8,
    Name: String,
    OperandTypes: Vec<OperandType>,
    IsJump: bool,
    #[serde(default)]
    AbstractDefinition: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[allow(non_snake_case)]
struct JsonAbstractDefinition {
    Name: String,
    VariantOpcodes: Vec<u8>,
}

impl BytecodeFormat {
    pub fn from_json_str(json: &str) -> Result<Self> {
        let parsed: JsonFormat = serde_json::from_str(json)
            .map_err(|err| Error::Parse(format!("failed to parse format json: {err}")))?;

        let mut definitions = Vec::new();
        let mut max_opcode = 0u8;
        for def in &parsed.Definitions {
            max_opcode = max_opcode.max(def.Opcode);
        }
        definitions.resize_with((max_opcode as usize) + 1, || InstructionDef {
            opcode: 0,
            name: "<invalid>".to_string(),
            operand_types: Vec::new(),
            is_jump: false,
            abstract_definition: None,
        });

        for def in parsed.Definitions {
            definitions[def.Opcode as usize] = InstructionDef {
                opcode: def.Opcode,
                name: def.Name,
                operand_types: def.OperandTypes,
                is_jump: def.IsJump,
                abstract_definition: def.AbstractDefinition,
            };
        }

        let abstract_definitions = parsed
            .AbstractDefinitions
            .into_iter()
            .map(|def| AbstractDefinition {
                name: def.Name,
                variant_opcodes: def.VariantOpcodes,
            })
            .collect();

        Ok(Self {
            version: parsed.Version,
            definitions,
            abstract_definitions,
        })
    }

    pub fn for_version(version: u32) -> Result<Self> {
        let json = format_json_for_version(version).ok_or(Error::MissingFormat(version))?;
        Self::from_json_str(json)
    }

    pub fn for_version_or_latest(version: u32) -> Result<(Self, u32)> {
        if let Ok(format) = Self::for_version(version) {
            return Ok((format, version));
        }
        let available = available_versions();
        let mut fallback = None;
        for v in available.iter().copied() {
            if v <= version {
                fallback = Some(v);
            }
        }
        let fallback = fallback.ok_or(Error::MissingFormat(version))?;
        let format = Self::for_version(fallback)?;
        Ok((format, fallback))
    }
}

include!(concat!(env!("OUT_DIR"), "/bytecode_formats.rs"));

// CallBuiltin index -> name table for a given HBC version. The builtin ordering
// is version-specific (parsed from each Hermes release's Builtins.def). If the
// exact version has no table, fall back to the nearest available version that is
// `<= version` (the table changes only on release boundaries).
pub fn builtins_for_version(version: u32) -> Vec<String> {
    let json = builtins_json_for_version(version).or_else(|| {
        builtin_table_versions()
            .iter()
            .rev()
            .find(|&&v| v <= version)
            .and_then(|&v| builtins_json_for_version(v))
    });
    json.and_then(|j| serde_json::from_str::<Vec<String>>(j).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod released_tables {
    use super::*;

    fn opcode(format: &BytecodeFormat, name: &str) -> Option<u8> {
        let found = format.definitions.iter().find(|def| def.name == name)?;
        Some(found.opcode)
    }

    // hermes-compiler 260318099.0.x, tag hermes-v260318099.0.9. Number-only
    // greater-than jumps do not exist there. Listing them moved every later
    // opcode, so `===` read as `>=`.
    #[test]
    fn v99_ends_like_the_released_compiler() {
        let format = BytecodeFormat::for_version(99).unwrap();
        assert_eq!(format.definitions.len(), 220);
        assert_eq!(opcode(&format, "JGreaterN"), None);
        assert_eq!(opcode(&format, "JNotGreaterEqualLong"), Some(207));
        assert_eq!(opcode(&format, "JEqual"), Some(208));
        assert_eq!(opcode(&format, "JStrictEqual"), Some(212));
        assert_eq!(opcode(&format, "JStrictNotEqual"), Some(214));
        assert_eq!(opcode(&format, "JmpBuiltinIsNotLong"), Some(219));
    }

    // Hermes `static_h` at 64d47e223980. No release emits HBC 100 yet, and the
    // branch has since changed `IteratorClose` and added builtins without
    // raising the number, so this pins the build the table was made from.
    #[test]
    fn v100_matches_the_build_it_was_made_from() {
        let format = BytecodeFormat::for_version(100).unwrap();
        assert_eq!(format.definitions.len(), 221);
        let operands = |name: &str| {
            let index = opcode(&format, name).unwrap() as usize;
            format.definitions[index].operand_types.len()
        };
        assert_eq!(opcode(&format, "Imul"), Some(45));
        assert_eq!(operands("NewObjectWithParent"), 3);
        assert_eq!(operands("NewFastArray"), 3);
        assert_eq!(operands("CreateThisForNew"), 4);
        assert_eq!(operands("CreateThisForSuper"), 5);
        assert_eq!(operands("IteratorClose"), 2);
        let names = builtins_for_version(100);
        assert_eq!(names.len(), 85);
        assert_eq!(names[82], "HermesBuiltin.spawnAsync");
    }

    // Builtins.def lists the two normal methods, Symbol and eval, first.
    #[test]
    fn builtins_are_numbered_like_builtins_def() {
        for (version, count, spawn) in [(98, 59, 57), (99, 61, 58)] {
            let names = builtins_for_version(version);
            assert_eq!(names.len(), count);
            assert_eq!(names[0], "Symbol");
            assert_eq!(names[2], "Array.isArray");
            assert_eq!(names[39], "HermesBuiltin.silentSetPrototypeOf");
            assert_eq!(names[spawn], "HermesBuiltin.spawnAsync");
        }
    }
}
