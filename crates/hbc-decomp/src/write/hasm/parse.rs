// Parse HASM text (our disasm dialect) back into instructions.

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::file::{BytecodeFile, Instruction};
use crate::opcode::{BytecodeFormat, Operand, OperandType, OperandValue};
use crate::util::escape_js_string;
use crate::write::patch::body::{operand_size, Body, Layout, Line, Slot};

use super::{HasmFunction, HasmModule};

// Parse a single function body in our disasm dialect into instructions.
//
// Accepts lines like:
//   0000  LoadConstUndefined r0
//   LoadConstString r1, "hello"
//   JmpTrue L12, r0
//   L12:
//   Ret r0
//
// `string_lookup` maps literal content → string id (from the host BytecodeFile).
pub fn parse_hasm_function(
    text: &str,
    format: &BytecodeFormat,
    string_lookup: &HashMap<String, u32>,
) -> Result<Vec<Instruction>> {
    let body = parse_hasm_body(text, format, string_lookup)?;
    let layout = Layout::of(&body, format)?;
    let mut out = Vec::with_capacity(body.lines.len());
    for (line, offset) in body.lines.iter().zip(&layout.offsets) {
        let def = &format.definitions[line.opcode as usize];
        let mut operands = Vec::with_capacity(def.operand_types.len());
        for (slot, ty) in line.operands.iter().zip(&def.operand_types) {
            let value = match slot {
                Slot::Value(value) => *value,
                Slot::Target(mark) => {
                    let rel = layout.jump_target(*mark)? as i64 - *offset as i64;
                    if *ty == OperandType::Addr8 {
                        OperandValue::I8(
                            i8::try_from(rel)
                                .map_err(|_| Error::Write(format!("Addr8 out of range: {rel}")))?,
                        )
                    } else {
                        OperandValue::I32(rel as i32)
                    }
                }
            };
            operands.push(Operand { ty: *ty, value });
        }
        let length = 1 + def
            .operand_types
            .iter()
            .map(|t| operand_size(*t))
            .sum::<u32>();
        out.push(Instruction {
            offset: *offset,
            opcode: line.opcode,
            operands,
            length,
        });
    }
    Ok(out)
}

// The same text as lines that still know their offsets and labels, for a
// rewrite that moves jumps and tables with them.
pub fn parse_hasm_body(
    text: &str,
    format: &BytecodeFormat,
    string_lookup: &HashMap<String, u32>,
) -> Result<Body> {
    // Opcode name → opcode byte (first definition wins; names are unique per version).
    let mut name_to_op: HashMap<String, u8> = HashMap::new();
    for def in &format.definitions {
        if def.name != "<invalid>" {
            name_to_op.entry(def.name.clone()).or_insert(def.opcode);
        }
    }

    let mut body = Body::default();
    let mut labels: Vec<u32> = Vec::new();

    for line in text.lines() {
        let line = strip_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        // Skip function banners
        if line.starts_with("function ") || line.starts_with("; ") || line.starts_with("Function") {
            continue;
        }
        // Label-only line: L123:
        if let Some(mark) = line.strip_suffix(':').and_then(label_number) {
            labels.push(mark);
            continue;
        }

        let mut rest = line;
        let mut origin = None;
        // Optional hex offset prefix "0000  " or "0x0000 "
        if let Some(after) = strip_offset_prefix(rest, &name_to_op) {
            origin = rest.split_whitespace().next().and_then(|token| {
                let token = token.trim_start_matches("0x").trim_start_matches("0X");
                u32::from_str_radix(token, 16).ok()
            });
            rest = after;
        }

        let mut parts = split_mnemonic_operands(rest);
        if parts.is_empty() {
            continue;
        }
        let mnemonic = parts.remove(0);
        let op = *name_to_op
            .get(&mnemonic)
            .ok_or_else(|| Error::Write(format!("unknown mnemonic: {mnemonic}")))?;
        let def = &format.definitions[op as usize];
        if parts.len() != def.operand_types.len() {
            return Err(Error::Write(format!(
                "{mnemonic}: expected {} operands, got {} ({:?})",
                def.operand_types.len(),
                parts.len(),
                parts
            )));
        }
        let mut operands = Vec::with_capacity(parts.len());
        for (token, ty) in parts.iter().zip(&def.operand_types) {
            let slot = parse_operand_token(token, *ty, string_lookup).map_err(|e| {
                let message = match e {
                    Error::Write(message) => message,
                    other => other.to_string(),
                };
                let longer = longer_form(&mnemonic, &name_to_op)
                    .filter(|_| message.contains("takes") && !message.contains("register"))
                    .map(|name| format!(" ({name} takes more)"))
                    .unwrap_or_default();
                Error::Write(format!("{mnemonic}: {message}{longer}"))
            })?;
            operands.push(slot);
        }
        body.lines.push(Line {
            opcode: op,
            operands,
            origin,
            labels: std::mem::take(&mut labels),
        });
    }
    body.end_labels = labels;
    Ok(body)
}

fn label_number(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('L')?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

// The instruction with room for a larger operand, when there is one.
pub(crate) fn longer_form(name: &str, known: &HashMap<String, u8>) -> Option<String> {
    let mut forms = vec![format!("{name}Long"), format!("{name}LongIndex")];
    if let Some(short) = name.strip_suffix("Short") {
        forms.insert(0, short.to_string());
    }
    if name == "LoadConstUInt8" {
        forms.insert(0, "LoadConstInt".to_string());
    }
    forms.into_iter().find(|form| known.contains_key(form))
}

// Parse multi-function disasm text (best-effort). Functions start with
// `function N:` or `; fn#N`.
pub fn parse_hasm(text: &str) -> Result<HasmModule> {
    // Without format/string table we only split function text; full parse needs
    // parse_hasm_with_context.
    let mut functions = Vec::new();
    let mut current_id = 0u32;
    let mut current_name = None;
    let mut buf = String::new();

    let flush = |id: u32, name: &Option<String>, buf: &str, functions: &mut Vec<HasmFunction>| {
        if buf.trim().is_empty() {
            return;
        }
        functions.push(HasmFunction {
            id,
            name: name.clone(),
            instructions: Vec::new(), // filled by parse_hasm_with_context
            exception_handlers: Vec::new(),
        });
        // store raw text in name field temporarily? keep empty body
        let _ = buf;
    };

    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("function ") {
            if !buf.is_empty() {
                functions.push(HasmFunction {
                    id: current_id,
                    name: current_name.take(),
                    instructions: Vec::new(),
                    exception_handlers: Vec::new(),
                });
                buf.clear();
            }
            // function 3: or function foo (bar):
            if let Some(id_str) = rest.split(':').next() {
                if let Ok(id) = id_str.trim().parse::<u32>() {
                    current_id = id;
                }
            }
            continue;
        }
        if t.starts_with("; fn#") {
            if !buf.is_empty() {
                functions.push(HasmFunction {
                    id: current_id,
                    name: current_name.take(),
                    instructions: Vec::new(),
                    exception_handlers: Vec::new(),
                });
                buf.clear();
            }
            // ; fn#2 "gen" ...
            if let Some(num) = t.strip_prefix("; fn#") {
                let id_part = num.split_whitespace().next().unwrap_or("0");
                current_id = id_part.parse().unwrap_or(0);
                if let Some(q) = t.find('"') {
                    let rest = &t[q + 1..];
                    if let Some(end) = rest.find('"') {
                        current_name = Some(rest[..end].to_string());
                    }
                }
            }
            continue;
        }
        buf.push_str(line);
        buf.push('\n');
    }
    if !buf.is_empty() {
        functions.push(HasmFunction {
            id: current_id,
            name: current_name,
            instructions: Vec::new(),
            exception_handlers: Vec::new(),
        });
    }
    let _ = flush;
    Ok(HasmModule {
        version: None,
        functions,
    })
}

// Parse function body text with full context (format + host file for strings).
pub fn parse_hasm_with_context(
    text: &str,
    format: &BytecodeFormat,
    file: &BytecodeFile,
) -> Result<Vec<Instruction>> {
    parse_hasm_function(text, format, &string_ids(file))
}

pub(crate) fn string_ids(file: &BytecodeFile) -> HashMap<String, u32> {
    let mut lookup = HashMap::new();
    for (i, s) in file.strings.iter().enumerate() {
        lookup.entry(s.value.clone()).or_insert(i as u32);
    }
    lookup
}

fn strip_comment(line: &str) -> &str {
    // Only strip `//` comments outside of quotes.
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' && in_str {
            escaped = true;
        } else if c == '"' {
            in_str = !in_str;
        } else if !in_str && line[i..].starts_with("//") {
            return &line[..i];
        }
    }
    line
}

fn strip_offset_prefix<'a>(line: &'a str, known: &HashMap<String, u8>) -> Option<&'a str> {
    let t = line.trim_start();
    // An offset prefix is a token of its own: `0000  Mnemonic` or `0x0000 Mnemonic`.
    let (run, rest) = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(body) => {
            let end = body
                .find(|c: char| !c.is_ascii_hexdigit())
                .unwrap_or(body.len());
            (&body[..end], &body[end..])
        }
        None => {
            let end = t.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(t.len());
            (&t[..end], &t[end..])
        }
    };
    if run.is_empty() {
        return None;
    }
    // The run has to end the token. `A` through `F` are hex digits just as much as
    // `0` through `9`, so without this check a mnemonic that starts with one lost
    // its opening letters: `CreateEnvironment` was read as `reateEnvironment` and
    // `Call1` as `ll1`, which hit 83 of the 290 mnemonics.
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    // `Add`, `Add32` and `Dec` are spelled entirely with hex digits, so a line
    // opening with one of them is an instruction rather than an offset.
    if known.contains_key(run) {
        return None;
    }
    let rest = rest.trim_start();
    rest.chars()
        .next()
        .filter(|c| c.is_ascii_alphabetic())
        .map(|_| rest)
}

fn split_mnemonic_operands(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut chars = line.chars().peekable();
    // First token: mnemonic
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            break;
        }
        cur.push(c);
        chars.next();
    }
    if !cur.is_empty() {
        parts.push(cur);
        cur = String::new();
    }
    // Skip whitespace
    while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
        chars.next();
    }
    // Remaining: comma-separated operands
    let mut escaped = false;
    for c in chars {
        if in_str && (escaped || c == '\\') {
            escaped = !escaped;
            cur.push(c);
            continue;
        }
        if c == '"' {
            in_str = !in_str;
            cur.push(c);
            continue;
        }
        if c == ',' && !in_str {
            parts.push(cur.trim().to_string());
            cur.clear();
            continue;
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        parts.push(cur.trim().to_string());
    }
    parts
}

fn parse_operand_token(tok: &str, ty: OperandType, strings: &HashMap<String, u32>) -> Result<Slot> {
    let tok = tok.trim();
    let value = match ty {
        OperandType::Reg8 | OperandType::Reg32 => {
            let n = tok
                .strip_prefix('r')
                .or_else(|| tok.strip_prefix('R'))
                .ok_or_else(|| Error::Write(format!("expected register, got {tok}")))?;
            let v: u32 = n
                .parse()
                .map_err(|_| Error::Write(format!("bad register {tok}")))?;
            if matches!(ty, OperandType::Reg8) {
                OperandValue::U8(u8::try_from(v).map_err(|_| {
                    Error::Write(format!("that register takes r0 to r255, not {tok}"))
                })?)
            } else {
                OperandValue::U32(v)
            }
        }
        OperandType::Addr8 | OperandType::Addr32 => {
            let mark = label_number(tok)
                .ok_or_else(|| Error::Write(format!("bad address operand {tok}")))?;
            return Ok(Slot::Target(mark));
        }
        OperandType::UInt8S | OperandType::UInt16S | OperandType::UInt32S => {
            // String literal or numeric id
            if tok.starts_with('"') {
                let unquoted = unquote(tok)?;
                let id = strings.get(&unquoted).copied().ok_or_else(|| {
                    Error::Write(format!(
                        "string not in table: {}",
                        escape_js_string(&unquoted)
                    ))
                })?;
                unsigned(id.into(), ty).map_err(|_| {
                    Error::Write(format!(
                        "that operand takes strings 0 to {}, and {} is string {id}",
                        limit(ty),
                        escape_js_string(&unquoted)
                    ))
                })?
            } else {
                parse_uint(tok, ty)?
            }
        }
        OperandType::UInt8 | OperandType::UInt16 | OperandType::UInt32 => parse_uint(tok, ty)?,
        OperandType::Imm32 => OperandValue::I32(tok.parse().map_err(|_| {
            Error::Write(format!(
                "that operand takes a whole number from {} to {}, not {tok}",
                i32::MIN,
                i32::MAX
            ))
        })?),
        OperandType::Double => OperandValue::F64(
            tok.parse()
                .map_err(|_| Error::Write(format!("bad double {tok}")))?,
        ),
    };
    Ok(Slot::Value(value))
}

fn limit(ty: OperandType) -> u32 {
    match ty {
        OperandType::UInt8 | OperandType::UInt8S => u8::MAX.into(),
        OperandType::UInt16 | OperandType::UInt16S => u16::MAX.into(),
        _ => u32::MAX,
    }
}

fn unsigned(value: u64, ty: OperandType) -> Result<OperandValue> {
    if value > u64::from(limit(ty)) {
        return Err(Error::Write(format!(
            "that operand takes 0 to {}, not {value}",
            limit(ty)
        )));
    }
    Ok(match ty {
        OperandType::UInt8 | OperandType::UInt8S => OperandValue::U8(value as u8),
        OperandType::UInt16 | OperandType::UInt16S => OperandValue::U16(value as u16),
        _ => OperandValue::U32(value as u32),
    })
}

fn parse_uint(tok: &str, ty: OperandType) -> Result<OperandValue> {
    let value = match tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => tok.parse().ok(),
    }
    .ok_or_else(|| Error::Write(format!("that operand takes 0 to {}, not {tok}", limit(ty))))?;
    unsigned(value, ty)
}

// The inverse of `escape_js_string`, which writes the listing.
fn unquote(tok: &str) -> Result<String> {
    let t = tok.trim();
    if t.len() < 2 || !t.starts_with('"') || !t.ends_with('"') {
        return Err(Error::Write(format!("expected quoted string, got {tok}")));
    }
    let bad = || Error::Write(format!("bad escape in {t}"));
    let mut units: Vec<u16> = Vec::new();
    let mut chars = t[1..t.len() - 1].chars();
    let mut buffer = [0u16; 2];
    let mut push = |units: &mut Vec<u16>, c: char| {
        units.extend_from_slice(c.encode_utf16(&mut buffer));
    };
    while let Some(c) = chars.next() {
        if c != '\\' {
            push(&mut units, c);
            continue;
        }
        match chars.next() {
            Some('n') => push(&mut units, '\n'),
            Some('t') => push(&mut units, '\t'),
            Some('r') => push(&mut units, '\r'),
            Some('0') => push(&mut units, '\0'),
            Some('u') => {
                let mut rest = chars.clone();
                let digits: String = if rest.next() == Some('{') {
                    chars.next();
                    chars.by_ref().take_while(|c| *c != '}').collect()
                } else {
                    chars.by_ref().take(4).collect()
                };
                let code = u32::from_str_radix(&digits, 16).map_err(|_| bad())?;
                match u16::try_from(code) {
                    // A half of a surrogate pair is a code unit of its own.
                    Ok(unit) => units.push(unit),
                    Err(_) => push(&mut units, char::from_u32(code).ok_or_else(bad)?),
                }
            }
            Some(other) => push(&mut units, other),
            None => break,
        }
    }
    Ok(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod offset_prefix_tests {
    use super::strip_offset_prefix;
    use std::collections::HashMap;

    fn known() -> HashMap<String, u8> {
        ["Add", "Add32", "Dec", "Call1", "CreateEnvironment", "Ret"]
            .iter()
            .enumerate()
            .map(|(i, n)| ((*n).to_string(), i as u8))
            .collect()
    }

    #[test]
    fn a_mnemonic_starting_with_hex_letters_is_left_whole() {
        // `A` through `F` are hex digits just as much as `0` through `9`, so the
        // opening letters of these were consumed as if they were an offset.
        for line in [
            "CreateEnvironment    Reg8:1",
            "Call1 r1, r2",
            "BitAnd r0, r1, r2",
            "Catch r0",
            "DeclareGlobalVar \"x\"",
            "AddEmptyString r0, r1",
        ] {
            assert_eq!(
                strip_offset_prefix(line, &known()),
                None,
                "no offset should be stripped from {line:?}"
            );
        }
    }

    #[test]
    fn a_real_offset_prefix_is_still_stripped() {
        // The disassembler writes offsets as four zero padded hex digits, so a
        // large one legitimately starts with a letter.
        assert_eq!(
            strip_offset_prefix("0000  Ret r0", &known()),
            Some("Ret r0")
        );
        assert_eq!(
            strip_offset_prefix("01a4  Ret r0", &known()),
            Some("Ret r0")
        );
        assert_eq!(
            strip_offset_prefix("abcd  Ret r0", &known()),
            Some("Ret r0")
        );
        assert_eq!(strip_offset_prefix("0x1f Ret r0", &known()), Some("Ret r0"));
    }

    #[test]
    fn a_mnemonic_spelled_entirely_in_hex_digits_is_not_an_offset() {
        // These three are the only mnemonics made up solely of hex digits, so the
        // whitespace rule alone would read them as an offset.
        assert_eq!(strip_offset_prefix("Add r0, r1, r2", &known()), None);
        assert_eq!(strip_offset_prefix("Add32 r0, r1, r2", &known()), None);
        assert_eq!(strip_offset_prefix("Dec r0, r1", &known()), None);
    }

    #[test]
    fn lines_without_an_offset_or_a_mnemonic_are_untouched() {
        assert_eq!(strip_offset_prefix("0000", &known()), None);
        assert_eq!(strip_offset_prefix("", &known()), None);
        assert_eq!(strip_offset_prefix("0000  ", &known()), None);
    }
}

#[cfg(test)]
mod hand_written_hasm_tests {
    use super::parse_hasm_function;
    use crate::opcode::BytecodeFormat;
    use std::collections::HashMap;

    fn parse(text: &str) -> Vec<String> {
        let format = BytecodeFormat::for_version(98).expect("v98 table");
        let lookup = HashMap::new();
        let insns = parse_hasm_function(text, &format, &lookup).expect("parses");
        insns
            .iter()
            .map(|i| {
                format
                    .definitions
                    .get(i.opcode as usize)
                    .map(|d| d.name.clone())
                    .unwrap_or_default()
            })
            .collect()
    }

    #[test]
    fn a_file_without_offsets_keeps_whole_mnemonics() {
        // What the reporter wrote by hand. Before the fix the leading hex digit
        // letters were eaten as an offset, so `Call2` reached the opcode lookup as
        // `ll2` and the whole file was rejected.
        let text = "\
LoadParam r2, 1
Call2 r1, r1, r3, r2
Dec r0, r1
Ret r2
";
        assert_eq!(parse(text), vec!["LoadParam", "Call2", "Dec", "Ret"]);
    }

    #[test]
    fn the_same_file_with_offsets_parses_identically() {
        let text = "\
0000  LoadParam r2, 1
0003  Call2 r1, r1, r3, r2
0008  Dec r0, r1
000b  Ret r2
";
        assert_eq!(parse(text), vec!["LoadParam", "Call2", "Dec", "Ret"]);
    }

    #[test]
    fn mnemonics_spelled_entirely_in_hex_digits_survive() {
        // `Add` and `Dec` are made only of hex digits, so a rule based on the
        // trailing whitespace alone would read them as an offset.
        let text = "\
Add r0, r1, r2
Dec r0, r1
Ret r0
";
        assert_eq!(parse(text), vec!["Add", "Dec", "Ret"]);
    }
}

#[cfg(test)]
mod quoting_tests {
    use super::{split_mnemonic_operands, strip_comment, unquote};
    use crate::util::escape_js_string;

    #[test]
    fn every_listed_string_reads_back() {
        for text in [
            "plain",
            "",
            "a \"quoted\" word, and a comma",
            "back\\slash",
            "ends in a backslash\\",
            "// not a comment",
            "line\nbreak\ttab\rreturn",
            "nul\0and bell\u{7}",
            "kesäkuu ✓ 漢字",
            "emoji \u{1F600}",
        ] {
            let listed = escape_js_string(text);
            assert_eq!(unquote(&listed).unwrap(), text, "{listed}");
            let line = format!("LoadConstString r1, {listed}");
            assert_eq!(strip_comment(&line), line);
            assert_eq!(
                split_mnemonic_operands(&line),
                vec!["LoadConstString".to_string(), "r1".to_string(), listed]
            );
        }
    }

    #[test]
    fn a_comment_after_a_string_is_still_removed() {
        assert_eq!(strip_comment(r#"Ret "a\\" // why"#), r#"Ret "a\\" "#);
    }
}
