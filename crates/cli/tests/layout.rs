//! Exercise the installed command's stdout, files and failure modes offline.

use serde_json::{json, Value};
use std::{
    env, fs,
    path::Path,
    process::{Command, Output},
};

fn run_in(dir: &Path) -> impl Fn(&[&str]) -> Output + '_ {
    move |args| {
        Command::new(env!("CARGO_BIN_EXE_heimdall"))
            .env("HOME", dir)
            .current_dir(dir)
            .arg("layout")
            .args(args)
            .output()
            .unwrap()
    }
}

#[test]
fn layout_output_and_errors() {
    let dir = env::temp_dir().join(format!("heimdall-layout-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = run_in(&dir);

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
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fields_view_is_opt_in_and_keeps_auxiliary_storage_visible() {
    let dir = env::temp_dir().join(format!("heimdall-layout-fields-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run = run_in(&dir);
    let key = "360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc";
    // Read slot 0, the ERC-1967 implementation and an unresolved key.
    let code = format!("0x5f547f{key}5450335400");
    let default = run(&[&code, "--json"]);
    let observed = run(&[&code, "--view", "observed", "--json"]);
    assert!(default.status.success() && observed.status.success());
    assert_eq!(default.stdout, observed.stdout);
    let raw: Value = serde_json::from_slice(&default.stdout).unwrap();
    assert_eq!(raw.as_object().unwrap().len(), 3);
    assert_eq!(raw["variables"].as_array().unwrap().len(), 2);
    let fields = run(&[&code, "--view", "fields", "--json", "-vvvv"]);
    assert!(fields.status.success(), "{}", String::from_utf8_lossy(&fields.stderr));
    let expected = json!({
        "variables": [raw["variables"][0]],
        "auxiliary": [raw["variables"][1]],
        "slot_roles": [{
            "slot": format!("0x{key}"), "offset": 0, "width": 32,
            "role": "erc1967.implementation", "evidence": "known_proxy_word",
            "likely_auxiliary": true
        }],
        "unresolved": [38], "truncated": false
    });
    assert_eq!(serde_json::from_slice::<Value>(&fields.stdout).unwrap(), expected);

    let file = run(&[&code, "--view", "fields", "--json", "-o", "out"]);
    assert!(file.status.success());
    let contents = fs::read(dir.join("out/layout.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&contents).unwrap(), expected);

    let text = run(&[&format!("0x7f{key}5400"), "--view", "fields"]);
    assert!(text.status.success());
    let table = String::from_utf8(text.stdout).unwrap();
    assert!(table.contains("Likely auxiliary storage"));
    assert!(table.contains(key) && table.contains("erc1967.implementation"));
    assert!(!table.contains("No persistent storage fields resolved"));

    let invalid = run(&[&code, "--view", "unknown"]);
    assert!(!invalid.status.success());
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("--view"));
    fs::remove_dir_all(&dir).unwrap();
}
