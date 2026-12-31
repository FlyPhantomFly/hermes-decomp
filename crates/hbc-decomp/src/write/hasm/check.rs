// What an operand may hold in this function: the parser knows its width, only the
// function and the bundle know how many registers, strings, cache slots and
// functions there are.

use crate::error::{Error, Result};
use crate::file::{BytecodeFile, Instruction};
use crate::opcode::{BytecodeFormat, InstructionDef, OperandType};
use crate::write::patch::body::{Body, Slot};

// The property cache an instruction uses, when it has one.
fn cache(def: &InstructionDef) -> Option<&'static str> {
    if !def.name.contains("ById") || def.operand_types.get(2) != Some(&OperandType::UInt8) {
        return None;
    }
    Some(
        if def.name.starts_with("GetById") || def.name.starts_with("TryGetById") {
            "reading"
        } else {
            "writing"
        },
    )
}

fn names_a_function(name: &str, operand: usize, count: usize) -> bool {
    if name.starts_with("CallDirect") {
        return operand == 2;
    }
    let creates = name.starts_with("Create")
        && (name.contains("Closure") || name.starts_with("CreateGenerator"));
    creates && operand + 1 == count
}

pub(crate) fn check_operands(
    file: &BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    original: &[Instruction],
    body: &Body,
) -> Result<()> {
    let frame = file
        .function_headers
        .get(function_id as usize)
        .map_or(0, |h| h.frame_size());
    let is_register = |ty: &OperandType| matches!(ty, OperandType::Reg8 | OperandType::Reg32);
    // What the function already does is allowed, whatever the header says.
    let mut registers = frame;
    let mut slots = std::collections::HashMap::new();
    for insn in original {
        let Some(def) = format.definitions.get(insn.opcode as usize) else {
            continue;
        };
        for op in insn.operands.iter().filter(|op| is_register(&op.ty)) {
            registers = registers.max(op.value.as_u32().map_or(0, |r| r.saturating_add(1)));
        }
        if let (Some(kind), Some(slot)) = (cache(def), insn.operands.get(2)) {
            let highest = slots.entry(kind).or_insert(0);
            *highest = (*highest).max(slot.value.as_u32().unwrap_or(0));
        }
    }

    for line in &body.lines {
        let def = &format.definitions[line.opcode as usize];
        for (n, (slot, ty)) in line.operands.iter().zip(&def.operand_types).enumerate() {
            let Slot::Value(value) = slot else { continue };
            let Some(number) = value.as_u32() else {
                continue;
            };
            let name = &def.name;
            if is_register(ty) && number >= registers {
                return Err(Error::Write(if registers == 0 {
                    format!("{name}: this function has no registers, so r{number} cannot be used")
                } else {
                    format!(
                        "{name}: r{number} is past this function's registers, r0 to r{}",
                        registers - 1
                    )
                }));
            }
            if matches!(
                ty,
                OperandType::UInt8S | OperandType::UInt16S | OperandType::UInt32S
            ) && number as usize >= file.strings.len()
            {
                return Err(Error::Write(format!(
                    "{name}: there is no string {number}; the bundle has {}",
                    file.strings.len()
                )));
            }
            if names_a_function(name, n, def.operand_types.len())
                && number >= file.header.function_count
            {
                return Err(Error::Write(format!(
                    "{name}: there is no function {number}; the bundle has {}",
                    file.header.function_count
                )));
            }
            if n == 2 {
                if let Some(kind) = cache(def) {
                    let highest = slots.get(kind).copied().unwrap_or(0);
                    if number > highest {
                        let allowed = match highest {
                            0 => "only 0".to_string(),
                            _ => format!("0 to {highest}"),
                        };
                        return Err(Error::Write(format!(
                            "{name}: cache slot {number} does not exist, this function has \
                             {allowed} for {kind} a property (0 means no caching)"
                        )));
                    }
                }
            }
        }
    }
    Ok(())
}
