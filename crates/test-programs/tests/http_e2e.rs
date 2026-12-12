//! End-to-end tests for `wasi:http/{types,client}@0.3.0` over `waos-cap-http` and
//! `waos-bridge-wasi-http`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use waos_boot::{LaunchSpec, Stdio, System};
use waos_cap_http::{HostHttp, HttpBody, HttpFields, HttpHandle, HttpResponse, SimulatedHttp};
use waos_cap_permissions::AlwaysAllow;
use waos_kernel::{ByteWriter, ExitStatus, RevokeGate};

struct BufferSink(Arc<Mutex<Vec<u8>>>);

#[async_trait]
impl ByteWriter for BufferSink {
    async fn write_chunk(&self, data: Vec<u8>) -> Result<(), std::io::Error> {
        self.0.lock().unwrap().extend_from_slice(&data);
        Ok(())
    }
}

async fn run_http_guest(system: &System, spec: LaunchSpec) -> (ExitStatus, String) {
    let stdout_buf = Arc::new(Mutex::new(Vec::new()));
    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let spec = spec.with_stdio(Stdio::with_sinks(
        Arc::new(BufferSink(stdout_buf.clone())),
        Arc::new(BufferSink(stderr_buf)),
    ));
    let handle = system
        .launch(waos_test_programs::HTTP_GUEST, spec)
        .await
        .expect("launch guest-http");
    let status = handle.wait().await;
    let out = String::from_utf8(stdout_buf.lock().unwrap().clone()).unwrap();
    (status, out)
}

#[tokio::test]
async fn guest_without_http_capability_loads_and_gets_denied() {
    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();

    let (status, out) =
        run_http_guest(&system, LaunchSpec::new("http-deny").with_arg("deny")).await;
    assert_eq!(status, ExitStatus::Exited(0));
    assert_eq!(out, "DENIED\n");
}

#[tokio::test]
async fn guest_streams_post_body_and_trailers_through_simulated_http() {
    let sim = Arc::new(SimulatedHttp::new(|req| {
        let mut resp_headers = HttpFields::new();
        resp_headers
            .append("x-echo-method".into(), req.method.as_str().into())
            .unwrap();
        let req_trailer = req
            .trailers
            .as_ref()
            .and_then(|t| t.get("x-req-trailer").into_iter().next())
            .unwrap_or_default();

        let (tx, body) = HttpBody::channel(4);
        let payload = req.body;
        tokio::spawn(async move {
            let mid = payload.len() / 2;
            let _ = tx.send_chunk(payload[..mid].to_vec()).await;
            let _ = tx.send_chunk(payload[mid..].to_vec()).await;
            let mut resp_trailers = HttpFields::new();
            let _ = resp_trailers.append("x-resp-trailer".into(), req_trailer);
            tx.finish(Ok(Some(resp_trailers.into_immutable())));
        });
        Ok(HttpResponse::new(201, resp_headers.into_immutable(), body))
    }));

    let system = System::builder(tokio::runtime::Handle::current())
        .with_http(sim.clone())
        .with_prompter(Arc::new(AlwaysAllow))
        .build()
        .unwrap();

    let spec = LaunchSpec::new("http-post")
        .with_capability("http")
        .with_arg("post-echo")
        .with_arg("http")
        .with_arg("example.test")
        .with_arg("/upload?part=1")
        .with_arg("streaming-payload");

    let (status, out) = run_http_guest(&system, spec).await;
    assert_eq!(status, ExitStatus::Exited(0));
    assert_eq!(
        out,
        "STATUS=201\nMETHOD=POST\nBODY=streaming-payload\nTRAILER=req-ok\n"
    );

    let recorded = sim.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].url, "http://example.test/upload?part=1");
    assert_eq!(recorded[0].body, b"streaming-payload");
}

#[tokio::test]
async fn revoked_http_handle_denies_guest_requests() {
    let gate = RevokeGate::new();
    gate.revoke();
    let handle = Arc::new(HttpHandle::new(
        Arc::new(SimulatedHttp::echo()),
        gate.token(),
    ));

    let system = System::builder(tokio::runtime::Handle::current())
        .build()
        .unwrap();

    let (status, out) = run_http_guest(
        &system,
        LaunchSpec::new("http-revoked")
            .with_http(handle)
            .with_arg("deny"),
    )
    .await;
    assert_eq!(status, ExitStatus::Exited(0));
    assert_eq!(out, "DENIED\n");
}

#[tokio::test]
async fn guest_performs_real_http_get_through_host_http() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 1024];
        let _ = sock.read(&mut buf).await.unwrap();
        let reply = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 13\r\n\r\nhello-wasi-p3";
        sock.write_all(reply.as_bytes()).await.unwrap();
    });

    let system = System::builder(tokio::runtime::Handle::current())
        .with_http(Arc::new(HostHttp::new()))
        .with_prompter(Arc::new(AlwaysAllow))
        .build()
        .unwrap();

    let spec = LaunchSpec::new("http-real")
        .with_capability("http")
        .with_arg("get")
        .with_arg("http")
        .with_arg(addr.to_string())
        .with_arg("/hello");

    let (status, out) = run_http_guest(&system, spec).await;
    assert_eq!(status, ExitStatus::Exited(0));
    assert_eq!(out, "STATUS=200\nLEN=13\nBODY=hello-wasi-p3\n");
    server.await.unwrap();
}
