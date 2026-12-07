use super::resolve_action_info;
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpListener;

async fn lookup(statuses: &'static [&str]) -> anyhow::Result<serde_json::Value> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let endpoint = format!("http://{}/actions/downloadinfo", server.local_addr()?);
    let serve = std::thread::spawn(move || {
        for status in statuses {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 2048];
            let n = stream.read(&mut request).unwrap();
            assert!(request[..n].starts_with(b"POST /actions/downloadinfo "));
            let body = r#"{"actions":{"actions/checkout@v4":{}}}"#;
            write!(
                stream,
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let result = resolve_action_info(
        &reqwest::Client::new(),
        endpoint.parse()?,
        "test",
        &json!({}),
    )
    .await;
    serve.join().unwrap();
    result
}

#[tokio::test]
async fn retries_unavailable_lookup_and_preserves_permission_errors() {
    assert_eq!(
        lookup(&["503 Service Unavailable", "200 OK"])
            .await
            .unwrap(),
        json!({"actions/checkout@v4":{}})
    );
    let denied = lookup(&["403 Forbidden"]).await.unwrap_err();
    assert_eq!(
        denied.downcast_ref::<reqwest::Error>().unwrap().status(),
        Some(reqwest::StatusCode::FORBIDDEN)
    );
}
