// Rewriting a function must change that function and nothing else: what jumps,
// switch cases and `try` blocks lead to moves with the code, a function that
// shares its bytes gets its own copy, and a header that can no longer hold its
// values is stored in large form. The source of each fixture sits next to it as
// `patch.source.js`.
//
// These check the rewritten file with this crate's own parser. Running the
// results on a Hermes VM is not part of the tests.

use std::path::Path;

use hbc_decomp::{assemble_function_hasm, emit_hasm_function, BytecodeFile, BytecodeFormat};

const VERSIONS: [u32; 2] = [96, 99];

struct Bundle {
    file: BytecodeFile,
    format: BytecodeFormat,
}

impl Bundle {
    fn parse(bytes: &[u8]) -> Self {
        let file = BytecodeFile::parse_auto(bytes).expect("parse");
        let format = BytecodeFormat::for_version(file.header.version).expect("format");
        Self { file, format }
    }

    fn open(version: u32) -> Self {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(format!("patch_v{version}.hbc"));
        Self::parse(&std::fs::read(path).expect("fixture"))
    }

    fn id(&self, name: &str) -> u32 {
        self.file
            .function_headers
            .iter()
            .position(|h| {
                self.file
                    .strings
                    .get(h.function_name() as usize)
                    .is_some_and(|s| s.value == name)
            })
            .unwrap_or_else(|| panic!("no function {name}")) as u32
    }

    fn listing(&self, name: &str) -> String {
        emit_hasm_function(&self.file, &self.format, self.id(name)).expect("listing")
    }

    /// Rewrite `name` and read the whole file again.
    fn patch(&mut self, name: &str, hasm: &str) -> Self {
        let id = self.id(name);
        assemble_function_hasm(&mut self.file, &self.format, id, hasm).expect("assemble");
        Self::parse(self.file.raw_bytes.as_ref().expect("patched bytes"))
    }

    fn instructions(&self, name: &str) -> Vec<(u32, String)> {
        self.file
            .decode_function_instructions(&self.format, self.id(name))
            .expect("decode")
            .iter()
            .map(|i| {
                (
                    i.offset,
                    self.format.definitions[i.opcode as usize].name.clone(),
                )
            })
            .collect()
    }

    /// The `try` table of `name`, as the instructions its offsets name.
    fn handlers(&self, name: &str) -> Vec<(String, String)> {
        let instructions = self.instructions(name);
        let at = |offset: u32| {
            instructions
                .iter()
                .find(|(o, _)| *o == offset)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| panic!("no instruction at {offset} in {name}"))
        };
        self.file
            .exception_handlers
            .get(&self.id(name))
            .map(|handlers| {
                handlers
                    .iter()
                    .map(|h| (at(h.start), at(h.target)))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The instruction under each label that another line names, in order.
fn destinations(hasm: &str) -> Vec<String> {
    let lines: Vec<&str> = hasm.lines().collect();
    hasm.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| {
            word.starts_with('L') && word.len() > 1 && word[1..].bytes().all(|c| c.is_ascii_digit())
        })
        .map(|label| {
            let at = lines
                .iter()
                .position(|line| *line == format!("{label}:"))
                .unwrap_or_else(|| panic!("no {label} in\n{hasm}"));
            let next = lines[at + 1..].iter().find(|line| !line.ends_with(':'));
            let text = next
                .expect("an instruction")
                .split_once("  ")
                .expect("offset")
                .1;
            text.split([' ', ',']).next().unwrap_or("").to_string()
        })
        .collect()
}

#[test]
fn a_large_function_keeps_its_try_blocks() {
    for version in VERSIONS {
        let bundle = Bundle::open(version);
        let handlers = bundle.handlers("wide");
        assert!(!handlers.is_empty(), "v{version}");
        assert!(
            handlers.iter().all(|(_, target)| target == "Catch"),
            "v{version}: {handlers:?}"
        );
    }
}

#[test]
fn one_of_two_identical_functions_changes_alone() {
    for version in VERSIONS {
        let mut bundle = Bundle::open(version);
        let other = bundle.listing("isAdmin");
        let edited = bundle.listing("isMember").replace("100", "1");
        let after = bundle.patch("isMember", &edited);
        assert_eq!(after.listing("isMember"), edited, "v{version}");
        assert_eq!(after.listing("isAdmin"), other, "v{version}");
    }
}

#[test]
fn added_lines_move_jumps_switch_cases_and_try_blocks() {
    for version in VERSIONS {
        for name in ["guard", "color", "wide"] {
            let mut bundle = Bundle::open(version);
            let before = bundle.listing(name);
            let handlers = bundle.handlers(name);
            let others: Vec<String> = ["isMember", "isAdmin", "guard", "color", "wide"]
                .iter()
                .filter(|other| **other != name)
                .map(|other| {
                    format!(
                        "{:?}{:?}",
                        bundle.instructions(other),
                        bundle.handlers(other)
                    )
                })
                .collect();
            let after = bundle.patch(name, &format!("Mov r0, r0\n{before}"));
            assert_eq!(
                after.instructions(name).len(),
                bundle.instructions(name).len()
            );
            assert_eq!(destinations(&after.listing(name)), destinations(&before));
            assert_eq!(after.handlers(name), handlers, "v{version} {name}");
            let unchanged: Vec<String> = ["isMember", "isAdmin", "guard", "color", "wide"]
                .iter()
                .filter(|other| **other != name)
                .map(|other| format!("{:?}{:?}", after.instructions(other), after.handlers(other)))
                .collect();
            assert_eq!(unchanged, others, "v{version} {name}");
        }
    }
}

#[test]
fn a_function_that_outgrows_its_small_header_keeps_its_try_table() {
    for version in VERSIONS {
        let mut bundle = Bundle::open(version);
        let handlers = bundle.handlers("guard");
        let color = bundle.listing("color");
        // Past the 15 bits of the old small header, and the 14 of the new one.
        let longer = "Mov r0, r0\n".repeat(12_000) + &bundle.listing("guard");
        let after = bundle.patch("guard", &longer);
        assert_eq!(after.handlers("guard"), handlers, "v{version}");
        assert!(after.instructions("guard").len() > 12_000);
        assert_eq!(after.listing("color"), color, "v{version}");
    }
}

#[test]
fn a_number_that_does_not_fit_is_refused() {
    for version in VERSIONS {
        let mut bundle = Bundle::open(version);
        let id = bundle.id("isMember");
        let edited = bundle.listing("isMember").replace("100", "300");
        let error = assemble_function_hasm(&mut bundle.file, &bundle.format, id, &edited)
            .expect_err("300 does not fit a byte")
            .to_string();
        assert!(error.contains("takes 0 to 255, not 300"), "{error}");
    }
}

#[test]
fn a_reference_to_nothing_is_refused() {
    for version in VERSIONS {
        let mut bundle = Bundle::open(version);
        let id = bundle.id("isMember");
        let listing = bundle.listing("isMember");
        for (line, expected) in [
            ("CallBuiltin r0, 250, 1", "there is no builtin 250"),
            ("GetBuiltinClosure r0, 250", "there is no builtin 250"),
            ("LoadConstBigInt r0, 500", "there is no BigInt 500"),
            (
                "CreateRegExp r0, 0, 0, 500",
                "there is no regular expression 500",
            ),
            (
                "NewArrayWithBuffer r0, 4, 4, 60000",
                "array buffer does not hold 4 values at offset 60000",
            ),
        ] {
            let edited = format!("{line}\n{listing}");
            let error = assemble_function_hasm(&mut bundle.file, &bundle.format, id, &edited)
                .expect_err(line)
                .to_string();
            assert!(error.contains(expected), "v{version} {line}: {error}");
        }
    }
}
