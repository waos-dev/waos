//! Guest component exercising `wasi:http/{types,client}@0.3.0`:
//! - Default-deny behavior (`ErrorCode::HttpRequestDenied` when `/svc/http` is absent)
//! - Header validation (forbidden headers, immutable response headers)
//! - Streaming POST request body + trailers and streaming response body + trailers
//! - Real HTTP/HTTPS GET requests

wit_bindgen::generate!({
    inline: "
        package waos:http-demo;
        world http-demo {
            import wasi:cli/environment@0.3.0;
            import wasi:cli/stdout@0.3.0;
            import wasi:http/types@0.3.0;
            import wasi:http/client@0.3.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/wasi-clocks/wit/wasi-clocks",
        "../../bridges/wasi-http/wit/wasi-http",
    ],
    world: "waos:http-demo/http-demo",
    generate_all,
});

use wasi::cli::{environment, stdout};
use wasi::http::client;
use wasi::http::types::{ErrorCode, Fields, HeaderError, Method, Request, RequestOptions, Scheme};

struct HttpDemo;

impl exports::wasi::cli::run::Guest for HttpDemo {
    async fn run() -> Result<(), ()> {
        let args = environment::get_arguments();
        let mode = args.get(1).map(String::as_str).unwrap_or("deny");

        match mode {
            "deny" => run_deny().await,
            "post-echo" => {
                let scheme = parse_scheme(args.get(2).map(String::as_str).unwrap_or("http"));
                let authority = args
                    .get(3)
                    .cloned()
                    .unwrap_or_else(|| "example.test".into());
                let path = args.get(4).cloned().unwrap_or_else(|| "/echo".into());
                let payload = args.get(5).cloned().unwrap_or_else(|| "hello".into());
                run_post_echo(scheme, authority, path, payload).await
            }
            "get" => {
                let scheme = parse_scheme(args.get(2).map(String::as_str).unwrap_or("https"));
                let authority = args.get(3).cloned().unwrap_or_else(|| "example.com".into());
                let path = args.get(4).cloned().unwrap_or_else(|| "/".into());
                run_get(scheme, authority, path).await
            }
            _ => Err(()),
        }
    }
}

fn parse_scheme(s: &str) -> Scheme {
    match s {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        other => Scheme::Other(other.to_owned()),
    }
}

async fn run_deny() -> Result<(), ()> {
    let headers = Fields::new();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (req, _tx_done) = Request::new(headers, None, trailers_rx, None);
    req.set_method(&Method::Get)?;
    req.set_scheme(Some(&Scheme::Http))?;
    req.set_authority(Some("example.test"))?;
    req.set_path_with_query(Some("/denied"))?;
    let _ = trailers_tx.write(Ok(None)).await;

    match client::send(req).await {
        Err(ErrorCode::HttpRequestDenied) => {
            write_stdout(b"DENIED\n").await?;
            Ok(())
        }
        _ => Err(()),
    }
}

async fn run_post_echo(
    scheme: Scheme,
    authority: String,
    path: String,
    payload: String,
) -> Result<(), ()> {
    // 1. Validate forbidden header rejection and mutable Fields operations.
    let headers = Fields::new();
    match headers.append("Transfer-Encoding", b"chunked") {
        Err(HeaderError::Forbidden) => {}
        _ => return Err(()),
    }
    headers.append("X-Client", b"guest-http").map_err(|_| ())?;
    if !headers.has("x-client") {
        return Err(());
    }

    // 2. Configure RequestOptions timeouts.
    let opts = RequestOptions::new();
    opts.set_connect_timeout(Some(10_000_000_000))
        .map_err(|_| ())?;
    opts.set_first_byte_timeout(Some(10_000_000_000))
        .map_err(|_| ())?;

    // 3. Stream request body + trailers concurrently with client::send.
    let (mut body_tx, body_rx) = wit_stream::new::<u8>();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (req, tx_done) = Request::new(headers, Some(body_rx), trailers_rx, Some(opts));
    req.set_method(&Method::Post)?;
    req.set_scheme(Some(&scheme))?;
    req.set_authority(Some(&authority))?;
    req.set_path_with_query(Some(&path))?;

    let bytes = payload.into_bytes();
    wit_bindgen::rt::async_support::spawn_local(async move {
        let mid = bytes.len() / 2;
        if mid > 0 {
            body_tx.write_all(bytes[..mid].to_vec()).await;
        }
        if mid < bytes.len() {
            body_tx.write_all(bytes[mid..].to_vec()).await;
        }
        drop(body_tx);
        let trailers = Fields::new();
        let _ = trailers.append("x-req-trailer", b"req-ok");
        let _ = trailers_tx.write(Ok(Some(trailers))).await;
    });

    let resp = client::send(req).await.map_err(|_| ())?;
    tx_done.await.map_err(|_| ())?;

    let status = resp.get_status_code();
    let resp_headers = resp.get_headers();
    // Response headers must be immutable.
    match resp_headers.append("x-mutate", b"nope") {
        Err(HeaderError::Immutable) => {}
        _ => return Err(()),
    }
    let echo_method = resp_headers
        .get("x-echo-method")
        .into_iter()
        .next()
        .and_then(|v| String::from_utf8(v).ok())
        .unwrap_or_default();
    drop(resp_headers);

    let (res_tx, res_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut resp_body, resp_trailers_fut) =
        wasi::http::types::Response::consume_body(resp, res_rx);
    let mut received = Vec::new();
    loop {
        let (status, chunk) = resp_body.read(Vec::with_capacity(4096)).await;
        received.extend_from_slice(&chunk);
        if matches!(status, wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    drop(resp_body);
    let _ = res_tx.write(Ok(())).await;

    let resp_trailer = match resp_trailers_fut.await.map_err(|_| ())? {
        Some(t) => t
            .get("x-resp-trailer")
            .into_iter()
            .next()
            .and_then(|v| String::from_utf8(v).ok())
            .unwrap_or_default(),
        None => String::new(),
    };

    let body_text = String::from_utf8(received).map_err(|_| ())?;
    let out = format!(
        "STATUS={status}\nMETHOD={echo_method}\nBODY={body_text}\nTRAILER={resp_trailer}\n"
    );
    write_stdout(out.as_bytes()).await
}

async fn run_get(scheme: Scheme, authority: String, path: String) -> Result<(), ()> {
    let headers = Fields::new();
    let (trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Fields>, ErrorCode>>(|| Ok(None));
    let (req, tx_done) = Request::new(headers, None, trailers_rx, None);
    req.set_method(&Method::Get)?;
    req.set_scheme(Some(&scheme))?;
    req.set_authority(Some(&authority))?;
    req.set_path_with_query(Some(&path))?;
    let _ = trailers_tx.write(Ok(None)).await;

    let resp = client::send(req).await.map_err(|_| ())?;
    let _ = tx_done.await;
    let status = resp.get_status_code();

    let (res_tx, res_rx) = wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (mut resp_body, resp_trailers_fut) =
        wasi::http::types::Response::consume_body(resp, res_rx);
    let mut received = Vec::new();
    loop {
        let (status, chunk) = resp_body.read(Vec::with_capacity(4096)).await;
        received.extend_from_slice(&chunk);
        if matches!(status, wit_bindgen::StreamResult::Dropped) {
            break;
        }
    }
    drop(resp_body);
    let _ = res_tx.write(Ok(())).await;
    let _ = resp_trailers_fut.await.map_err(|_| ())?;

    let preview = String::from_utf8_lossy(&received);
    let out = format!("STATUS={status}\nLEN={}\nBODY={preview}\n", received.len());
    write_stdout(out.as_bytes()).await
}

async fn write_stdout(bytes: &[u8]) -> Result<(), ()> {
    let (mut writer, reader) = wit_stream::new::<u8>();
    let done = stdout::write_via_stream(reader);
    writer.write_all(bytes.to_vec()).await;
    drop(writer);
    done.await.map_err(|_| ())
}

export!(HttpDemo);
