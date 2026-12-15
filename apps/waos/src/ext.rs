//! WaOS host observability and input service extensions registered on Waft's built-in
//! `ServiceExtensions` bus (`ext.waos.*`).
//!
//! Inspection endpoints (`ext.waos.ps`, `ext.waos.logs`, `ext.waos.screenshot`) are strictly
//! read-only and never wake suspended apps.
//!
//! Input injection (`ext.waos.input`) routes exclusively through each view's [`InputRouter`] (or
//! window focus/close), pulsing a brief lifecycle lease so suspended apps wake to process input
//! while never touching shell chrome or permission dialogs.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use waft::{App, Entity, ServiceExtensions, Task};
use waft_embedder::{
    LayerPicture, ServiceExtensionError, ServiceExtensionParams, ServiceExtensionResult,
};
use waos_boot::System;
use waos_cap_lifecycle::{LifecycleRegistry, LifecycleState};
use waos_cap_views::{PointerPhase, ViewId, WindowManager};

use crate::host::{EmulationPatch, ViewRecord, ViewRegistry, WaftDisplayHub};
use crate::state::guest_views::GuestViews;

/// Brief wake lease held when `ext.waos.input` delivers synthetic input to a guest view.
const INPUT_WAKE_LEASE: Duration = Duration::from_millis(500);

/// Registers WaOS's `ext.waos.{ps, logs, screenshot, input, emulate}` service extensions on `app`.
pub fn register_waos_extensions(
    app: &mut App,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
    guest_views: Entity<GuestViews>,
    lifecycle: Arc<LifecycleRegistry>,
    runtime: tokio::runtime::Handle,
) {
    let ps_lifecycle = lifecycle.clone();
    let ps_registry = display_hub.registry().clone();
    ServiceExtensions::register(
        app,
        "ext.waos.ps",
        Rc::new(move |_app, params| Task::ready(handle_ps(&ps_lifecycle, &ps_registry, &params))),
    );

    let logs_system = system;
    ServiceExtensions::register(
        app,
        "ext.waos.logs",
        Rc::new(move |_app, params| Task::ready(handle_logs(&logs_system, &params))),
    );

    let shot_registry = display_hub.registry().clone();
    let shot_lifecycle = lifecycle.clone();
    ServiceExtensions::register(
        app,
        "ext.waos.screenshot",
        Rc::new(move |app, params| {
            handle_screenshot(app, &shot_registry, &shot_lifecycle, &params)
        }),
    );

    let input_hub = display_hub.clone();
    ServiceExtensions::register(
        app,
        "ext.waos.input",
        Rc::new(move |_app, params| {
            Task::ready(handle_input(&input_hub, &lifecycle, &runtime, &params))
        }),
    );

    let emulate_registry = display_hub.registry().clone();
    ServiceExtensions::register(
        app,
        "ext.waos.emulate",
        Rc::new(move |app, params| {
            Task::ready(handle_emulate(
                app,
                &emulate_registry,
                &guest_views,
                &params,
            ))
        }),
    );
}

fn lifecycle_state_str(state: LifecycleState) -> &'static str {
    match state {
        LifecycleState::Resumed => "resumed",
        LifecycleState::Inactive => "inactive",
        LifecycleState::Hidden => "hidden",
        LifecycleState::Paused => "paused",
    }
}

fn handle_ps(
    lifecycle: &LifecycleRegistry,
    registry: &ViewRegistry,
    params: &ServiceExtensionParams,
) -> ServiceExtensionResult {
    let filter_app = params.get("app");
    let lifecycles = lifecycle.snapshot();
    let views = registry.snapshots();

    let mut app_ids: Vec<String> = lifecycles
        .iter()
        .map(|s| s.app_id.clone())
        .chain(views.iter().map(|v| v.app_id.clone()))
        .collect();
    app_ids.sort();
    app_ids.dedup();
    if let Some(target) = filter_app {
        app_ids.retain(|id| id == target);
    }

    let apps: Vec<Value> = app_ids
        .into_iter()
        .map(|app_id| {
            let lc = lifecycles.iter().find(|s| s.app_id == app_id);
            let app_views: Vec<Value> = views
                .iter()
                .filter(|v| v.app_id == app_id)
                .map(|v| {
                    json!({
                        "view_id": v.view_id.raw(),
                        "title": v.title,
                        "focused": v.focused,
                        "in_sight": v.in_sight,
                        "ignore_input": v.emulation.ignore_physical_input,
                        "focus_override": v.emulation.focus_override,
                        "in_sight_override": v.emulation.in_sight_override,
                        "width": v.metrics.width,
                        "height": v.metrics.height,
                        "scale": v.metrics.scale,
                        "queued_input": v.queued_input,
                        "pending_frame": v.pending_frame,
                        "presented_frames": v.presented_frames,
                        "skipped_acquires": v.skipped_acquires,
                    })
                })
                .collect();
            json!({
                "app_id": app_id,
                "lifecycle": lc.map(|s| lifecycle_state_str(s.state)).unwrap_or("unknown"),
                "suspended": lc.is_some_and(|s| s.is_suspended),
                "views": app_views,
            })
        })
        .collect();

    Ok(json!({ "apps": apps }))
}

fn handle_logs(system: &System, params: &ServiceExtensionParams) -> ServiceExtensionResult {
    let app_id = params.require("app")?;
    let tail = match params.get("tail") {
        Some(raw) => Some(raw.parse::<usize>().map_err(|_| {
            ServiceExtensionError::InvalidParams(format!(
                "`tail` must be a byte count, got `{raw}`"
            ))
        })?),
        None => None,
    };
    let output = system.logs().read(app_id, tail);
    Ok(json!({
        "app_id": app_id,
        "output": output,
    }))
}

fn resolve_target_view(
    registry: &ViewRegistry,
    params: &ServiceExtensionParams,
) -> Result<Arc<ViewRecord>, ServiceExtensionError> {
    if let Some(raw_id) = params.get("view_id") {
        let id = raw_id.parse::<u64>().map_err(|_| {
            ServiceExtensionError::InvalidParams(format!(
                "`view_id` must be an integer, got `{raw_id}`"
            ))
        })?;
        return registry.get(ViewId::new(id)).ok_or_else(|| {
            ServiceExtensionError::Failed(format!("no active guest view with id {id}"))
        });
    }
    let app_id = params.require("app")?;
    let views = registry.by_app(app_id);
    views
        .iter()
        .find(|v| v.is_focused())
        .or_else(|| views.first())
        .cloned()
        .ok_or_else(|| {
            ServiceExtensionError::Failed(format!("app `{app_id}` has no active guest views"))
        })
}

fn handle_screenshot(
    app: &mut App,
    registry: &ViewRegistry,
    lifecycle: &LifecycleRegistry,
    params: &ServiceExtensionParams,
) -> Task<ServiceExtensionResult> {
    let record = match resolve_target_view(registry, params) {
        Ok(r) => r,
        Err(err) => return Task::ready(Err(err)),
    };
    let suspended = lifecycle
        .get(&record.app_id)
        .is_some_and(|lc| lc.is_suspended());
    let Some(picture) = record.layer.current_picture() else {
        return Task::ready(Err(ServiceExtensionError::Failed(format!(
            "view {} ({}) has no presented GPU frame yet",
            record.id.raw(),
            record.app_id
        ))));
    };
    let pixels_fut = match picture {
        LayerPicture::Buffer(buf) => buf.read_pixels(),
        LayerPicture::Frame(frame) => frame.read_pixels(),
    };
    let view_id = record.id.raw();
    let app_id = record.app_id.clone();

    app.spawn(async move |_cx| {
        let pixels = pixels_fut
            .await
            .map_err(|err| ServiceExtensionError::Failed(err.to_string()))?;
        let [width, height] = pixels.layout().size;
        let png = waft_embedder::encode_png(&pixels).map_err(ServiceExtensionError::Failed)?;
        Ok(json!({
            "view_id": view_id,
            "app_id": app_id,
            "suspended": suspended,
            "width": width,
            "height": height,
            "png_base64": encode_base64(&png),
        }))
    })
}

fn handle_input(
    hub: &WaftDisplayHub,
    lifecycle: &LifecycleRegistry,
    runtime: &tokio::runtime::Handle,
    params: &ServiceExtensionParams,
) -> ServiceExtensionResult {
    let record = resolve_target_view(hub.registry(), params)?;
    let kind = params.require("kind")?;

    // Explicitly pulse a short lifecycle lease so a suspended app wakes to process injected input.
    if let Some(lc) = lifecycle.get(&record.app_id) {
        let lease = lc.acquire_lease();
        runtime.spawn(async move {
            tokio::time::sleep(INPUT_WAKE_LEASE).await;
            drop(lease);
        });
    }

    let ensure_open = |sent: bool| {
        if sent {
            Ok(())
        } else {
            Err(ServiceExtensionError::Failed(
                "guest event stream is closed".to_owned(),
            ))
        }
    };

    match kind {
        "focus" => hub.focus(record.id),
        "close" => hub.close(record.id),
        "move" => {
            let x = require_f64(params, "x")?;
            let y = require_f64(params, "y")?;
            ensure_open(record.input.inject_pointer(PointerPhase::Move, x, y, 0))?;
        }
        "click" => {
            let x = require_f64(params, "x")?;
            let y = require_f64(params, "y")?;
            let button_mask = parse_opt_u32(params, "buttons")?.unwrap_or(1);
            ensure_open(
                record
                    .input
                    .inject_pointer(PointerPhase::Down, x, y, button_mask),
            )?;
            ensure_open(record.input.inject_pointer(PointerPhase::Up, x, y, 0))?;
        }
        "scroll" => {
            let x = require_f64(params, "x")?;
            let y = require_f64(params, "y")?;
            let dx = parse_opt_f64(params, "dx")?.unwrap_or(0.0);
            let dy = require_f64(params, "dy")?;
            ensure_open(record.input.inject_scroll(x, y, dx, dy))?;
        }
        "key" => {
            let logical = parse_opt_u64(params, "logical")?;
            let physical = parse_opt_u64(params, "physical")?.unwrap_or(0);
            let text = params.get("text").map(str::to_owned);
            let logical_key = logical
                .or_else(|| {
                    text.as_deref()
                        .and_then(|s| s.chars().next())
                        .map(|c| u64::from(c as u32))
                })
                .ok_or_else(|| {
                    ServiceExtensionError::InvalidParams(
                        "`key` requires `logical` or `text`".to_owned(),
                    )
                })?;
            // Keep `synthesized: false` so guest adapters (notably Waft's `type_key`) treat
            // explicitly injected keys identically to user keyboard input.
            ensure_open(
                record
                    .input
                    .inject_key_tap(physical, logical_key, text, false),
            )?;
        }
        "type" => {
            let text = params.require("text")?;
            for ch in text.chars() {
                ensure_open(record.input.inject_key_tap(
                    0,
                    u64::from(ch as u32),
                    Some(ch.to_string()),
                    false,
                ))?;
            }
        }
        other => {
            return Err(ServiceExtensionError::InvalidParams(format!(
                "unknown input kind `{other}` (expected `click`, `move`, `scroll`, `key`, `type`, `focus`, or `close`)"
            )));
        }
    }

    Ok(json!({
        "ok": true,
        "view_id": record.id.raw(),
        "app_id": record.app_id,
        "kind": kind,
    }))
}

fn handle_emulate(
    app: &mut App,
    registry: &ViewRegistry,
    guest_views: &Entity<GuestViews>,
    params: &ServiceExtensionParams,
) -> ServiceExtensionResult {
    let record = resolve_target_view(registry, params)?;
    let mut patch = EmulationPatch::default();
    if let Some(raw) = params.get("ignore_input") {
        patch.ignore_physical_input = Some(parse_bool_param("ignore_input", raw)?);
    }
    if let Some(raw) = params.get("focus") {
        patch.focus_override = Some(parse_tri_bool_param("focus", raw)?);
    }
    if let Some(raw) = params.get("in_sight") {
        patch.in_sight_override = Some(parse_tri_bool_param("in_sight", raw)?);
    }

    let next = guest_views
        .update(app, |gv, cx| gv.apply_emulation(record.id, patch, cx))
        .ok_or_else(|| {
            ServiceExtensionError::Failed(format!("view {} is no longer active", record.id.raw()))
        })?;

    Ok(json!({
        "ok": true,
        "view_id": record.id.raw(),
        "app_id": record.app_id,
        "ignore_input": next.ignore_physical_input,
        "focus_override": next.focus_override,
        "in_sight_override": next.in_sight_override,
    }))
}

fn parse_bool_param(name: &str, raw: &str) -> Result<bool, ServiceExtensionError> {
    match raw {
        "true" | "1" | "on" => Ok(true),
        "false" | "0" | "off" => Ok(false),
        _ => Err(ServiceExtensionError::InvalidParams(format!(
            "`{name}` must be true/false/on/off, got `{raw}`"
        ))),
    }
}

fn parse_tri_bool_param(name: &str, raw: &str) -> Result<Option<bool>, ServiceExtensionError> {
    match raw {
        "auto" | "none" | "clear" => Ok(None),
        _ => parse_bool_param(name, raw).map(Some),
    }
}

fn require_f64(params: &ServiceExtensionParams, name: &str) -> Result<f64, ServiceExtensionError> {
    let raw = params.require(name)?;
    raw.parse::<f64>().map_err(|_| {
        ServiceExtensionError::InvalidParams(format!("`{name}` must be a number, got `{raw}`"))
    })
}

fn parse_opt_f64(
    params: &ServiceExtensionParams,
    name: &str,
) -> Result<Option<f64>, ServiceExtensionError> {
    match params.get(name) {
        Some(raw) => raw.parse::<f64>().map(Some).map_err(|_| {
            ServiceExtensionError::InvalidParams(format!("`{name}` must be a number, got `{raw}`"))
        }),
        None => Ok(None),
    }
}

fn parse_opt_u32(
    params: &ServiceExtensionParams,
    name: &str,
) -> Result<Option<u32>, ServiceExtensionError> {
    match params.get(name) {
        Some(raw) => raw.parse::<u32>().map(Some).map_err(|_| {
            ServiceExtensionError::InvalidParams(format!("`{name}` must be a u32, got `{raw}`"))
        }),
        None => Ok(None),
    }
}

fn parse_opt_u64(
    params: &ServiceExtensionParams,
    name: &str,
) -> Result<Option<u64>, ServiceExtensionError> {
    match params.get(name) {
        Some(raw) => {
            let parsed =
                if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    u64::from_str_radix(hex, 16)
                } else {
                    raw.parse::<u64>()
                };
            parsed.map(Some).map_err(|_| {
                ServiceExtensionError::InvalidParams(format!(
                    "`{name}` must be a u64 (decimal or 0x hex), got `{raw}`"
                ))
            })
        }
        None => Ok(None),
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use waos_cap_clocks::HostClock;

    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn ps_reports_suspended_state_without_waking_app() {
        use waos_cap_lifecycle::FreezePolicy;

        let clock = Arc::new(HostClock::new());
        let lifecycle = Arc::new(LifecycleRegistry::new(clock));
        let lc = lifecycle.get_or_create("demo");
        lc.set_host_suspended(true);
        lc.apply_policy(&FreezePolicy {
            freeze_hidden_after: Some(Duration::ZERO),
            suspend_grace_period: Duration::ZERO,
        });
        assert!(lc.is_suspended());

        let registry = ViewRegistry::new();
        let out = handle_ps(&lifecycle, &registry, &ServiceExtensionParams::default()).unwrap();
        let apps = out["apps"].as_array().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0]["app_id"], "demo");
        assert_eq!(apps[0]["lifecycle"], "paused");
        assert_eq!(apps[0]["suspended"], true);
        // Must remain suspended after inspection.
        assert!(lc.is_suspended());
    }
}
