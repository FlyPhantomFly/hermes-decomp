// What an operand may hold in this function: the parser knows its width, only the
// function and the bundle know how many registers, strings, cache slots and
// functions there are.

use crate::error::{Error, Result};
use crate::file::{BytecodeFile, Instruction};
use crate::opcode::builtins_for_version;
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

// What an instruction takes from the bundle's tables: a builtin, a BigInt, a
// regular expression, or the values of a literal in a buffer. The VM does not
// check these, so a number that names nothing has to be refused here.
fn check_references(
    file: &BytecodeFile,
    name: &str,
    operand: &dyn Fn(usize) -> Option<u32>,
) -> std::result::Result<(), String> {
    let missing = |kind: &str, number: u32, count: usize| {
        Err(format!(
            "{name}: there is no {kind} {number}; the bundle has {count}"
        ))
    };
    let builtin = name.starts_with("CallBuiltin")
        || name.starts_with("JmpBuiltinIs")
        || name == "GetBuiltinClosure";
    if builtin {
        let count = builtins_for_version(file.header.version).len();
        if let Some(number) = operand(1).filter(|&n| count > 0 && n as usize >= count) {
            return Err(format!(
                "{name}: there is no builtin {number}; this bytecode version has {count}"
            ));
        }
    }
    if name.starts_with("LoadConstBigInt") {
        let count = file.big_int_table.len();
        if let Some(number) = operand(1).filter(|&n| n as usize >= count) {
            return missing("BigInt", number, count);
        }
    }
    if name == "CreateRegExp" {
        let count = file.reg_exp_table.len();
        if let Some(number) = operand(3).filter(|&n| n as usize >= count) {
            return missing("regular expression", number, count);
        }
    }

    let unreadable = |what: &str, offset: u32, count: u32| {
        Err(format!(
            "{name}: the {what} buffer does not hold {count} values at offset {offset}"
        ))
    };
    let holds = |read: Result<Vec<_>>, count: u32| read.is_ok_and(|v| v.len() == count as usize);
    if name.starts_with("NewArrayWithBuffer") {
        if let (Some(count), Some(offset)) = (operand(2), operand(3)) {
            if !holds(file.read_array_buffer_series(offset, count), count) {
                return unreadable("array", offset, count);
            }
        }
        return Ok(());
    }
    if !name.contains("ObjectWithBuffer") {
        return Ok(());
    }
    // With a parent or a type the shape comes one operand later; up to
    // bytecode 96 there is no shape table and the offsets are in the line.
    let parent = name.ends_with("AndParent") || name.starts_with("NewTyped");
    let (keys, values, count) = if file.obj_shape_table.is_empty() && !parent {
        let (Some(count), Some(keys), Some(values)) = (operand(2), operand(3), operand(4)) else {
            return Ok(());
        };
        (keys, values, count)
    } else {
        let at = if parent { 2 } else { 1 };
        let (Some(id), Some(values)) = (operand(at), operand(at + 1)) else {
            return Ok(());
        };
        let Some(shape) = file.shape_at(id) else {
            return missing("object shape", id, file.obj_shape_table.len());
        };
        (shape.key_buffer_offset, values, shape.num_props)
    };
    if !holds(file.read_key_buffer_series(keys, count), count) {
        return unreadable("object key", keys, count);
    }
    if !holds(file.read_value_buffer_series(values, count), count) {
        return unreadable("object value", values, count);
    }
    Ok(())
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
        let operand = |n: usize| match line.operands.get(n) {
            Some(Slot::Value(value)) => value.as_u32(),
            _ => None,
        };
        // As above: what the function already does is allowed.
        let unchanged = original.iter().any(|insn| {
            insn.opcode == line.opcode
                && (1..insn.operands.len()).all(|n| {
                    matches!(def.operand_types[n], OperandType::Reg8 | OperandType::Reg32)
                        || matches!(line.operands.get(n), Some(Slot::Target(_)))
                        || insn.operands[n].value.as_u32() == operand(n)
                })
        });
        if !unchanged {
            check_references(file, &def.name, &operand).map_err(Error::Write)?;
        }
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
