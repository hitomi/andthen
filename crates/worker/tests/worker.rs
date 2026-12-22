use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn worker(lang: &str, job: Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_andthen-worker"))
        .arg("--andthen-script-worker")
        .env("LANG", lang)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&job).unwrap())
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "worker exited with {}",
        result.status
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn script(code: &str, text: &str) -> Value {
    worker(
        "zh_Hans.UTF-8",
        json!({"code": code, "text": text, "arguments": {}}),
    )
}

#[test]
fn typed_arguments_preserve_function_scope_and_value_types() {
    assert_eq!(
        script("let params = input; return params + arguments.length", "x")["text"],
        "x1"
    );
    let prefix = "';throw Error(1);//\n{{text}} 🌊";
    let reply = worker(
        "en_US.UTF-8",
        json!({
            "code":"return params.prefix + (params.trim === true ? input.trim() : input)",
            "text":"  世界  ",
            "arguments":{"prefix":prefix,"trim":true}
        }),
    );
    assert_eq!(reply["text"], format!("{prefix}世界"));
}

#[test]
fn synchronous_text_only_and_no_host_bindings() {
    let source = "return [typeof fetch,typeof ObjC,typeof process,typeof require,typeof window,typeof XMLHttpRequest,typeof std,typeof os].join(',')";
    assert_eq!(script(source, "")["text"], ["undefined"; 8].join(","));
    for code in [
        "return 123",
        "return Promise.resolve(input)",
        "return new String(input)",
    ] {
        assert!(
            script(code, "")["error"]
                .as_str()
                .unwrap()
                .contains("return")
        );
    }
    assert!(
        script("return '\\ud800'", "")["error"]
            .as_str()
            .unwrap()
            .contains("Unicode")
    );
    let err = script("throw 'a' + '\\u0301'.repeat(100000)", "");
    let msg = err["error"].as_str().unwrap();
    assert!(msg.ends_with('…') && msg.len() < 3000);
}

#[test]
fn original_helpers_preserve_unicode_json_and_errors() {
    let input = "\u{feff}世界\r\n🧑🏽‍🎨\0e\u{301}\t\u{2028}尾";
    assert_eq!(
        script("return base64.decode(base64.encode(input))", input)["text"],
        input
    );
    let raw = r#"{"n":9007199254740993,"n":1e400,"array":[-0,{},true,"A B","\"","\u1234"]}"#;
    assert_eq!(
        script("return json.compact(json.format(input))", raw)["text"],
        raw
    );
    let invalid = worker(
        "en_US.UTF-8",
        json!({"code":"return json.format(input)","text":"{"}),
    );
    assert_eq!(invalid["error"], "Script error · Error: Invalid JSON.");
    assert!(
        script("return base64.decode(input)", "/w==")["error"]
            .as_str()
            .unwrap()
            .contains("UTF-8")
    );
}

#[test]
fn paired_base64_limit_and_utf8_output_limit() {
    let raw = "汉".repeat(1024 * 1024);
    let encoded = script("return base64.encode(input)", &raw);
    let b64 = encoded["text"].as_str().unwrap();
    assert_eq!(b64.len(), 4 * 1024 * 1024);
    assert!(script("return base64.decode(input)", b64)["text"] == raw);
    assert!(
        script("return '汉'.repeat(1500000)", "")["error"]
            .as_str()
            .unwrap()
            .contains("4 MiB")
    );
}
