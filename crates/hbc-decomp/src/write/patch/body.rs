// Rewrite one function's body together with everything that points into it.
//
// A body is more than its instructions. Jumps hold distances, a `switch` keeps a
// table of distances after the code, and `try` is a list of positions in the
// function's info. Hermes also stores identical functions once, so several
// headers can point at the same bytes. A rewrite has to keep all of that true,
// or the bundle loads and then does the wrong thing.

use std::collections::{BTreeSet, HashMap};

use crate::error::{Error, Result};
use crate::file::{BytecodeFile, ExceptionHandler, Instruction};
use crate::format::{
    FunctionHeader, FunctionHeaderLayout, FLAG_HAS_EXCEPTION_HANDLER, FLAG_OVERFLOWED,
};
use crate::opcode::{BytecodeFormat, Operand, OperandType, OperandValue};
use crate::write::encode::encode_function_body;
use crate::write::header_write as hw;
use crate::write::serialize::{finalize_raw_image, section_offset};

use super::strings::legacy_debug_info_offset_pos;

/// An operand as written: a value, or the mark of the place a jump goes to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    Value(OperandValue),
    Target(u32),
}

/// One instruction of an edited function.
#[derive(Debug, Clone)]
pub struct Line {
    pub opcode: u8,
    pub operands: Vec<Slot>,
    /// The offset written in front of the line: where the instruction was.
    pub origin: Option<u32>,
    /// The `L12:` marks on their own lines above it.
    pub labels: Vec<u32>,
}

/// An edited function, in the order of its lines.
#[derive(Debug, Clone, Default)]
pub struct Body {
    pub lines: Vec<Line>,
    /// Marks after the last instruction: the end of the function.
    pub end_labels: Vec<u32>,
}

impl Body {
    /// Already decoded instructions, each remembering where it was, with the
    /// jumps turned into marks. Inserting lines then keeps every jump.
    pub fn from_instructions(instructions: &[Instruction]) -> Body {
        let lines = instructions
            .iter()
            .map(|insn| Line {
                opcode: insn.opcode,
                operands: insn
                    .operands
                    .iter()
                    .map(|op| match (op.ty, op.value.as_i32()) {
                        (OperandType::Addr8 | OperandType::Addr32, Some(rel)) => {
                            Slot::Target((insn.offset as i32).wrapping_add(rel) as u32)
                        }
                        _ => Slot::Value(op.value),
                    })
                    .collect(),
                origin: Some(insn.offset),
                labels: Vec::new(),
            })
            .collect();
        Body {
            lines,
            end_labels: Vec::new(),
        }
    }
}

pub(crate) fn operand_size(ty: OperandType) -> u32 {
    match ty {
        OperandType::Reg8 | OperandType::UInt8 | OperandType::UInt8S | OperandType::Addr8 => 1,
        OperandType::UInt16 | OperandType::UInt16S => 2,
        OperandType::Reg32
        | OperandType::UInt32
        | OperandType::UInt32S
        | OperandType::Addr32
        | OperandType::Imm32 => 4,
        OperandType::Double => 8,
    }
}

/// Where the lines of a body come to lie, and the marks that name them.
pub(crate) struct Layout {
    pub offsets: Vec<u32>,
    pub end: u32,
    labels: HashMap<u32, BTreeSet<u32>>,
    origins: HashMap<u32, BTreeSet<u32>>,
}

impl Layout {
    pub(crate) fn of(body: &Body, format: &BytecodeFormat) -> Result<Layout> {
        let mut layout = Layout {
            offsets: Vec::with_capacity(body.lines.len()),
            end: 0,
            labels: HashMap::new(),
            origins: HashMap::new(),
        };
        for line in &body.lines {
            let def = format
                .definitions
                .get(line.opcode as usize)
                .ok_or_else(|| Error::Write(format!("unknown opcode {}", line.opcode)))?;
            if line.operands.len() != def.operand_types.len() {
                return Err(Error::Write(format!(
                    "{}: expected {} operands, got {}",
                    def.name,
                    def.operand_types.len(),
                    line.operands.len()
                )));
            }
            layout.offsets.push(layout.end);
            for label in &line.labels {
                layout.labels.entry(*label).or_default().insert(layout.end);
            }
            if let Some(origin) = line.origin {
                layout.origins.entry(origin).or_default().insert(layout.end);
            }
            layout.end += 1 + def
                .operand_types
                .iter()
                .map(|t| operand_size(*t))
                .sum::<u32>();
        }
        for label in &body.end_labels {
            layout.labels.entry(*label).or_default().insert(layout.end);
        }
        Ok(layout)
    }

    fn marked(&self) -> bool {
        !self.labels.is_empty() || !self.origins.is_empty()
    }

    /// The new position of `L<mark>`: a label line says it outright, and the
    /// offset in front of a line says it for the places that have no label.
    pub(crate) fn find(&self, mark: u32) -> Result<Option<u32>> {
        if let Some(places) = self.labels.get(&mark) {
            return match places.len() {
                1 => Ok(places.first().copied()),
                _ => Err(Error::Write(format!("L{mark} marks two lines: keep one"))),
            };
        }
        match self.origins.get(&mark) {
            None => Ok(None),
            Some(places) if places.len() == 1 => Ok(places.first().copied()),
            Some(_) => Err(Error::Write(format!(
                "two lines start with {mark:04x}, so L{mark} could mean either: put `L{mark}:` \
                 on its own line above the right one"
            ))),
        }
    }

    /// Where a jump written as `L<mark>` goes. Text with no offsets and no
    /// labels at all, typed from scratch, counts bytes.
    pub(crate) fn jump_target(&self, mark: u32) -> Result<u32> {
        if let Some(at) = self.find(mark)? {
            return Ok(at);
        }
        if !self.marked() && (mark == self.end || self.offsets.binary_search(&mark).is_ok()) {
            return Ok(mark);
        }
        Err(Error::Write(format!(
            "no line is marked L{mark}: put `L{mark}:` on its own line above the instruction \
             the jump should reach"
        )))
    }
}

/// Which operand of a switch holds the distance to its table, and whether the
/// table pairs strings with distances.
fn switch_shape(name: &str) -> Option<(usize, bool)> {
    match name {
        "SwitchImm" | "UIntSwitchImm" => Some((1, false)),
        "StringSwitchImm" => Some((2, true)),
        _ => None,
    }
}

/// A switch's jump table, which lies after the code.
#[derive(Debug, Clone)]
pub(crate) struct SwitchTable {
    /// The switch instruction, in the function.
    pub offset: u32,
    pub opcode: u8,
    /// The operands that must not change: everything but the two distances.
    pub fixed: Vec<OperandValue>,
    /// The table, in the file.
    pub position: usize,
    pub length: usize,
    pub strings: Option<Vec<u32>>,
    /// Where each case goes, in the function.
    pub targets: Vec<u32>,
}

fn fixed_operands(values: &[OperandValue], table_operand: usize) -> Vec<OperandValue> {
    values
        .iter()
        .enumerate()
        .filter(|(i, v)| *i != table_operand && !matches!(v, OperandValue::I32(_)))
        .map(|(_, v)| *v)
        .collect()
}

pub(crate) fn switch_tables(
    file: &BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    instructions: &[Instruction],
) -> Result<Vec<SwitchTable>> {
    let start = file
        .function_headers
        .get(function_id as usize)
        .ok_or_else(|| Error::Write(format!("invalid function id {function_id}")))?
        .offset() as usize;
    let base = file.instruction_offset as usize;
    let mut tables = Vec::new();
    for insn in instructions {
        let Some(def) = format.definitions.get(insn.opcode as usize) else {
            continue;
        };
        let Some((table_operand, stringy)) = switch_shape(&def.name) else {
            continue;
        };
        let number = |n: usize| {
            insn.operands
                .get(n)
                .and_then(|o| o.value.as_u32())
                .ok_or_else(|| Error::Write(format!("{}: operand {n} is missing", def.name)))
        };
        let count = if stringy {
            number(4)? as usize
        } else {
            (number(4)?.checked_sub(number(3)?)).ok_or_else(|| {
                Error::Write("switch table with a maximum below its minimum".into())
            })? as usize
                + 1
        };
        let position = (start + insn.offset as usize + number(table_operand)? as usize + 3) & !3;
        let entry = if stringy { 8 } else { 4 };
        let length = count.saturating_mul(entry);
        let bytes = position
            .checked_sub(base)
            .and_then(|at| file.instructions.get(at..at.checked_add(length)?))
            .ok_or_else(|| Error::Write("switch table outside the bytecode".into()))?;
        let word = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let targets = bytes
            .chunks_exact(entry)
            .map(|c| insn.offset.wrapping_add(word(&c[entry - 4..])))
            .collect();
        // A string case is its string id followed by its target.
        let strings = stringy.then(|| bytes.chunks_exact(entry).map(word).collect());
        let values: Vec<OperandValue> = insn.operands.iter().map(|o| o.value).collect();
        tables.push(SwitchTable {
            offset: insn.offset,
            opcode: insn.opcode,
            fixed: fixed_operands(&values, table_operand),
            position,
            length,
            strings,
            targets,
        });
    }
    Ok(tables)
}

/// Positions that only a table names: the cases of a switch, and the two ends
/// and the handler of a try. A listing labels them, so that they stay with their
/// lines when it is edited.
pub(crate) fn table_marks(
    file: &BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    instructions: &[Instruction],
) -> BTreeSet<u32> {
    let mut marks = BTreeSet::new();
    if let Ok(tables) = switch_tables(file, format, function_id, instructions) {
        for table in tables {
            marks.extend(table.targets);
        }
    }
    for handler in file
        .exception_handlers
        .get(&function_id)
        .into_iter()
        .flatten()
    {
        if handler.start < handler.end {
            marks.extend([handler.start, handler.end, handler.target]);
        }
    }
    // A switch's default is a jump operand of an instruction not flagged as one.
    for insn in instructions {
        for op in &insn.operands {
            if matches!(op.ty, OperandType::Addr8 | OperandType::Addr32) {
                if let Some(rel) = op.value.as_i32() {
                    marks.insert((insn.offset as i32).wrapping_add(rel) as u32);
                }
            }
        }
    }
    marks
}

/// A new switch table, and the line whose operand has to point at it.
struct NewTable {
    line: usize,
    operand: usize,
    bytes: Vec<u8>,
    strings: bool,
    /// The same entries as before.
    unchanged: bool,
}

/// Put `body` in the place of function `function_id` and return the new image.
pub fn rewrite_function(
    file: &mut BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    body: &Body,
) -> Result<Vec<u8>> {
    if body.lines.is_empty() {
        return Err(Error::Write(
            "a function needs at least one instruction".into(),
        ));
    }
    let original = file.decode_function_instructions(format, function_id)?;
    let old_end = original.last().map_or(0, |i| i.offset + i.length);
    let layout = Layout::of(body, format)?;
    // With every instruction where it was, a place needs no mark.
    let same_places = original.len() == body.lines.len()
        && layout.end == old_end
        && original
            .iter()
            .zip(&body.lines)
            .zip(&layout.offsets)
            .all(|((old, new), at)| old.offset == *at && old.opcode == new.opcode);
    let place = |mark: u32| -> Result<Option<u32>> {
        Ok(layout.find(mark)?.or(same_places.then_some(mark)))
    };

    let mut instructions = Vec::with_capacity(body.lines.len());
    for (line, offset) in body.lines.iter().zip(&layout.offsets) {
        let def = &format.definitions[line.opcode as usize];
        let mut operands = Vec::with_capacity(line.operands.len());
        for (slot, ty) in line.operands.iter().zip(&def.operand_types) {
            let value = match slot {
                Slot::Value(value) => *value,
                Slot::Target(mark) => {
                    let target = layout.jump_target(*mark)?;
                    relative(&def.name, *ty, *offset, target, *mark)?
                }
            };
            operands.push(Operand { ty: *ty, value });
        }
        instructions.push(Instruction {
            offset: *offset,
            opcode: line.opcode,
            operands,
            length: 1 + def
                .operand_types
                .iter()
                .map(|t| operand_size(*t))
                .sum::<u32>(),
        });
    }

    let old_tables = switch_tables(file, format, function_id, &original)?;
    let mut tables = Vec::new();
    for (index, (line, insn)) in body.lines.iter().zip(&instructions).enumerate() {
        let name = &format.definitions[line.opcode as usize].name;
        let Some((operand, stringy)) = switch_shape(name) else {
            continue;
        };
        let values: Vec<OperandValue> = insn.operands.iter().map(|o| o.value).collect();
        let fixed = fixed_operands(&values, operand);
        let alike: Vec<&SwitchTable> = old_tables
            .iter()
            .filter(|t| t.opcode == line.opcode && t.fixed == fixed)
            .collect();
        let old = line
            .origin
            .and_then(|at| alike.iter().find(|t| t.offset == at))
            .copied()
            .or_else(|| (alike.len() == 1).then(|| alike[0]))
            .ok_or_else(|| {
                Error::Write(format!(
                    "this {name} is not one of the function's switches: only its default \
                     label can be changed, and a new switch cannot be written"
                ))
            })?;
        let mut bytes = Vec::with_capacity(old.length);
        let mut unchanged = true;
        for (case, mark) in old.targets.iter().enumerate() {
            let target = place(*mark)?.ok_or_else(|| {
                Error::Write(format!(
                    "a case of the switch goes to L{mark}, and no line is marked so: put \
                     `L{mark}:` above the instruction that case should reach"
                ))
            })?;
            let distance = target.wrapping_sub(insn.offset);
            unchanged &= distance == mark.wrapping_sub(old.offset);
            if let Some(strings) = &old.strings {
                bytes.extend_from_slice(&strings[case].to_le_bytes());
            }
            bytes.extend_from_slice(&distance.to_le_bytes());
        }
        tables.push(NewTable {
            line: index,
            operand,
            bytes,
            strings: stringy,
            unchanged,
        });
    }

    let handlers = match file.exception_handlers.get(&function_id) {
        None => None,
        Some(old) => Some(move_handlers(old, format, body, &layout, old_end, &place)?),
    };

    write_image(
        file,
        format,
        function_id,
        instructions,
        tables,
        old_tables,
        handlers,
    )
}

fn relative(name: &str, ty: OperandType, from: u32, to: u32, mark: u32) -> Result<OperandValue> {
    let distance = to as i64 - from as i64;
    match ty {
        OperandType::Addr8 => i8::try_from(distance).map(OperandValue::I8).map_err(|_| {
            Error::Write(format!(
                "{name} cannot reach L{mark} ({distance} bytes away, at most 127): use {name}Long"
            ))
        }),
        OperandType::Addr32 => i32::try_from(distance)
            .map(OperandValue::I32)
            .map_err(|_| Error::Write(format!("{name}: L{mark} is too far away"))),
        _ => Err(Error::Write(format!("{name}: that operand takes no label"))),
    }
}

/// The try blocks of a function, moved with their lines. A body with no `Catch`
/// left has no try blocks: every range becomes empty.
fn move_handlers(
    old: &[ExceptionHandler],
    format: &BytecodeFormat,
    body: &Body,
    layout: &Layout,
    old_end: u32,
    place: &dyn Fn(u32) -> Result<Option<u32>>,
) -> Result<Vec<ExceptionHandler>> {
    let catches: BTreeSet<u32> = body
        .lines
        .iter()
        .zip(&layout.offsets)
        .filter(|(line, _)| format.definitions[line.opcode as usize].name == "Catch")
        .map(|(_, at)| *at)
        .collect();
    let empty = ExceptionHandler {
        start: 0,
        end: 0,
        target: 0,
    };
    let how = "or remove every `Catch` to drop the function's try blocks";
    let mut moved = Vec::with_capacity(old.len());
    for handler in old {
        if catches.is_empty() || handler.start >= handler.end {
            moved.push(empty);
            continue;
        }
        let target = place(handler.target)?
            .filter(|at| catches.contains(at))
            .ok_or_else(|| {
                Error::Write(format!(
                    "this function has a try block whose catch starts at L{}: keep `L{0}:` \
                     directly above its `Catch` line, {how}",
                    handler.target
                ))
            })?;
        let start = place(handler.start)?.ok_or_else(|| {
            Error::Write(format!(
                "a try block of this function starts at L{}: keep `L{0}:` above its first \
                 instruction, {how}",
                handler.start
            ))
        })?;
        let end = match place(handler.end)? {
            Some(at) => at,
            None if handler.end == old_end => layout.end,
            None => {
                return Err(Error::Write(format!(
                    "a try block of this function ends at L{}: keep `L{0}:` above the first \
                     instruction after it, {how}",
                    handler.end
                )))
            }
        };
        if start > end {
            return Err(Error::Write(format!(
                "a try block of this function would end before it starts (L{} to L{})",
                handler.start, handler.end
            )));
        }
        moved.push(ExceptionHandler { start, end, target });
    }
    Ok(moved)
}

/// Code and tables as they lie from `start` in the file.
fn lay_out(
    start: usize,
    instructions: &mut [Instruction],
    tables: &[NewTable],
    code_length: usize,
) -> Result<(Vec<(usize, u32)>, usize)> {
    let mut cursor = start + code_length;
    let mut places = Vec::with_capacity(tables.len());
    for table in tables {
        cursor = (cursor + 3) & !3;
        let insn = &instructions[table.line];
        let from = start + insn.offset as usize;
        let written = insn.operands[table.operand].value.as_u32().unwrap_or(0);
        // Keep the number as written when it already finds the table.
        let distance = if (from + written as usize + 3) & !3 == cursor {
            written
        } else {
            u32::try_from(cursor - from)
                .map_err(|_| Error::Write("switch table too far from its switch".into()))?
        };
        places.push((cursor, distance));
        cursor += table.bytes.len();
    }
    Ok((places, cursor - start))
}

fn assemble_block(
    start: usize,
    instructions: &[Instruction],
    tables: &[NewTable],
    places: &[(usize, u32)],
    length: usize,
    format: &BytecodeFormat,
) -> Result<Vec<u8>> {
    let mut instructions = instructions.to_vec();
    for (table, (_, distance)) in tables.iter().zip(places) {
        instructions[table.line].operands[table.operand].value = OperandValue::U32(*distance);
    }
    let mut block = encode_function_body(format, &instructions)?;
    block.resize(length, 0);
    for (table, (at, _)) in tables.iter().zip(places) {
        let at = at - start;
        block[at..at + table.bytes.len()].copy_from_slice(&table.bytes);
    }
    Ok(block)
}

fn write_image(
    file: &mut BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    mut instructions: Vec<Instruction>,
    tables: Vec<NewTable>,
    old_tables: Vec<SwitchTable>,
    handlers: Option<Vec<ExceptionHandler>>,
) -> Result<Vec<u8>> {
    let index = function_id as usize;
    let header = file
        .function_headers
        .get(index)
        .ok_or_else(|| Error::Write(format!("invalid function id {function_id}")))?;
    let start = header.offset() as usize;
    let old_size = header.bytecode_size_in_bytes() as usize;
    let info_offset = info_offset_of(header);
    let mut old_end = start + old_size;
    for table in &old_tables {
        old_end = old_end.max(table.position + table.length);
    }
    let mut shared = false;
    for (other, header) in file.function_headers.iter().enumerate() {
        if other == index {
            continue;
        }
        let at = header.offset() as usize;
        let past = at + header.bytecode_size_in_bytes() as usize;
        if at == start || (at < start + old_size && past > start) {
            shared = true;
        } else if at < old_end && past > old_end {
            return Err(Error::Write(format!(
                "function {other} overlaps this one's end: not a layout that can be rewritten"
            )));
        }
    }
    let raw = file
        .raw_bytes
        .clone()
        .ok_or_else(|| Error::Write("no raw_bytes".into()))?;
    if old_end > raw.len() {
        return Err(Error::Write("function body out of range".into()));
    }

    let code_length = instructions
        .iter()
        .map(|i| i.length as usize)
        .sum::<usize>();
    let handlers_change = handlers.as_ref().is_some_and(|new| {
        file.exception_handlers
            .get(&function_id)
            .is_some_and(|old| {
                old.iter()
                    .zip(new)
                    .any(|(a, b)| (a.start, a.end, a.target) != (b.start, b.end, b.target))
            })
    });

    let (places, length) = lay_out(start, &mut instructions, &tables, code_length)?;
    let block = assemble_block(start, &instructions, &tables, &places, length, format)?;
    if code_length == old_size && !handlers_change && raw[start..old_end] == block[..] {
        return Ok(raw);
    }

    // A function that shares its bytes gets a copy of its own after them, and
    // the others keep the original.
    let (new_start, removed, block) = if shared {
        if tables.iter().any(|t| t.strings && !t.unchanged) {
            return Err(Error::Write(
                "this function shares its bytes with another and switches on strings, which \
                 Hermes looks up once for both: change it without moving its cases"
                    .into(),
            ));
        }
        let (places, length) = lay_out(old_end, &mut instructions, &tables, code_length)?;
        let block = assemble_block(old_end, &instructions, &tables, &places, length, format)?;
        (old_end, 0, block)
    } else {
        (start, old_end - start, block)
    };

    // What follows the code has to stay 4 byte aligned: switch tables of later
    // functions, and the info region. Pad outside the function.
    let mut block = block;
    let pad = (removed as i64 - block.len() as i64).rem_euclid(4) as usize;
    block.resize(block.len() + pad, 0);
    let delta = block.len() as i64 - removed as i64;
    let threshold = new_start + removed;
    let moved = |at: usize| {
        if at >= threshold {
            (at as i64 + delta) as usize
        } else {
            at
        }
    };

    let mut rebuilt = Vec::with_capacity((raw.len() as i64 + delta) as usize);
    rebuilt.extend_from_slice(&raw[..new_start]);
    rebuilt.extend_from_slice(&block);
    rebuilt.extend_from_slice(&raw[threshold..]);

    let version = file.header.version;
    let section = section_offset(file, "function_headers")
        .ok_or_else(|| Error::Write("function_headers section missing".into()))?
        as usize;
    let modern = file.header.function_header_layout == FunctionHeaderLayout::Modern12;
    let slot_size = if modern { 12 } else { 16 };
    let mut headers = file.function_headers.clone();
    for (i, header) in headers.iter_mut().enumerate() {
        let slot = section + i * slot_size;
        if slot + slot_size > rebuilt.len() {
            break;
        }
        let target = i == index;
        let offset = if target {
            new_start
        } else {
            moved(header.offset() as usize)
        };
        let size = if target {
            code_length
        } else {
            header.bytecode_size_in_bytes() as usize
        };
        let info = match info_offset_of(header) {
            0 => 0,
            at => moved(at),
        };
        let flag_byte = if modern { 11 } else { 15 };
        if rebuilt[slot + flag_byte] & FLAG_OVERFLOWED != 0 {
            let large = if modern {
                hw::read_modern_large_pointer(&rebuilt[slot..slot + 12])?
            } else {
                hw::read_legacy_large_pointer(&rebuilt[slot..slot + 16])?
            } as usize;
            let new_large = moved(large);
            if new_large != large {
                let by = new_large as i64 - large as i64;
                if modern {
                    hw::shift_modern_large_pointer(&mut rebuilt[slot..slot + 12], by)?;
                } else {
                    hw::shift_legacy_large_pointer(&mut rebuilt[slot..slot + 16], by)?;
                }
            }
            let size_at = new_large + if modern { 12 } else { 8 };
            put_u32(&mut rebuilt, new_large, offset)?;
            put_u32(&mut rebuilt, size_at, size)?;
            // Legacy large headers also store a position, which moves with them.
            // The info itself follows the header in both layouts.
            if !modern {
                let at = new_large + 16;
                let stored = rebuilt
                    .get(at..at + 4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
                    .ok_or_else(|| Error::Write("function header slot out of range".into()))?;
                if stored != 0 {
                    put_u32(&mut rebuilt, at, moved(stored))?;
                }
            }
        } else {
            let mut updated = header.clone();
            set_header(&mut updated, offset, size, info);
            let wide = matches!(&updated, FunctionHeader::Legacy(h) if h.frame_size >= 1 << 7);
            if wide || !hw::fits_small_header(modern, offset, size, info) {
                let info_at = hw::make_header_large(&mut rebuilt, slot, &updated, version)?;
                set_header(header, offset, size, info_at);
                continue;
            } else if let FunctionHeader::Legacy(h) = &updated {
                // Written whole: injecting a stub also changes the register count.
                let bytes = hw::write_function_header_legacy_small(
                    h.offset,
                    h.param_count,
                    h.bytecode_size_in_bytes,
                    h.function_name,
                    h.info_offset,
                    h.frame_size,
                    h.environment_size,
                    h.highest_read_cache_index,
                    h.highest_write_cache_index,
                    h.flags,
                );
                rebuilt[slot..slot + 16].copy_from_slice(&bytes);
            } else {
                let mut bytes = [0u8; 16];
                bytes[..12].copy_from_slice(&rebuilt[slot..slot + 12]);
                let mut bits = u128::from_le_bytes(bytes);
                bits &= !((1u128 << 25) - 1);
                bits |= offset as u128;
                bits &= !(((1u128 << 14) - 1) << 32);
                bits |= (size as u128) << 32;
                rebuilt[slot..slot + 12].copy_from_slice(&bits.to_le_bytes()[..12]);
            }
        }
        set_header(header, offset, size, info);
    }

    // The debug info section sits after the code, so it moves as well.
    if file.header.debug_info_offset != 0 {
        let at = if modern {
            108
        } else {
            legacy_debug_info_offset_pos(&file.header)
        };
        let shifted = moved(file.header.debug_info_offset as usize);
        put_u32(&mut rebuilt, at, shifted)?;
        file.header.debug_info_offset = shifted as u32;
    }

    if let Some(handlers) = handlers.filter(|_| handlers_change) {
        let twin = file.function_headers.iter().enumerate().any(|(i, other)| {
            i != index
                && info_offset_of(other) == info_offset
                && other.flags() & FLAG_HAS_EXCEPTION_HANDLER != 0
        });
        if twin {
            return Err(Error::Write(
                "this function's try blocks are shared with another function and cannot be moved"
                    .into(),
            ));
        }
        let table = (info_offset_of(&headers[index]) + 3) & !3;
        let count = rebuilt
            .get(table..table + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
        if count != Some(handlers.len()) {
            return Err(Error::Write("the exception table was not found".into()));
        }
        for (n, handler) in handlers.iter().enumerate() {
            let at = table + 4 + n * 12;
            put_u32(&mut rebuilt, at, handler.start as usize)?;
            put_u32(&mut rebuilt, at + 4, handler.end as usize)?;
            put_u32(&mut rebuilt, at + 8, handler.target as usize)?;
        }
        file.exception_handlers.insert(function_id, handlers);
    }

    file.function_headers = headers;
    file.instructions = rebuilt[file.instruction_offset as usize..].to_vec();
    let out = finalize_raw_image(rebuilt)?;
    file.raw_bytes = Some(out.clone());
    Ok(out)
}

fn info_offset_of(header: &FunctionHeader) -> usize {
    match header {
        FunctionHeader::Legacy(h) => h.info_offset as usize,
        FunctionHeader::Modern(h) => h.info_offset as usize,
    }
}

fn set_header(header: &mut FunctionHeader, offset: usize, size: usize, info: usize) {
    match header {
        FunctionHeader::Legacy(h) => {
            h.offset = offset as u32;
            h.bytecode_size_in_bytes = size as u32;
            h.info_offset = info as u32;
        }
        FunctionHeader::Modern(h) => {
            h.offset = offset as u32;
            h.bytecode_size_in_bytes = size as u32;
            h.info_offset = info as u32;
        }
    }
}

fn put_u32(buffer: &mut [u8], at: usize, value: usize) -> Result<()> {
    let value = u32::try_from(value)
        .map_err(|_| Error::Write(format!("{value} does not fit a header field")))?;
    buffer
        .get_mut(at..at + 4)
        .ok_or_else(|| Error::Write("header field out of range".into()))?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}
