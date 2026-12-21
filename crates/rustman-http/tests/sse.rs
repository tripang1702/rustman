//! SSE over the wire against local servers.

use std::time::Duration;

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::request::{HttpMethod, KeyValue};
use rustman_core::run::{HttpTransport, SendOptions};
use rustman_http::{OpenedResponse, ReqwestTransport, TlsOptions, build_client_with};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(10);

fn transport() -> ReqwestTransport {
    ReqwestTransport::new(build_client_with(TlsOptions::default()).unwrap())
}

fn request(url: String, accept: Option<&str>) -> SavedRequest {
    let mut req = SavedRequest::new_in("c".into(), "events".into());
    req.method = HttpMethod::Get;
    req.url = url;
    if let Some(accept) = accept {
        req.headers.push(KeyValue {
            id: "h".into(),
            key: "Accept".into(),
            value: accept.into(),
            enabled: true,
        });
    }
    req
}

fn options(timeout: Duration) -> SendOptions {
    SendOptions {
        timeout,
        ..SendOptions::default()
    }
}

async fn server() -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (url, listener)
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = stream.read(&mut buf).await.unwrap();
        assert!(n > 0, "client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            return String::from_utf8_lossy(&raw[..i]).into_owned();
        }
    }
}

const SSE_HEAD: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";

#[tokio::test]
async fn an_event_stream_response_is_read_live_and_closed_at_eof() {
    let (url, listener) = server().await;
    let (send_second, wait_second) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = read_head(&mut stream).await;
        assert!(
            !head
                .to_ascii_lowercase()
                .contains("accept: text/event-stream"),
            "the response Content-Type alone triggers streaming: {head}"
        );
        stream.write_all(SSE_HEAD.as_bytes()).await.unwrap();
        stream.write_all(b"data: first\n\n").await.unwrap();
        stream.flush().await.unwrap();
        wait_second.await.unwrap();
        stream
            .write_all(b"event: tick\nid: 2\ndata: sec")
            .await
            .unwrap();
        stream.flush().await.unwrap();
        stream.write_all(b"ond\n\n").await.unwrap();
        stream.flush().await.unwrap();
    });

    let req = request(url, None);
    let response = timeout(
        PATIENCE,
        transport().open(req.resolve(None), &options(Duration::from_secs(5))),
    )
    .await
    .unwrap()
    .unwrap();
    let OpenedResponse::EventStream(mut stream) = response else {
        panic!("expected an event stream");
    };
    assert_eq!((stream.status, stream.reason.as_str()), (200, "OK"));
    assert_eq!(
        stream.headers.get("content-type"),
        Some("text/event-stream; charset=utf-8")
    );

    let first = timeout(PATIENCE, stream.events.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.data, "first");
    assert_eq!((first.event, first.id), (None, None));

    send_second.send(()).unwrap();
    let second = timeout(PATIENCE, stream.events.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(second.event.as_deref(), Some("tick"));
    assert_eq!(second.id.as_deref(), Some("2"));
    assert_eq!(second.data, "second");
    assert!(
        timeout(PATIENCE, stream.events.recv())
            .await
            .unwrap()
            .is_none()
    );
    server.await.unwrap();
}

#[tokio::test]
async fn an_accept_event_stream_request_with_a_plain_response_is_read_whole() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let head = read_head(&mut stream).await;
        assert!(
            head.to_ascii_lowercase()
                .contains("accept: text/event-stream"),
            "{head}"
        );
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
            )
            .await
            .unwrap();
    });

    let req = request(url, Some("text/event-stream"));
    let response = transport()
        .open(req.resolve(None), &options(Duration::from_secs(5)))
        .await
        .unwrap();
    let OpenedResponse::Response(response) = response else {
        panic!("a non-SSE response must be read normally");
    };
    assert_eq!(
        (response.status, response.body.as_slice()),
        (200, &b"{\"ok\":true}"[..])
    );
    server.await.unwrap();
}

#[tokio::test]
async fn send_refuses_an_event_stream_instead_of_waiting_for_its_body() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_head(&mut stream).await;
        stream.write_all(SSE_HEAD.as_bytes()).await.unwrap();
        stream.write_all(b"data: open\n\n").await.unwrap();
        stream.flush().await.unwrap();
        let mut byte = [0u8; 1];
        let _ = stream.read(&mut byte).await;
    });

    let req = request(url, Some("text/event-stream"));
    let error = transport()
        .send(req.resolve(None), &options(Duration::from_secs(5)))
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("event stream"),
        "clear refusal: {error}"
    );
    timeout(PATIENCE, server).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_request_timeout_does_not_cut_off_an_open_stream() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_head(&mut stream).await;
        stream.write_all(SSE_HEAD.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        sleep(Duration::from_millis(300)).await;
        stream.write_all(b"data: still here\n\n").await.unwrap();
        stream.flush().await.unwrap();
    });

    let req = request(url, Some("text/event-stream"));
    let response = timeout(
        PATIENCE,
        transport().open(req.resolve(None), &options(Duration::from_millis(80))),
    )
    .await
    .unwrap()
    .unwrap();
    let OpenedResponse::EventStream(mut stream) = response else {
        panic!("expected an event stream");
    };
    let event = timeout(PATIENCE, stream.events.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(event.data, "still here");
    server.await.unwrap();
}

#[tokio::test]
async fn the_request_timeout_still_covers_the_handshake() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_head(&mut stream).await;
        sleep(Duration::from_millis(500)).await;
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await;
    });

    let req = request(url, None);
    let error = transport()
        .open(req.resolve(None), &options(Duration::from_millis(80)))
        .await
        .err()
        .expect("the handshake times out");
    assert!(
        error.to_string().starts_with("Request timed out"),
        "{error}"
    );
    timeout(PATIENCE, server).await.unwrap().unwrap();
}

#[tokio::test]
async fn dropping_the_event_receiver_closes_the_connection() {
    let (url, listener) = server().await;
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        read_head(&mut stream).await;
        stream.write_all(SSE_HEAD.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut buffer = [0u8; 64];
        loop {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });

    let req = request(url, None);
    let response = transport()
        .open(req.resolve(None), &options(Duration::from_secs(5)))
        .await
        .unwrap();
    let OpenedResponse::EventStream(stream) = response else {
        panic!("expected an event stream");
    };
    drop(stream.events);
    timeout(PATIENCE, server).await.unwrap().unwrap();
}
