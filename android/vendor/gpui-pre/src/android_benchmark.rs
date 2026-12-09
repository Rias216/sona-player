use crate::{Bounds, ElementId, Pixels};
use std::{
    cell::RefCell,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

/// Graphics options available to the isolated benchmark app.
#[derive(Default)]
pub struct GraphicsOptions {
    /// Restrict adapter selection to GLES or Vulkan for a controlled comparison.
    pub backend: Option<String>,
    /// Request a swapchain present mode.
    pub present_mode: Option<String>,
}

static GRAPHICS: OnceLock<GraphicsOptions> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);
static REQUEST: Mutex<Option<ElementId>> = Mutex::new(None);
static RESPONSE: Mutex<Option<Option<Bounds<Pixels>>>> = Mutex::new(None);
thread_local! {
    static TARGET: RefCell<Option<(ElementId, Option<Bounds<Pixels>>)>> = const { RefCell::new(None) };
}

/// Set graphics overrides before the first window attaches a surface.
pub fn set_graphics(options: GraphicsOptions) {
    let _ = GRAPHICS.set(options);
}

/// Read process-wide benchmark graphics overrides.
pub fn graphics() -> &'static GraphicsOptions {
    GRAPHICS.get_or_init(GraphicsOptions::default)
}

/// Request the visible bounds of an identified element on the next draw.
pub fn request_target(id: ElementId) {
    *RESPONSE.lock().unwrap() = None;
    *REQUEST.lock().unwrap() = Some(id);
    PENDING.store(true, Ordering::Release);
}

/// Return the completed lookup. The inner option is empty if the element was hidden or absent.
pub fn target() -> Option<Option<Bounds<Pixels>>> {
    *RESPONSE.lock().unwrap()
}

pub(crate) struct TargetCapture;

impl TargetCapture {
    pub(crate) fn begin() -> Self {
        if PENDING.swap(false, Ordering::AcqRel) {
            TARGET.with(|slot| {
                *slot.borrow_mut() = REQUEST.lock().unwrap().take().map(|id| (id, None))
            });
        }
        Self
    }

    pub(crate) fn visit(id: &ElementId, bounds: Bounds<Pixels>, mask: Bounds<Pixels>) {
        TARGET.with(|slot| {
            if let Some((target, found)) = slot.borrow_mut().as_mut()
                && id == target
            {
                let visible = bounds.intersect(&mask);
                if visible.size.width > crate::px(0.) && visible.size.height > crate::px(0.) {
                    *found = Some(visible);
                }
            }
        });
    }
}

impl Drop for TargetCapture {
    fn drop(&mut self) {
        if let Some((_, found)) = TARGET.with(|slot| slot.borrow_mut().take()) {
            *RESPONSE.lock().unwrap() = Some(found);
        }
    }
}
