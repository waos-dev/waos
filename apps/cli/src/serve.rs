//! Lightweight HTTP/1.1 static package source server (`waos repo serve`) built directly on
//! `tokio::net::TcpListener` for zero-friction LAN installs on macOS, iOS, and Android devices.

use std::net::UdpSocket;
use std::path::{Path, PathBuf};

use tokio::fs::File;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use waos_cap_packages::INDEX_FILE;

use crate::packages::repo_index_command;

pub async fn serve_repo(dir: &Path, bind: &str, port: u16) -> Result<(), String> {
    repo_index_command(dir)?;

    let root = dir
        .canonicalize()
        .map_err(|e| format!("failed to resolve {}: {e}", dir.display()))?;
    let addr = format!("{bind}:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;

    eprintln!("serving WaOS package source from {}", root.display());
    eprintln!("  local: http://127.0.0.1:{port}/{INDEX_FILE}");
    if let Some(lan_ip) = detect_lan_ipv4() {
        eprintln!("  LAN:   http://{lan_ip}:{port}/{INDEX_FILE}");
    }
    eprintln!("press Ctrl-C to stop");

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                eprintln!("\nstopped package source server");
                return Ok(());
            }
            accept = listener.accept() => {
                let (stream, _) = accept.map_err(|e| format!("accept failed: {e}"))?;
                let root = root.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(stream, &root).await;
                });
            }
        }
    }
}

async fn handle_connection(mut stream: TcpStream, root: &Path) -> Result<(), std::io::Error> {
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(());
    }
    // Drain request headers.
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => {
            write_simple_response(&mut stream, "405 Method Not Allowed", "method not allowed")
                .await?;
            return Ok(());
        }
    };

    let path_only = raw_target.split('?').next().unwrap_or("/");
    let rel = if path_only == "/" {
        INDEX_FILE
    } else {
        path_only.trim_start_matches('/')
    };

    let Some(file_path) = resolve_safe_path(root, rel) else {
        write_simple_response(&mut stream, "400 Bad Request", "invalid path").await?;
        return Ok(());
    };
    let Ok(meta) = tokio::fs::metadata(&file_path).await else {
        write_simple_response(&mut stream, "404 Not Found", "not found").await?;
        return Ok(());
    };
    if !meta.is_file() {
        write_simple_response(&mut stream, "404 Not Found", "not found").await?;
        return Ok(());
    }

    let content_type = content_type_for(&file_path);
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        meta.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !head_only {
        let mut file = File::open(&file_path).await?;
        tokio::io::copy(&mut file, &mut stream).await?;
    }
    stream.flush().await?;
    Ok(())
}

fn resolve_safe_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.contains('\\') || rel.contains('\0') {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.starts_with('.') {
            return None;
        }
        joined.push(seg);
    }
    let canonical = joined.canonicalize().ok()?;
    canonical.starts_with(root).then_some(canonical)
}

fn content_type_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("json") => "application/json; charset=utf-8",
        Some("wapk") => "application/zip",
        Some("wasm") => "application/wasm",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "application/octet-stream",
    }
}

async fn write_simple_response(
    stream: &mut TcpStream,
    status: &str,
    body: &str,
) -> Result<(), std::io::Error> {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await
}

fn detect_lan_ipv4() -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_loopback()).then(|| ip.to_string())
}
