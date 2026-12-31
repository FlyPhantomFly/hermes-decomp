// The decompiler must keep every path and the order of reads and stores in
// small programs compiled with the released v96, v98 and v99 compilers and a
// v100 development build (static_h 64d47e223980). The source of each fixture
// sits next to it as `paths.source.js`; the expected output is
// `paths.expected.txt`.
//
// These run on the whole-bundle output, like `hbc99.rs` and `hbc100.rs`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const VERSIONS: [u32; 4] = [96, 98, 99, 100];

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn temp_path(tag: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("hermes-paths-{}-{n}-{tag}", std::process::id()))
}

fn decompile_file(hbc: &Path, tag: &str) -> String {
    let out = temp_path(tag);
    let status = Command::new(env!("CARGO_BIN_EXE_hermes-decomp"))
        .arg("decompile")
        .arg(hbc)
        .args(["--no-cache", "-o"])
        .arg(&out)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run hermes-decomp");
    assert!(status.success(), "decompile {} failed", hbc.display());
    let js = std::fs::read_to_string(&out).expect("decompiled output");
    let _ = std::fs::remove_file(&out);
    js
}

fn decompile(version: u32) -> String {
    let name = format!("paths_v{version}.hbc");
    decompile_file(&fixture(&name), &name)
}

// The decompiled bundle nests each function at two spaces and closes it with
// `  };`. Pull out one function so the assertions see the same text a
// single-function decompile would show.
fn function<'a>(text: &'a str, name: &str) -> &'a str {
    let marker = format!("function {name}(");
    let start = text
        .find(&marker)
        .unwrap_or_else(|| panic!("no function {name} in\n{text}"));
    let rest = &text[start..];
    let end = rest.find("\n  };").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn undefined_in_a_literal_does_not_shift_the_values_after_it() {
    for version in VERSIONS {
        let text = decompile(version);
        let text = function(&text, "literals");
        for part in ["a: 1", "b: undefined", "c: \"x\"", "d: null", "e: true"] {
            assert!(text.contains(part), "v{version}: no `{part}` in\n{text}");
        }
    }
}

#[test]
fn the_code_after_a_try_also_follows_the_catch() {
    for version in VERSIONS {
        let text = decompile(version);
        let text = function(&text, "sharedTail");
        let catch = text.find("catch").unwrap_or_else(|| panic!("{text}"));
        assert!(text[catch..].contains("\"end\""), "v{version}:\n{text}");
        assert!(text[catch..].contains(".join()"), "v{version}:\n{text}");
    }
}

#[test]
fn a_switch_case_does_not_run_into_the_code_of_another() {
    for version in VERSIONS {
        let text = decompile(version);
        let text = function(&text, "fallthrough");
        // "two" belongs to the cases 1 and 2. Written once after all of the
        // others, it overwrote "three" and "many".
        let last = text.rfind("two").unwrap_or_else(|| panic!("{text}"));
        let others = text.find("many").unwrap_or_else(|| panic!("{text}"));
        let own_branch = text[others.min(last)..others.max(last)].contains("else");
        assert!(last < others || own_branch, "v{version}:\n{text}");
    }
}

#[test]
fn a_value_read_before_a_store_is_not_read_after_it() {
    for version in VERSIONS {
        let text = decompile(version);
        let text = function(&text, "readBeforeStore");
        let store = text
            .find(".n = \"new\"")
            .unwrap_or_else(|| panic!("{text}"));
        assert!(text[..store].contains("= arg0.n"), "v{version}:\n{text}");
    }
}

#[test]
fn a_string_built_in_a_loop_keeps_what_it_has() {
    for version in VERSIONS {
        let text = decompile(version);
        let text = function(&text, "buildInLoop");
        assert!(text.contains("str + arg0["), "v{version}:\n{text}");
    }
}

// The decompiled program prints what its source prints. Skipped without node.
#[test]
fn the_decompiled_fixture_runs_like_its_source() {
    let node_ok = Command::new("node")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !node_ok {
        eprintln!("skipped: node not found");
        return;
    }
    let expected = std::fs::read_to_string(fixture("paths.expected.txt")).expect("expected output");
    for version in VERSIONS {
        let program = format!(
            "globalThis.print=(...a)=>console.log(a.join(' '));\n{}\nglobal(globalThis);\n",
            decompile(version)
        );
        let out = Command::new("node")
            .arg("-e")
            .arg(program)
            .output()
            .expect("run node");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            expected.trim(),
            "v{version}"
        );
    }
}

#[test]
fn a_patched_bundle_of_each_compiler_opens_again_unchanged_elsewhere() {
    for version in VERSIONS {
        let name = format!("paths_v{version}.hbc");
        let before = decompile(version);
        let patched = temp_path(&format!("patched_v{version}.hbc"));
        let status = Command::new(env!("CARGO_BIN_EXE_hermes-decomp"))
            .arg("patch-string")
            .arg(fixture(&name))
            .args(["--old", "zero", "--new", "a much longer string", "-o"])
            .arg(&patched)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run hermes-decomp patch-string");
        assert!(status.success(), "patch-string failed for {name}");
        let after = decompile_file(&patched, &format!("patched_v{version}.js"));
        let _ = std::fs::remove_file(&patched);
        assert_eq!(
            after,
            before.replace("\"zero\"", "\"a much longer string\""),
            "v{version}: unrelated output changed after the string patch"
        );
    }
}
