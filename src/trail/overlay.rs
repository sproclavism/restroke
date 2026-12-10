//! The Wayland overlay that draws the trail.
//!
//! One transparent, click-through layer-shell surface on the monitor under
//! the cursor, created when a gesture starts and destroyed after the fade-out.
//! It is drawn on the CPU (tiny-skia) into a single shared-memory buffer at
//! the monitor's real resolution; each update only marks the new line
//! segments as damaged, so the compositor only re-uploads those.

use std::time::{Duration, Instant};

use ab_glyph::FontVec;
use anyhow::{Context, Result, anyhow};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{Channel, Event as ChannelEvent};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::{Buffer, SlotPool};
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{delegate_registry, registry_handlers};
use tiny_skia::{
    Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, Transform,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;

use super::{Mapping, Rgba, TrailCmd, TrailEnd, TrailStyle, Units, damage_rect, label, union_rect};

const TICK: Duration = Duration::from_millis(16);
pub const NAMESPACE: &str = "restroke-trail";

pub fn run(rx: Channel<TrailCmd>, style: TrailStyle) -> Result<()> {
    let conn = Connection::connect_to_env().context("no Wayland compositor")?;
    let (globals, queue) = registry_queue_init::<Overlay>(&conn)?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<Overlay> = EventLoop::try_new()?;
    let handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue)
        .insert(handle.clone())
        .map_err(|e| anyhow!("{}", e.error))?;

    let compositor = CompositorState::bind(&globals, &qh)?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("the compositor doesn't support the layer-shell protocol")?;
    let shm = Shm::bind(&globals, &qh)?;
    let viewporter = globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok();

    let mut state = Overlay {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        viewporter,
        qh,
        handle: handle.clone(),
        style,
        active: None,
        ticking: false,
        exit: false,
        font: None,
    };
    handle
        .insert_source(rx, |event, _, state: &mut Overlay| match event {
            ChannelEvent::Msg(cmd) => state.on_cmd(cmd),
            ChannelEvent::Closed => state.exit = true,
        })
        .map_err(|e| anyhow!("{}", e.error))?;

    while !state.exit {
        event_loop.dispatch(None, &mut state)?;
    }
    Ok(())
}

enum Phase {
    Drawing,
    Fading { start: Instant, color: Rgba },
}

/// The trail currently on screen.
struct Active {
    layer: LayerSurface,
    viewport: Option<WpViewport>,
    _input_region: Region,
    /// Monitor scale (physical pixels per logical pixel).
    scale: f64,
    /// Cursor position within the monitor, if known.
    origin: Option<(f64, f64)>,
    units: Units,
    points: Vec<(f64, f64)>,
    /// Set once the compositor told us the surface size.
    canvas: Option<Canvas>,
    /// Points already drawn into the buffer.
    drawn: usize,
    /// Everything drawn so far, for redrawing while fading.
    drawn_rect: Option<(i32, i32, i32, i32)>,
    phase: Phase,
    /// Gesture name to show, and its rendered label + position once drawn.
    label: Option<String>,
    label_img: Option<(Pixmap, (i32, i32))>,
}

struct Canvas {
    pool: SlotPool,
    buffer: Buffer,
    size: (i32, i32),
    map: Mapping,
}

impl Drop for Active {
    fn drop(&mut self) {
        if let Some(v) = &self.viewport {
            v.destroy();
        }
    }
}

struct Overlay {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    viewporter: Option<WpViewporter>,
    qh: QueueHandle<Overlay>,
    handle: LoopHandle<'static, Overlay>,
    style: TrailStyle,
    active: Option<Active>,
    ticking: bool,
    exit: bool,
    /// Loaded on the first label; `Some(None)` if no font could be found.
    font: Option<Option<FontVec>>,
}

impl Overlay {
    fn on_cmd(&mut self, cmd: TrailCmd) {
        match cmd {
            TrailCmd::Style(style) => {
                if style.font != self.style.font {
                    self.font = None;
                }
                self.style = style;
            }
            TrailCmd::Begin { points, units } => {
                self.active = None;
                if self.style.enabled
                    && !points.is_empty()
                    && let Err(e) = self.begin(points, units)
                {
                    crate::log!("trail: {e:#}");
                }
            }
            TrailCmd::Extend(points) => {
                // Drawn on the next tick (~60 Hz) rather than per input event:
                // a 1000 Hz mouse would otherwise cause 1000 commits a second.
                if let Some(a) = &mut self.active
                    && matches!(a.phase, Phase::Drawing)
                {
                    a.points.extend(points);
                }
            }
            TrailCmd::End(how) => {
                if self.active.is_none() {
                    return;
                }
                let name = match &how {
                    TrailEnd::Matched(name) if self.style.show_name && !name.is_empty() => Some(name.clone()),
                    _ => None,
                };
                if name.is_some() && self.font.is_none() {
                    let font = label::load_font(&self.style.font);
                    if font.is_none() {
                        crate::log!(
                            "trail: no font found for gesture names (trail.font = \"{}\")",
                            self.style.font
                        );
                    }
                    self.font = Some(font);
                }
                let style = &self.style;
                if let Some(a) = &mut self.active {
                    let color = match how {
                        TrailEnd::Matched(_) => style.matched,
                        TrailEnd::NoMatch => style.unmatched,
                        TrailEnd::Cancelled => style.color,
                    };
                    a.phase = Phase::Fading {
                        start: Instant::now(),
                        color,
                    };
                    a.label = name;
                    self.draw();
                }
            }
        }
    }

    fn output_named(&self, name: &str) -> Option<wl_output::WlOutput> {
        self.output_state
            .outputs()
            .find(|o| self.output_state.info(o).and_then(|i| i.name).as_deref() == Some(name))
    }

    fn begin(&mut self, points: Vec<(f64, f64)>, units: Units) -> Result<()> {
        // Hyprland tells us where the cursor is; elsewhere we centre the
        // trail on the first monitor.
        let (output, origin, scale) = match crate::hyprland::cursor_monitor() {
            Some((name, pos, scale)) => (self.output_named(&name), Some(pos), scale),
            None => (None, None, 0.0),
        };
        let output = output.or_else(|| self.output_state.outputs().next());
        let scale = if scale > 0.0 {
            scale
        } else {
            output
                .as_ref()
                .and_then(|o| self.output_state.info(o))
                .map_or(1.0, |i| i.scale_factor.max(1) as f64)
        };

        let surface = self.compositor.create_surface(&self.qh);
        let layer = self.layer_shell.create_layer_surface(
            &self.qh,
            surface,
            Layer::Overlay,
            Some(NAMESPACE),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // An empty input region: clicks go straight through the overlay.
        let input_region = Region::new(&self.compositor)?;
        layer
            .wl_surface()
            .set_input_region(Some(input_region.wl_region()));
        let viewport = self
            .viewporter
            .as_ref()
            .map(|v| v.get_viewport(layer.wl_surface(), &self.qh, ()));
        layer.commit();

        self.active = Some(Active {
            layer,
            viewport,
            _input_region: input_region,
            scale,
            origin,
            units,
            points,
            canvas: None,
            drawn: 0,
            drawn_rect: None,
            phase: Phase::Drawing,
            label: None,
            label_img: None,
        });
        self.ensure_ticking();
        Ok(())
    }

    /// A timer that keeps drawing (fade-out, retries while the compositor
    /// still holds the buffer) as long as a trail exists.
    fn ensure_ticking(&mut self) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        let res = self
            .handle
            .insert_source(Timer::from_duration(TICK), |_, _, state: &mut Overlay| {
                if state.active.is_none() {
                    state.ticking = false;
                    return TimeoutAction::Drop;
                }
                state.draw();
                TimeoutAction::ToDuration(TICK)
            });
        if res.is_err() {
            self.ticking = false;
        }
    }

    fn configure(&mut self, size: (u32, u32)) -> Result<()> {
        let style_scale = self.style.scale;
        let Some(a) = &mut self.active else { return Ok(()) };
        if a.canvas.is_some() {
            return Ok(());
        }
        let (w, h) = (size.0.max(1) as i32, size.1.max(1) as i32);
        let (bw, bh, buffer_scale) = match &a.viewport {
            Some(vp) => {
                vp.set_destination(w, h);
                let s = a.scale;
                ((w as f64 * s).round() as i32, (h as f64 * s).round() as i32, s)
            }
            None => {
                let s = a.scale.ceil().max(1.0) as i32;
                a.layer.wl_surface().set_buffer_scale(s);
                (w * s, h * s, s as f64)
            }
        };
        let mut pool = SlotPool::new((bw * bh * 4) as usize, &self.shm)?;
        let (buffer, _) = pool.create_buffer(bw, bh, bw * 4, wl_shm::Format::Argb8888)?;
        let origin = a.origin.unwrap_or((w as f64 / 2.0, h as f64 / 2.0));
        let map = Mapping {
            origin,
            start: a.points[0],
            px_per_unit: a.units.px_per_unit() * style_scale,
            buffer_scale,
        };
        a.canvas = Some(Canvas {
            pool,
            buffer,
            size: (bw, bh),
            map,
        });
        self.draw();
        Ok(())
    }

    fn draw(&mut self) {
        let width_logical = self.style.width;
        let fade = self.style.fade;
        let base_color = self.style.color;
        let font_size = self.style.font_size;
        let font = self.font.as_ref().and_then(|f| f.as_ref());
        let Some(a) = &mut self.active else { return };
        let Some(c) = &mut a.canvas else { return };
        let (bw, bh) = c.size;
        let line_width = (width_logical * c.map.buffer_scale) as f32;

        let damage = match a.phase {
            Phase::Drawing => {
                if a.drawn >= a.points.len() || a.points.len() < 2 {
                    return;
                }
                let Some(bytes) = c.buffer.canvas(&mut c.pool) else {
                    return;
                }; // still in use
                let from = a.drawn.saturating_sub(1);
                let pts: Vec<(f32, f32)> = a.points[from..].iter().map(|p| c.map.to_buffer(*p)).collect();
                stroke(bytes, (bw, bh), &pts, base_color, 1.0, line_width);
                a.drawn = a.points.len();
                let d = damage_rect(&pts, line_width, (bw, bh));
                a.drawn_rect = union_rect(a.drawn_rect, d);
                d
            }
            Phase::Fading { start, color } => {
                let t = start.elapsed().as_secs_f64() / fade.as_secs_f64().max(0.001);
                if t >= 1.0 {
                    self.active = None; // destroys the surface
                    return;
                }
                let Some(bytes) = c.buffer.canvas(&mut c.pool) else {
                    return;
                };
                let pts: Vec<(f32, f32)> = a.points.iter().map(|p| c.map.to_buffer(*p)).collect();
                if a.label_img.is_none()
                    && let (Some(name), Some(font), Some(&end)) = (&a.label, font, pts.last())
                {
                    let size = (font_size * c.map.buffer_scale) as f32;
                    if let Some(img) = label::render(font, name, size, color, true) {
                        let gap = (10.0 * c.map.buffer_scale) as f32 + line_width;
                        let pos = label::place(end, (img.width(), img.height()), gap, (bw, bh));
                        a.label_img = Some((img, pos));
                    }
                }
                let label_rect = a
                    .label_img
                    .as_ref()
                    .map(|(img, (x, y))| (*x, *y, img.width() as i32, img.height() as i32));
                let rect = union_rect(
                    union_rect(a.drawn_rect, damage_rect(&pts, line_width, (bw, bh))),
                    label_rect,
                );
                if let Some(r) = rect {
                    clear(bytes, bw, r);
                }
                // Hold the result colour for a moment, then fade out.
                let alpha = if t < 0.4 { 1.0 } else { 1.0 - (t - 0.4) / 0.6 };
                stroke(bytes, (bw, bh), &pts, color, alpha, line_width);
                if let Some((img, pos)) = &a.label_img {
                    blit(bytes, (bw, bh), img, *pos, alpha);
                }
                a.drawn = a.points.len();
                a.drawn_rect = rect;
                rect
            }
        };
        if let Some((x, y, w, h)) = damage {
            let surface = a.layer.wl_surface();
            surface.damage_buffer(x, y, w, h);
            if c.buffer.attach_to(surface).is_ok() {
                a.layer.commit();
            }
        }
    }
}

/// Draws a (colour-swapped) label pixmap into the buffer with `alpha`.
fn blit(bytes: &mut [u8], (w, h): (i32, i32), img: &Pixmap, (x, y): (i32, i32), alpha: f64) {
    if alpha <= 0.0 {
        return;
    }
    let Some(mut pixmap) = PixmapMut::from_bytes(bytes, w as u32, h as u32) else {
        return;
    };
    let paint = PixmapPaint {
        opacity: alpha.clamp(0.0, 1.0) as f32,
        ..Default::default()
    };
    pixmap.draw_pixmap(x, y, img.as_ref(), &paint, Transform::identity(), None);
}

/// Zeroes (makes transparent) a rectangle of an ARGB8888 buffer.
fn clear(bytes: &mut [u8], stride_px: i32, (x, y, w, h): (i32, i32, i32, i32)) {
    for row in y..y + h {
        let start = ((row * stride_px + x) * 4) as usize;
        let end = start + (w * 4) as usize;
        if let Some(s) = bytes.get_mut(start..end) {
            s.fill(0);
        }
    }
}

/// Draws a polyline into an ARGB8888 (little endian: B, G, R, A in memory)
/// buffer. tiny-skia writes R, G, B, A, so red and blue are swapped in the
/// colour instead of converting pixels.
fn stroke(bytes: &mut [u8], (w, h): (i32, i32), pts: &[(f32, f32)], color: Rgba, alpha: f64, width: f32) {
    if pts.len() < 2 || alpha <= 0.0 {
        return;
    }
    let Some(mut pixmap) = PixmapMut::from_bytes(bytes, w as u32, h as u32) else {
        return;
    };
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    for p in &pts[1..] {
        pb.line_to(p.0, p.1);
    }
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint::default();
    let a = (color.3 as f64 * alpha.clamp(0.0, 1.0)).round() as u8;
    paint.set_color(Color::from_rgba8(color.2, color.1, color.0, a));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

impl CompositorHandler for Overlay {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Overlay {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for Overlay {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if self.active.as_ref().is_some_and(|a| &a.layer == layer) {
            self.active = None;
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self.active.as_ref().is_some_and(|a| &a.layer == layer)
            && let Err(e) = self.configure(configure.new_size)
        {
            crate::log!("trail: {e:#}");
            self.active = None;
        }
    }
}

impl ShmHandler for Overlay {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Overlay {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

delegate_registry!(Overlay);
smithay_client_toolkit::delegate_dispatch2!(Overlay);
wayland_client::delegate_noop!(Overlay: ignore WpViewporter);
wayland_client::delegate_noop!(Overlay: ignore WpViewport);
