use andthen_core::completion::{Decoder, Status::*};

const DELTA: &str = r#"data: {"choices":[{"delta":{"content":"文🌊"}}]}"#;
const STOP: &str = r#"data: {"choices":[{"finish_reason":"stop"}]}"#;

#[test]
fn frames_only_visible_delta_with_or_without_blank_separators() {
    let mut parser = Decoder::default();
    for line in [
        "\u{feff}: keep alive",
        "event: message",
        "id: 2",
        "retry: 200",
        r#"data: {"choices":[{"delta":{"reasoning_content":"hidden"}}]}"#,
        r#"data: {"choices":["#,
        r#"data: {"delta":{"content":"\"{{}\u0000"}}"#,
    ] {
        let step = parser.push(Some(line));
        assert_eq!((step.fragment, step.status), ("", More));
    }
    assert_eq!(parser.push(Some("data: ]}")).fragment, "\"{{}\0");
    assert_eq!(parser.push(Some(DELTA)).fragment, "文🌊");
    assert_eq!(parser.push(Some(STOP)).status, More);
    assert_eq!(
        parser
            .push(Some(r#"data: {"choices":[],"error":null}"#))
            .status,
        More
    );
    assert_eq!(parser.push(Some("data: [DONE]")).status, Done);
}

#[test]
fn only_safe_status_survives_a_provider_error_even_after_stop() {
    for (line, expected) in [
        (
            r#"data: {"error":{"message":"private","status":"503","code":401}}"#,
            Http(503),
        ),
        (
            r#"data: {"choices":[{"error":{"type":"invalid_api_key"},"delta":{"content":"private"}}]}"#,
            Http(401),
        ),
        (
            r#"data: {"error":{"code":"rate_limit_exceeded"}}"#,
            Http(429),
        ),
        (
            r#"data: {"error":{"type":"context_length_exceeded"}}"#,
            Http(400),
        ),
        (r#"data: {"error":"private"}"#, Service),
        ("event: error", EventError),
        (DELTA, Malformed),
    ] {
        let mut parser = Decoder::default();
        parser.push(Some(DELTA));
        parser.push(Some(STOP));
        let step = parser.push(Some(line));
        assert_eq!(step.fragment, "");
        assert_eq!(step.status, expected);
    }
}

#[test]
fn eof_distinguishes_plain_json_truncation_and_stream_interruption() {
    let mut parser = Decoder::default();
    for part in [
        r#"{"choices":["#,
        r#"{"message":{"content":"部分"},"finish_reason":"length"}]}"#,
    ] {
        assert_eq!(parser.push(Some(part)).status, More);
    }
    let step = parser.push(None);
    assert_eq!((step.fragment, step.status), ("部分", Incomplete));
    for (lines, expected) in [
        (vec![DELTA], Interrupted),
        (vec![STOP], Empty),
        (vec![DELTA, STOP], Done),
        (
            vec![r#"{"choices":[{"delta":{"content":"ignored"}}]}"#],
            Empty,
        ),
    ] {
        let mut parser = Decoder::default();
        for line in lines {
            assert_eq!(parser.push(Some(line)).status, More);
        }
        assert_eq!(parser.push(None).status, expected);
    }
}

#[test]
fn mixing_or_interrupting_frames_fails_closed() {
    for pair in [
        ["data: {", ""],
        ["data: {", "data: [DONE]"],
        ["{}", DELTA],
        [DELTA, "{}"],
    ] {
        let mut parser = Decoder::default();
        assert_eq!(parser.push(Some(pair[0])).status, More);
        assert_eq!(parser.push(Some(pair[1])).status, Malformed);
    }
}
