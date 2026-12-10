//! WASI 0.3 GUI guest rendering a real WebGPU triangle into a WaOS desktop window.

wit_bindgen::generate!({
    inline: "
        package waos:guest-window;
        world guest {
            import wasi:cli/stdout@0.3.0;
            import waos:kernel/handles@0.1.0;
            import wasdk:views/windows@0.1.0;
            import wasdk:views/views@0.1.0;
            import waos:views/handles@0.1.0;
            import wasdk:gpu/types@1.0.0;
            import wasdk:gpu/gpu@1.0.0;
            import waos:gpu/surface-handles@0.1.0;
            export wasi:cli/run@0.3.0;
        }
    ",
    path: [
        "../../bridges/wasi-cli/wit/wasi-cli",
        "../../bridges/waos-kernel/wit/waos-kernel",
        "../../bridges/waos-views/wit/wasdk-views",
        "../../bridges/waos-views/wit/waos-views-handles",
        "../../bridges/waos-gpu/wit/deps/wasdk-gpu-1.0.0",
        "../../bridges/waos-gpu/wit/waos-gpu-surface",
    ],
    generate_all,
});

use exports::wasi::cli::run::Guest;
use waos::gpu::surface_handles;
use waos::views::handles as view_handles;
use wasdk::gpu::gpu::{
    self, CurrentSurfaceTexture, Device, DeviceDescriptor, FragmentState, Queue,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    RequestAdapterOptions, Surface, VertexState,
};
use wasdk::gpu::types::{
    Color, ColorLoadOp, ColorOperations, ColorTargetState, ColorWrites, CompositeAlphaMode,
    FrontFace, Limits, MemoryHints, MultisampleState, PipelineCompilationOptions, PolygonMode,
    PowerPreference, PresentMode, PrimitiveState, PrimitiveTopology, Range, ShaderModuleDescriptor,
    ShaderSource, StoreOp, SurfaceColorSpace, SurfaceConfiguration, TextureAspect, TextureFormat,
    TextureUsages, TextureViewDescriptor,
};
use wasdk::views::views::{self, View, ViewChange, ViewEvent};
use wasdk::views::windows::{Size, WindowConfig};
use wasi::cli::stdout;

const SHADER_WGSL: &str = r#"
struct VertexOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 0.58),
        vec2<f32>(-0.55, -0.45),
        vec2<f32>(0.55, -0.45),
    );
    var colors = array<vec3<f32>, 3>(
        vec3<f32>(0.96, 0.36, 0.42),
        vec3<f32>(0.24, 0.84, 0.65),
        vec3<f32>(0.32, 0.58, 0.98),
    );
    var out: VertexOut;
    out.pos = vec4<f32>(positions[idx], 0.0, 1.0);
    out.color = colors[idx];
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color, 1.0);
}
"#;

struct GpuState {
    surface: Surface,
    device: Device,
    queue: Queue,
    pipeline: RenderPipeline,
    format: TextureFormat,
    alpha_mode: CompositeAlphaMode,
}

struct GuestWindow;

impl Guest for GuestWindow {
    async fn run() -> Result<(), ()> {
        let view = open_window("WaOS4 GPU Window", 800.0, 600.0).await?;
        let gpu = init_gpu(&view).await?;

        let metrics = view.metrics();
        configure_surface(&gpu, metrics.width, metrics.height);
        run_event_loop(&view, &gpu).await;
        Ok(())
    }
}

async fn open_window(title: &str, width: f64, height: f64) -> Result<View, ()> {
    let mut changes = views::watch_views();

    let win_cfg = WindowConfig::new();
    win_cfg.set_title(title);
    win_cfg.set_size(Size { width, height });
    win_cfg.set_visible(true);

    let req_id = views::request_view(&win_cfg, None).map_err(|_| ())?;
    while let Some(change) = changes.next().await {
        match change {
            ViewChange::Added(v) if v.request_id() == req_id => return Ok(v),
            ViewChange::RequestFailed(f) if f.request == req_id => return Err(()),
            _ => {}
        }
    }
    Err(())
}

async fn init_gpu(view: &View) -> Result<GpuState, ()> {
    let Some(surface_handle) = view_handles::surface_handle(view) else {
        write_stdout("view has no GPU surface\n").await;
        return Err(());
    };

    let surface = match surface_handles::from_handle(surface_handle) {
        Ok(s) => s,
        Err(err) => {
            write_stdout(&format!("surface from_handle failed: {err}\n")).await;
            return Err(());
        }
    };

    let Some(adapter) = gpu::request_adapter(RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        compatible_surface: Some(&surface),
    })
    .await
    else {
        write_stdout("no compatible GPU adapter\n").await;
        return Err(());
    };

    let required_limits = Limits::new();
    let (device, queue) = match adapter
        .request_device(DeviceDescriptor {
            label: Some("guest-window-device".to_owned()),
            required_features: Vec::new(),
            required_limits: &required_limits,
            memory_hints: MemoryHints::Performance,
        })
        .await
    {
        Ok(pair) => pair,
        Err(err) => {
            write_stdout(&format!("request_device failed: {err:?}\n")).await;
            return Err(());
        }
    };

    let caps = surface.capabilities(&adapter);
    let format = caps
        .formats
        .first()
        .copied()
        .unwrap_or(TextureFormat::Bgra8UnormSrgb);
    let alpha_mode = caps
        .alpha_modes
        .first()
        .copied()
        .unwrap_or(CompositeAlphaMode::Auto);
    let pipeline = create_triangle_pipeline(&device, format);

    Ok(GpuState {
        surface,
        device,
        queue,
        pipeline,
        format,
        alpha_mode,
    })
}

fn create_triangle_pipeline(device: &Device, format: TextureFormat) -> RenderPipeline {
    let shader = device.create_shader_module(&ShaderModuleDescriptor {
        label: Some("triangle-shader".to_owned()),
        source: ShaderSource::Wgsl(SHADER_WGSL.to_owned()),
    });

    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("triangle-pipeline".to_owned()),
        layout: None,
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs_main".to_owned()),
            compilation_options: PipelineCompilationOptions {
                constants: Vec::new(),
            },
            buffers: Vec::new(),
        },
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            strip_index_format: None,
            front_face: FrontFace::Ccw,
            cull_mode: None,
            unclipped_depth: false,
            polygon_mode: PolygonMode::Fill,
            conservative: false,
        },
        depth_stencil: None,
        multisample: MultisampleState {
            count: 1,
            mask: !0,
            alpha_to_coverage_enabled: false,
        },
        fragment: Some(FragmentState {
            module: &shader,
            entry_point: Some("fs_main".to_owned()),
            compilation_options: PipelineCompilationOptions {
                constants: Vec::new(),
            },
            targets: vec![Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::all(),
            })],
        }),
        multiview_mask: None,
    })
}

async fn run_event_loop(view: &View, gpu: &GpuState) {
    let Some(mut events) = view.events() else {
        return;
    };
    render_frame(gpu, view, 0);
    view.request_frame();

    let mut frame_index: u64 = 1;
    while let Some(event) = events.next().await {
        match event {
            ViewEvent::Metrics(next) => {
                configure_surface(gpu, next.width, next.height);
                view.request_frame();
            }
            ViewEvent::Frame(_) => {
                render_frame(gpu, view, frame_index);
                frame_index = frame_index.wrapping_add(1);
                view.request_frame();
            }
            ViewEvent::CloseRequested => {
                if let Some(win) = view.window() {
                    win.close();
                }
                break;
            }
            _ => {}
        }
    }
}

fn configure_surface(gpu: &GpuState, width: u32, height: u32) {
    if width == 0 || height == 0 {
        return;
    }
    gpu.surface.configure(
        &gpu.device,
        &SurfaceConfiguration {
            usage: TextureUsages::RENDER_ATTACHMENT,
            format: gpu.format,
            color_space: SurfaceColorSpace::Srgb,
            width,
            height,
            present_mode: PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: gpu.alpha_mode,
            view_formats: Vec::new(),
        },
    );
}

fn render_frame(gpu: &GpuState, view: &View, frame_index: u64) {
    let texture = match gpu.surface.current_texture() {
        CurrentSurfaceTexture::Success(tex) | CurrentSurfaceTexture::Suboptimal(tex) => tex,
        _ => return,
    };

    let tex_view = texture.create_view(&TextureViewDescriptor {
        label: Some("surface-view".to_owned()),
        format: None,
        dimension: None,
        usage: None,
        aspect: TextureAspect::All,
        base_mip_level: 0,
        mip_level_count: None,
        base_array_layer: 0,
        array_layer_count: None,
    });

    let phase = ((frame_index % 240) as f64 / 240.0) * core::f64::consts::TAU;
    let pulse = 0.04 * phase.sin();

    let encoder = gpu.device.create_command_encoder(Some("frame-encoder"));
    {
        let pass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("triangle-pass".to_owned()),
            color_attachments: vec![Some(RenderPassColorAttachment {
                view: &tex_view,
                depth_slice: None,
                resolve_target: None,
                ops: ColorOperations {
                    load: ColorLoadOp::Clear(Color {
                        r: 0.07 + pulse * 0.5,
                        g: 0.09 + pulse * 0.5,
                        b: 0.14 + pulse,
                        a: 1.0,
                    }),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&gpu.pipeline);
        pass.draw(Range { start: 0, end: 3 }, Range { start: 0, end: 1 });
    }

    let cmd = gpu::CommandEncoder::finish(encoder);
    let _ = gpu.queue.submit(vec![cmd]);
    view.present();
}

async fn write_stdout(text: &str) {
    let (mut tx, rx) = wit_stream::new();
    let done = stdout::write_via_stream(rx);
    let _ = tx.write_all(text.as_bytes().to_vec()).await;
    drop(tx);
    let _ = done.await;
}

export!(GuestWindow);
