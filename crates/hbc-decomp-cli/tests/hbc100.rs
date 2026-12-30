// HBC 100 regressions, against tracked bytecode built by the compiler of Hermes
// `static_h` at 64d47e223980 (npm `@qalqi/headless-hermes-linux-x64@0.4.2`).
// No released compiler emits HBC 100 yet. The source of the fixture sits next
// to it as `<name>.source.js`.
//
// `hbc100_ops_v100.hbc` covers `JmpTypeOfIs` for `== null` and async functions,
// which create their generator object themselves and pass it to `spawnAsync`.

use std::path::Path;
use std::process::{Command, Stdio};

// Tests run in parallel, so each call writes its own output file.
fn decompile(name: &str) -> String {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!(
        "hermes-hbc100-{}-{n}-{name}.js",
        std::process::id()
    ));
    let status = Command::new(env!("CARGO_BIN_EXE_hermes-decomp"))
        .arg("decompile")
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(name),
        )
        .args(["--no-cache", "-o"])
        .arg(&tmp)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run hermes-decomp");
    assert!(status.success(), "decompile {name} failed");
    let js = std::fs::read_to_string(&tmp).expect("decompiled output");
    let _ = std::fs::remove_file(&tmp);
    js
}

#[test]
fn v100_null_checks_and_async_functions_decode() {
    let js = decompile("hbc100_ops_v100.hbc");
    for needle in [
        "arg0 == null",
        "arg0 != null",
        "async function twice(",
        "async function grow(",
        "await ",
    ] {
        assert!(js.contains(needle), "missing `{needle}` in:\n{js}");
    }
    assert!(!js.contains("spawnAsync"), "wrapper left in:\n{js}");
}

// The decompiled program prints what the source prints. Skipped without node.
#[test]
fn v100_ops_fixture_runs_like_its_source() {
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
    let shim = "globalThis.print=(...a)=>console.log(a.join(' '));\n";
    let program = format!(
        "{shim}{}\nglobal(globalThis);\n",
        decompile("hbc100_ops_v100.hbc")
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(program)
        .output()
        .expect("run node");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "nullish+noy nullish+noy set+noy set set+noy\ngrow 7\ntwice 21"
    );
}
