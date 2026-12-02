use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[tokio::test]
async fn health_endpoint_returns_ok_json() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("read local addr");

    let server = tokio::spawn(async move {
        axum::serve(listener, animus_node::network::build_router())
            .await
            .expect("serve router");
    });

    let mut stream = TcpStream::connect(addr).await.expect("connect to server");
    stream
        .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("send HTTP request");

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .await
        .expect("read HTTP response");

    server.abort();

    assert!(
        response.starts_with("HTTP/1.1 200 OK"),
        "unexpected status line: {response}"
    );
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .expect("HTTP response should contain headers and body");
    let parsed: serde_json::Value = serde_json::from_str(body).expect("valid JSON body");
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["service"], "animus-node");
}
