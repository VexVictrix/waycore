//! The wlroots screencopy protocol. Captures are rendered offscreen so they
//! include the whole desktop, even when a surface is scanned out directly.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
type History = Arc<Mutex<HashMap<String, Vec<u8>>>>;
use crate::Waycore;
use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_shm},
        },
    },
    utils::{Physical, Rectangle},
    wayland::{Dispatch2, GlobalDispatch2, shm::with_buffer_contents_mut},
};

pub struct ManagerGlobal;
pub struct ManagerData(History);
pub struct FrameData {
    output: Option<Output>,
    region: Rectangle<i32, Physical>,
    cursor: bool,
    used: AtomicBool,
    history: History,
}
pub struct PendingCapture {
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    pub output: Output,
    pub region: Rectangle<i32, Physical>,
    pub cursor: bool,
    pub damage: bool,
    history: History,
}

pub fn init(dh: &DisplayHandle) {
    dh.create_global::<Waycore, ZwlrScreencopyManagerV1, _>(3, ManagerGlobal);
}

impl GlobalDispatch2<ZwlrScreencopyManagerV1, Waycore> for ManagerGlobal {
    fn bind(
        &self,
        _: &mut Waycore,
        _: &DisplayHandle,
        _: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        init: &mut DataInit<'_, Waycore>,
    ) {
        init.init(resource, ManagerData(Arc::new(Mutex::new(HashMap::new()))));
    }
}

impl Dispatch2<ZwlrScreencopyManagerV1, Waycore> for ManagerData {
    fn request(
        &self,
        state: &mut Waycore,
        _: &Client,
        _: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Waycore>,
    ) {
        use zwlr_screencopy_manager_v1::Request;
        let (frame, cursor, output, region) = match request {
            Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => (frame, overlay_cursor != 0, output, None),
            Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => (frame, overlay_cursor != 0, output, Some((x, y, width, height))),
            _ => return,
        };
        let output = Output::from_resource(&output).filter(|o| state.space.outputs().any(|v| v == o));
        let rect = output.as_ref().and_then(|o| {
            let mode = o.current_mode()?;
            let size = o.current_transform().transform_size(mode.size);
            let bounds = Rectangle::<i32, Physical>::from_size(size);
            if let Some((x, y, w, h)) = region {
                if w <= 0 || h <= 0 {
                    return None;
                }
                let scale = o.current_scale().fractional_scale();
                let x1 = (x as f64 * scale).round() as i32;
                let y1 = (y as f64 * scale).round() as i32;
                let x2 = ((x as f64 + w as f64) * scale).round() as i32;
                let y2 = ((y as f64 + h as f64) * scale).round() as i32;
                let x1 = x1.clamp(0, size.w);
                let y1 = y1.clamp(0, size.h);
                let x2 = x2.clamp(0, size.w);
                let y2 = y2.clamp(0, size.h);
                if x2 <= x1 || y2 <= y1 {
                    return None;
                }
                Some(Rectangle::new((x1, y1).into(), (x2 - x1, y2 - y1).into()))
            } else {
                Some(bounds)
            }
        });
        let data = FrameData {
            output,
            region: rect.unwrap_or_default(),
            cursor,
            used: AtomicBool::new(false),
            history: self.0.clone(),
        };
        let frame = init.init(frame, data);
        if let Some(rect) = rect {
            if let Some(stride) = rect.size.w.checked_mul(4) {
                frame.buffer(
                    wl_shm::Format::Xrgb8888,
                    rect.size.w as u32,
                    rect.size.h as u32,
                    stride as u32,
                );
                if frame.version() >= 3 {
                    frame.buffer_done();
                }
                return;
            }
        }
        frame.failed();
    }
}

impl Dispatch2<ZwlrScreencopyFrameV1, Waycore> for FrameData {
    fn request(
        &self,
        state: &mut Waycore,
        _: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Waycore>,
    ) {
        use zwlr_screencopy_frame_v1::{Error, Request};
        let (buffer, damage) = match request {
            Request::Copy { buffer } => (buffer, false),
            Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        if self.used.swap(true, Ordering::Relaxed) {
            frame.post_error(Error::AlreadyUsed, "frame already used");
            return;
        }
        let valid = with_buffer_contents_mut(&buffer, |_, len, data| {
            data.format == wl_shm::Format::Xrgb8888
                && data.width == self.region.size.w
                && data.height == self.region.size.h
                && data.stride == self.region.size.w.saturating_mul(4)
                && data.offset >= 0
                && (data.offset as usize)
                    .checked_add((data.stride as usize).saturating_mul(data.height as usize))
                    .is_some_and(|end| end <= len)
        })
        .unwrap_or(false);
        if !valid {
            frame.post_error(Error::InvalidBuffer, "invalid screencopy buffer");
            return;
        }
        let Some(output) = &self.output else {
            frame.failed();
            return;
        };
        state.screencopy_requests.push(PendingCapture {
            frame: frame.clone(),
            buffer,
            output: output.clone(),
            region: self.region,
            cursor: self.cursor,
            damage,
            history: self.history.clone(),
        });
        state.queue_redraw();
    }
    fn destroyed(
        &self,
        state: &mut Waycore,
        _: smithay::reexports::wayland_server::backend::ClientId,
        frame: &ZwlrScreencopyFrameV1,
    ) {
        state
            .screencopy_requests
            .retain(|request| &request.frame != frame);
    }
}

/// Complete requests for this output. Compare with this manager’s last capture
/// so damage requests wait for a real pixel change; changed frames report the
/// whole region as a conservative damage rectangle.
pub fn process<R>(
    output: &Output,
    pending: &mut Vec<PendingCapture>,
    renderer: &mut R,
    elements: &[crate::rendering::frame::WaycoreRenderElement<R>],
    cursor_count: usize,
    size: smithay::utils::Size<i32, Physical>,
    scale: smithay::utils::Scale<f64>,
    now: std::time::Duration,
) where
    R: crate::rendering::frame::WaycoreRenderer
        + smithay::backend::renderer::Offscreen<smithay::backend::renderer::gles::GlesTexture>
        + smithay::backend::renderer::Bind<smithay::backend::renderer::gles::GlesTexture>
        + smithay::backend::renderer::ExportMem,
{
    let mut rest = Vec::new();
    for request in pending.drain(..) {
        if !request.frame.is_alive() {
            continue;
        }
        if !request.buffer.is_alive() {
            request.frame.failed();
            continue;
        }
        if &request.output != output {
            rest.push(request);
            continue;
        }
        if request.region.loc.x + request.region.size.w > size.w
            || request.region.loc.y + request.region.size.h > size.h
        {
            request.frame.failed();
            continue;
        }
        let elements = if request.cursor {
            elements
        } else {
            &elements[cursor_count..]
        };
        match crate::rendering::frame::capture_screencopy::<_, smithay::backend::renderer::gles::GlesTexture>(
            renderer, elements, size, scale, &request,
        ) {
            Ok(pixels) => {
                let key = format!("{}:{:?}:{}", output.name(), request.region, request.cursor);
                let mut history = request.history.lock().unwrap_or_else(|e| e.into_inner());
                if request.damage && history.get(&key) == Some(&pixels) {
                    drop(history);
                    rest.push(request);
                    continue;
                }
                if history.len() >= 16 && !history.contains_key(&key) {
                    history.clear();
                }
                history.insert(key, pixels);
                drop(history);
                request.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
                if request.damage {
                    request
                        .frame
                        .damage(0, 0, request.region.size.w as u32, request.region.size.h as u32);
                }
                let secs = now.as_secs();
                request
                    .frame
                    .ready((secs >> 32) as u32, secs as u32, now.subsec_nanos());
            }
            Err(err) => {
                tracing::warn!(?err, "screencopy failed");
                request.frame.failed();
            }
        }
    }
    *pending = rest;
}
