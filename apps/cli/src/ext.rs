//! Client for WaOS host service extensions (`waos ext ...`) over `waft-service-protocol`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;
use waft_service_protocol::{Client, ListedApp, listing_dir};

use crate::args::{ExtCommand, ExtInputAction};

pub fn ext_command(cmd: ExtCommand) -> Result<(), String> {
    match cmd {
        ExtCommand::List { json } => list_hosts(json),
        ExtCommand::Call {
            pid,
            method,
            params,
        } => {
            let mut client = connect_waos(pid)?;
            let value = rpc_call(&mut client, &method, params)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
            );
            Ok(())
        }
        ExtCommand::Ps { pid, app, json } => {
            let mut client = connect_waos(pid)?;
            let mut params = BTreeMap::new();
            if let Some(app) = app {
                params.insert("app".to_owned(), app);
            }
            let value = rpc_call(&mut client, "ext.waos.ps", params)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
                );
            } else {
                print_ps_table(&value);
            }
            Ok(())
        }
        ExtCommand::Logs {
            pid,
            app,
            tail,
            json,
        } => {
            let mut client = connect_waos(pid)?;
            let mut params = BTreeMap::from([("app".to_owned(), app)]);
            if let Some(bytes) = tail {
                params.insert("tail".to_owned(), bytes.to_string());
            }
            let value = rpc_call(&mut client, "ext.waos.logs", params)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
                );
            } else if let Some(output) = value.get("output").and_then(Value::as_str)
                && !output.is_empty()
            {
                print!("{output}");
            }
            Ok(())
        }
        ExtCommand::Screenshot {
            pid,
            app,
            view_id,
            out,
        } => screenshot(pid, app, view_id, out),
        ExtCommand::Input {
            pid,
            app,
            view_id,
            action,
        } => inject_input(pid, app, view_id, action),
        ExtCommand::Emulate {
            pid,
            app,
            view_id,
            ignore_input,
            focus,
            in_sight,
        } => {
            let mut params = BTreeMap::new();
            if let Some(v) = ignore_input {
                params.insert("ignore_input".to_owned(), v.to_string());
            }
            if let Some(v) = focus {
                params.insert("focus".to_owned(), v.as_param().to_owned());
            }
            if let Some(v) = in_sight {
                params.insert("in_sight".to_owned(), v.as_param().to_owned());
            }
            emulate(pid, app, view_id, params)
        }
    }
}

fn discover_waos_hosts() -> Vec<ListedApp> {
    ListedApp::all_in(&listing_dir())
        .into_iter()
        .filter(|entry| entry.app == "waos" || entry.identifier.as_deref() == Some("dev.waos.app"))
        .collect()
}

fn connect_waos(pid: Option<u32>) -> Result<Client, String> {
    let hosts = discover_waos_hosts();
    let candidates: Vec<ListedApp> = match pid {
        Some(target_pid) => hosts.into_iter().filter(|h| h.pid == target_pid).collect(),
        None => hosts,
    };
    let mut last_err: Option<String> = None;
    for host in candidates {
        match Client::connect(&host) {
            Ok(client) => return Ok(client),
            Err(err) => last_err = Some(format!("pid {} ({}): {err}", host.pid, host.address)),
        }
    }
    match (pid, last_err) {
        (Some(p), Some(err)) => Err(format!("could not connect to WaOS pid {p}: {err}")),
        (Some(p), None) => Err(format!(
            "no running debug WaOS instance with pid {p} found in {}",
            listing_dir().display()
        )),
        (None, Some(err)) => Err(format!(
            "no reachable WaOS service extension server (last error: {err})"
        )),
        (None, None) => Err(format!(
            "no running debug WaOS instance found in {} (start WaOS in debug mode first)",
            listing_dir().display()
        )),
    }
}

fn rpc_call(
    client: &mut Client,
    method: &str,
    params: BTreeMap<String, String>,
) -> Result<Value, String> {
    match client.call(method, params) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(rpc_err)) => Err(format!("{} (code {})", rpc_err.message, rpc_err.code)),
        Err(io_err) => Err(format!("service extension transport error: {io_err}")),
    }
}

fn list_hosts(json_mode: bool) -> Result<(), String> {
    let hosts = discover_waos_hosts();
    let mut live: Vec<(ListedApp, Client)> = Vec::new();
    for host in hosts {
        if let Ok(client) = Client::connect(&host) {
            live.push((host, client));
        }
    }

    if json_mode {
        for (host, _) in &live {
            println!("{}", host.to_json());
        }
        return Ok(());
    }

    if live.is_empty() {
        println!("No running debug WaOS instances found.");
        return Ok(());
    }

    for (host, mut client) in live {
        let exts = rpc_call(
            &mut client,
            "ext.waft.listServiceExtensions",
            BTreeMap::new(),
        )
        .ok()
        .and_then(|v| {
            v.get("extensions")?
                .as_array()?
                .iter()
                .map(|e| e.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        })
        .unwrap_or_default();
        println!(
            "pid={} app={} address={} extensions=[{}]",
            host.pid,
            host.app,
            host.address,
            exts.join(", ")
        );
    }
    Ok(())
}

fn print_ps_table(value: &Value) {
    let Some(apps) = value.get("apps").and_then(Value::as_array) else {
        println!("{value}");
        return;
    };
    if apps.is_empty() {
        println!("No active guest apps.");
        return;
    }
    for app in apps {
        let id = app.get("app_id").and_then(Value::as_str).unwrap_or("?");
        let lc = app.get("lifecycle").and_then(Value::as_str).unwrap_or("?");
        let suspended = app
            .get("suspended")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        println!("{id}  lifecycle={lc}  suspended={suspended}");
        if let Some(views) = app.get("views").and_then(Value::as_array) {
            for v in views {
                let vid = v.get("view_id").and_then(Value::as_u64).unwrap_or(0);
                let title = v.get("title").and_then(Value::as_str).unwrap_or("");
                let w = v.get("width").and_then(Value::as_u64).unwrap_or(0);
                let h = v.get("height").and_then(Value::as_u64).unwrap_or(0);
                let scale = v.get("scale").and_then(Value::as_f64).unwrap_or(1.0);
                let focused = v.get("focused").and_then(Value::as_bool).unwrap_or(false);
                let in_sight = v.get("in_sight").and_then(Value::as_bool).unwrap_or(false);
                let queued = v.get("queued_input").and_then(Value::as_u64).unwrap_or(0);
                let pending_frame = v
                    .get("pending_frame")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let presented_frames = v
                    .get("presented_frames")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let skipped_acquires = v
                    .get("skipped_acquires")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let ignore_input = v
                    .get("ignore_input")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let focus_ov = v.get("focus_override").and_then(Value::as_bool);
                let in_sight_ov = v.get("in_sight_override").and_then(Value::as_bool);
                let mut tags = Vec::new();
                if ignore_input {
                    tags.push("ignore_input=true".to_owned());
                }
                if let Some(f) = focus_ov {
                    tags.push(format!("focus_override={f}"));
                }
                if let Some(s) = in_sight_ov {
                    tags.push(format!("in_sight_override={s}"));
                }
                let suffix = if tags.is_empty() {
                    String::new()
                } else {
                    format!("  [{}]", tags.join(" "))
                };
                println!(
                    "  view#{vid}  {w}x{h}@{scale:.2}x  focused={focused}  in_sight={in_sight}  queued={queued}  pending_frame={pending_frame}  presented_frames={presented_frames}  skipped_acquires={skipped_acquires}  title={title:?}{suffix}"
                );
            }
        }
    }
}

fn emulate(
    pid: Option<u32>,
    app: Option<String>,
    view_id: Option<u64>,
    mut params: BTreeMap<String, String>,
) -> Result<(), String> {
    let mut client = connect_waos(pid)?;
    if let Some(app) = app {
        params.insert("app".to_owned(), app);
    }
    if let Some(vid) = view_id {
        params.insert("view_id".to_owned(), vid.to_string());
    }
    let value = rpc_call(&mut client, "ext.waos.emulate", params)?;
    println!("{value}");
    Ok(())
}

fn screenshot(
    pid: Option<u32>,
    app: Option<String>,
    view_id: Option<u64>,
    out: PathBuf,
) -> Result<(), String> {
    let mut client = connect_waos(pid)?;
    let mut params = BTreeMap::new();
    if let Some(app) = app {
        params.insert("app".to_owned(), app);
    }
    if let Some(vid) = view_id {
        params.insert("view_id".to_owned(), vid.to_string());
    }
    let value = rpc_call(&mut client, "ext.waos.screenshot", params)?;
    let b64 = value
        .get("png_base64")
        .and_then(Value::as_str)
        .ok_or_else(|| "host response missing `png_base64`".to_owned())?;
    let bytes = decode_base64(b64)?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    std::fs::write(&out, &bytes).map_err(|e| format!("failed to write {}: {e}", out.display()))?;
    let width = value.get("width").and_then(Value::as_u64).unwrap_or(0);
    let height = value.get("height").and_then(Value::as_u64).unwrap_or(0);
    let suspended = value
        .get("suspended")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    println!(
        "Saved {}x{} PNG ({} bytes, suspended={suspended}) -> {}",
        width,
        height,
        bytes.len(),
        out.display()
    );
    Ok(())
}

fn inject_input(
    pid: Option<u32>,
    app: Option<String>,
    view_id: Option<u64>,
    action: ExtInputAction,
) -> Result<(), String> {
    let mut client = connect_waos(pid)?;
    let mut params = BTreeMap::new();
    if let Some(app) = app {
        params.insert("app".to_owned(), app);
    }
    if let Some(vid) = view_id {
        params.insert("view_id".to_owned(), vid.to_string());
    }
    match action {
        ExtInputAction::Focus => {
            params.insert("kind".to_owned(), "focus".to_owned());
        }
        ExtInputAction::Close => {
            params.insert("kind".to_owned(), "close".to_owned());
        }
        ExtInputAction::Move { x, y } => {
            params.insert("kind".to_owned(), "move".to_owned());
            params.insert("x".to_owned(), x.to_string());
            params.insert("y".to_owned(), y.to_string());
        }
        ExtInputAction::Click { x, y } => {
            params.insert("kind".to_owned(), "click".to_owned());
            params.insert("x".to_owned(), x.to_string());
            params.insert("y".to_owned(), y.to_string());
        }
        ExtInputAction::Scroll { x, y, dx, dy } => {
            params.insert("kind".to_owned(), "scroll".to_owned());
            params.insert("x".to_owned(), x.to_string());
            params.insert("y".to_owned(), y.to_string());
            params.insert("dx".to_owned(), dx.to_string());
            params.insert("dy".to_owned(), dy.to_string());
        }
        ExtInputAction::Key { logical, text } => {
            params.insert("kind".to_owned(), "key".to_owned());
            params.insert("logical".to_owned(), logical);
            if let Some(t) = text {
                params.insert("text".to_owned(), t);
            }
        }
        ExtInputAction::Type { text } => {
            params.insert("kind".to_owned(), "type".to_owned());
            params.insert("text".to_owned(), text);
        }
    }
    let value = rpc_call(&mut client, "ext.waos.input", params)?;
    println!("{value}");
    Ok(())
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte 0x{b:02x}")),
        }
    }

    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return Err("invalid base64 length".to_owned());
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    let (chunks, _) = clean.as_chunks::<4>();
    for chunk in chunks {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_decode_matches_rfc4648() {
        assert_eq!(decode_base64("").unwrap(), b"");
        assert_eq!(decode_base64("Zg==").unwrap(), b"f");
        assert_eq!(decode_base64("Zm8=").unwrap(), b"fo");
        assert_eq!(decode_base64("Zm9v").unwrap(), b"foo");
        assert_eq!(decode_base64("Zm9vYmFy").unwrap(), b"foobar");
    }
}
