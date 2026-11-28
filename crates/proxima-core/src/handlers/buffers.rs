//! `zwp_linux_dmabuf_v1` (GPU buffers) and `wp_viewporter` (buffer scaling).

use smithay::{
    backend::allocator::dmabuf::Dmabuf,
    wayland::dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
};

use crate::{Proxima, backend::import_dmabuf};

impl DmabufHandler for Proxima {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    /// A client wants to use a dmabuf. Check now that the GPU can actually
    /// read it, so a bad buffer fails here (the client is told and can fall
    /// back) instead of later in the middle of rendering.
    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if import_dmabuf(self.backend.renderer(), &dmabuf) {
            if let Err(err) = notifier.successful::<Proxima>() {
                tracing::debug!(?err, "client went away during dmabuf import");
            }
        } else {
            notifier.failed();
        }
    }
}

// wp_viewporter needs no handler: Smithay records each surface's viewport
// (source crop and destination size) and the renderer applies it.
