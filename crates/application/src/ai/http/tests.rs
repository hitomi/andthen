use super::*;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
};
use tokio::runtime::Builder;

fn wait<T>(task: impl Future<Output = T>) -> T {
    Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(task)
}

fn mock(
    key: &'static str,
    idle: Duration,
    reply: impl FnOnce(&mut TcpStream) + Send + 'static,
) -> (u16, Vec<(u16, String)>) {
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let url = format!(
        "http://{}/v1/chat/completions",
        socket.local_addr().unwrap()
    );
    socket.set_nonblocking(true).unwrap();
    let worker = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut client = loop {
            match socket.accept() {
                Ok((client, _)) => break client,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(2));
                }
                Err(_) => panic!("loopback accept failed"),
            }
        };
        // Darwin can inherit O_NONBLOCK from the polling listener. The mock
        // reads synchronously and relies on SO_RCVTIMEO for its deadline.
        client.set_nonblocking(false).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut bytes = Vec::new();
        let mut data = [0_u8; 1024];
        while !bytes.ends_with(b"\r\n\r\n{}") {
            let n = client.read(&mut data).unwrap();
            assert_ne!(n, 0);
            bytes.extend_from_slice(&data[..n]);
        }
        let incoming = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
        assert!(incoming.starts_with("post /v1/chat/completions http/1.1\r\n"));
        assert!(incoming.contains("content-type: application/json\r\n"));
        assert!(incoming.contains("accept: text/event-stream, application/json\r\n"));
        assert!(!incoming.contains("cookie:"));
        if key.is_empty() {
            assert!(!incoming.contains("authorization:"));
        } else {
            assert!(incoming.contains("authorization: bearer fixture\r\n"));
        }
        reply(&mut client);
    });
    let (tx, rx) = async_channel::unbounded();
    let result = wait(attempt(url, key.into(), b"{}".to_vec(), tx, idle));
    worker.join().unwrap();
    (result, std::iter::from_fn(|| rx.try_recv().ok()).collect())
}

fn exchange(body: &'static str) -> (u16, Vec<(u16, String)>) {
    mock("", Duration::from_secs(3), move |client| {
        write!(
            client,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    })
}

#[test]
fn strict_authority_and_key_are_checked_before_io() {
    for bad in [
        "http://example.invalid/v1",
        "http://127.1/",
        "http://2130706433/",
        "http://127.0.0.2/",
        "http://localhost:0/v1",
        "http://localhost:/v1",
        "https://@localhost/v1",
        "https://key@localhost/",
        "https://localhost/?k",
        "https://localhost/#x",
        "https://localhost\\@example.invalid",
        "https:///localhost",
    ] {
        assert!(destination(bad).is_none());
    }
    assert!(destination("https://example.invalid/v1/chat/completions").is_some());
    assert!(destination("http://[::1]:8080/v1").is_some());
    let (tx, _rx) = async_channel::unbounded();
    assert_eq!(
        wait(run(
            "ftp://localhost".into(),
            String::new(),
            vec![],
            tx.clone()
        )),
        INVALID_URL
    );
    assert_eq!(
        wait(run(
            "http://localhost".into(),
            "key\r\nother".into(),
            vec![],
            tx
        )),
        INVALID_KEY
    );
}

#[test]
fn plain_json_and_sse_share_terminal_semantics() {
    assert_eq!(
        exchange("{\n\"choices\":[{\"message\":{\"content\":\"你好\"}}]\n}"),
        (1, vec![(0, "你好".into())])
    );
    assert_eq!(
        exchange("data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\r\ndata: [DONE]"),
        (1, vec![(0, "ok".into())])
    );
    assert_eq!(
        exchange("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n"),
        (7, vec![(0, "partial".into())])
    );
    assert_eq!(
        exchange(
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":\"length\"}]}\n"
        ),
        (5, vec![(0, "partial".into())])
    );
    assert_eq!(exchange("event: error\n\n"), (4, vec![]));
    assert_eq!(exchange("not json"), (2, vec![]));
    assert_eq!(exchange(""), (6, vec![]));
    assert_eq!(
        exchange(r#"{"error":{"status":400,"message":"private"}}"#),
        (13, vec![])
    );
    assert_eq!(exchange(r#"{"error":{"status":422}}"#), (13, vec![]));
    assert_eq!(
        exchange(r#"{"error":{"code":"invalid_api_key"}}"#),
        (401, vec![])
    );
}

#[test]
fn crlf_and_utf8_can_split_at_any_byte() {
    let (tx, rx) = async_channel::unbounded();
    let mut lines = Lines::default();
    let message =
        "data: {\"choices\":[\r\ndata: {\"delta\":{\"content\":\"汉🌸\"}}]}\r\n\r\ndata: [DONE]";
    wait(async {
        for byte in message.as_bytes().chunks(1) {
            assert_eq!(lines.push(byte, &tx).await, 0);
        }
        assert_eq!(lines.finish(&tx).await, 1);
    });
    assert_eq!(rx.try_recv().unwrap(), (0, "汉🌸".into()));
    assert!(rx.is_empty());
}

#[test]
fn refuses_redirects_and_propagates_actual_http_errors_without_body() {
    for status in [307, 400, 422, 503] {
        let reply = mock("fixture", Duration::from_secs(3), move |client| {
            let local = client.local_addr().unwrap();
            write!(client,"HTTP/1.1 {status} Error\r\nLocation: http://{local}/other\r\nContent-Length: 7\r\n\r\nprivate").unwrap();
        });
        assert_eq!(reply, (status, vec![]));
    }
}

#[test]
fn broken_http_frame_and_idle_timeout_are_not_a_clean_eof() {
    let broken = mock("", Duration::from_secs(3), |client| {
        client
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 999\r\n\r\n{")
            .unwrap();
    });
    assert_eq!(broken, (NETWORK, vec![]));
    for headers in [false, true] {
        let timed = mock("", Duration::from_millis(200), move |client| {
            if headers {
                client
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n: ping\n")
                    .unwrap();
            }
            thread::sleep(Duration::from_millis(400));
        });
        assert_eq!(timed, (TIMEOUT, vec![]));
    }
}
