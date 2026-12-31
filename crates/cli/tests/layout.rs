//! Exercise the installed command's stdout, files and failure modes offline.

use serde_json::Value;
use std::{env, fs, process::Command};

#[test]
fn layout_output_and_errors() {
    let dir = env::temp_dir().join(format!("heimdall-layout-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_heimdall"))
            .env("HOME", &dir)
            .current_dir(&dir)
            .arg("layout")
            .args(args)
            .output()
            .unwrap()
    };

    let code = "0x60085460a01c61ffff1600";
    let json = run(&[code, "--json", "-vvvv"]);
    assert!(json.status.success(), "{}", String::from_utf8_lossy(&json.stderr));
    let result: Value = serde_json::from_slice(&json.stdout).unwrap();
    let field = &result["variables"][0];
    assert_eq!(field["slot"], format!("0x{:064x}", 8));
    assert_eq!(field["offset"], 20);
    assert_eq!(field["width"], 2);
    assert_eq!(field["kind"], "scalar");
    assert_eq!(field["reads"][0], 2);
    assert_eq!(result["truncated"], false);

    fs::write(dir.join("runtime.hex"), format!("{code}\n")).unwrap();
    let text = run(&["runtime.hex"]);
    assert!(text.status.success());
    let output = String::from_utf8(text.stdout).unwrap();
    let row: Vec<_> = output.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(row, ["0x8", "20", "2", "scalar", "read", "?"]);

    let file = run(&["runtime.hex", "--json", "-o", "out", "-n", "token"]);
    assert!(file.status.success());
    let contents = fs::read(dir.join("out/token-layout.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&contents).unwrap(), result);

    let local = run(&[&format!("{code}{}", "00".repeat(21)), "-o", "output"]);
    assert!(local.status.success());
    assert_eq!(fs::read_to_string(dir.join("output/local/layout.txt")).unwrap(), output);

    let bad = run(&["0xabc", "--json"]);
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("invalid target"));
    fs::remove_dir_all(dir).unwrap();
}
