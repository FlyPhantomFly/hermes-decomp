// Replace whole function bodies from decoded instructions. The rewrite itself,
// with everything that points into a body, is in `body`.

use crate::error::Result;
use crate::file::{BytecodeFile, Instruction};
use crate::opcode::BytecodeFormat;

use super::body::{rewrite_function, Body, Line, Slot};
use super::PatchOptions;

// Replace the instruction stream of `function_id`. The jump distances are taken
// as given. Where the instructions no longer lie as before, a function with a
// `switch` or `try` needs the marks of HASM text to move its tables: use
// `assemble_function_hasm` for those.
pub fn patch_function_body(
    file: &mut BytecodeFile,
    format: &BytecodeFormat,
    function_id: u32,
    new_body: &[Instruction],
    _options: &PatchOptions,
) -> Result<Vec<u8>> {
    let lines = new_body
        .iter()
        .map(|insn| Line {
            opcode: insn.opcode,
            operands: insn.operands.iter().map(|o| Slot::Value(o.value)).collect(),
            origin: None,
            labels: Vec::new(),
        })
        .collect();
    let body = Body {
        lines,
        end_labels: Vec::new(),
    };
    rewrite_function(file, format, function_id, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write::footer::verify_footer;

    #[test]
    fn patch_function_same_size_roundtrip() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/react-native/v96/expressions/generator/bytecode.hbc"
        );
        if !crate::write::corpus_fixture_present(path) {
            return;
        }
        let bytes = std::fs::read(path).unwrap();
        let mut file = BytecodeFile::parse_auto(&bytes).unwrap();
        let format = BytecodeFormat::for_version(file.header.version).unwrap();
        let body = file.decode_function_instructions(&format, 0).unwrap();
        let out =
            patch_function_body(&mut file, &format, 0, &body, &PatchOptions::default()).unwrap();
        assert!(verify_footer(&out));
        let re = BytecodeFile::parse_auto(&out).unwrap();
        let body2 = re.decode_function_instructions(&format, 0).unwrap();
        assert_eq!(body.len(), body2.len());
    }
}
