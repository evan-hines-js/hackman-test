use super::{Listener, Method, Stop, monitor};
use aws_lc_rs::{
    encoding::{AsDer, Pkcs8V1Der},
    rsa::KeySize,
    signature::RsaKeyPair,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpListener,
};

fn serve_revoked_lease(server: TcpListener, status: &str) {
    for (path, reply, body) in [
        (
            "POST /octo/_apis/oauth2/token ",
            "200 OK",
            r#"{"access_token":"test","expires_in":600}"#,
        ),
        (
            "GET /octo/_apis/distributedtask/pools/1/messages?status=Busy ",
            "204 No Content",
            "",
        ),
        (
            "PATCH /octo/_apis/distributedtask/pools/1/jobrequests/13 ",
            status,
            "",
        ),
        (
            "GET /octo/_apis/distributedtask/pools/1/messages?backend=playlet ",
            "200 OK",
            r#"{"messageId":14}"#,
        ),
    ] {
        let (mut socket, _) = server.accept().unwrap();
        let mut request = [0; 4096];
        let n = socket.read(&mut request).unwrap();
        assert!(request[..n].starts_with(path.as_bytes()));
        write!(
            socket,
            "HTTP/1.1 {reply}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }
}

#[tokio::test]
async fn a_fenced_assignment_releases_the_listener_for_another_pickup() {
    for status in ["409 Conflict", "404 Not Found"] {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/octo/", server.local_addr().unwrap());
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let encoded: Pkcs8V1Der<'_> = key.as_der().unwrap();
        let mut listener = Listener::restore(json!({
            "base":base, "client":"test-runner", "key":STANDARD.encode(encoded.as_ref()),
        }))
        .unwrap();
        let broker = std::thread::spawn(move || serve_revoked_lease(server, status));
        let stop = monitor(&mut listener, &json!({"requestId":13}))
            .await
            .unwrap();
        assert!(matches!(stop, Stop::LeaseLost));
        let next = listener
            .call(Method::GET, "messages?backend=playlet")
            .await
            .unwrap();
        assert_eq!(next, Some(json!({"messageId":14})));
        broker.join().unwrap();
    }
}
