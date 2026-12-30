use super::*;
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRoundRectRgn, RGN_ERROR, RGN_OR};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Shape {
    rect: RECT,
    radius: i32,
}

/// The room `sync_hwnd_bounds` keeps for the shadow of a tooltip.
const TIP_SHADOW: [f32; 4] = [24., 16., 24., 28.];

/// What the bar reserves past itself, see `Config::bar_height_reserved`.
const BAR_APRON: f32 = 4.;

/// Windows clips drawing and the mouse with the same region. A panel keeps its whole shadow, it is only there while
/// in use. The bar never leaves, so its shadow stops at the 4 px
/// that the bar reserves past itself, where a maximized window begins.
fn shadow_apron(shadow: Shadow) -> [f32; 4] {
    match shadow {
        Shadow::None => [0.; 4],
        Shadow::Small | Shadow::Bar(_) => [8., BAR_APRON, 8., BAR_APRON],
        Shadow::Large => shadow.margin(),
    }
}

impl<A: Clone + PartialEq + 'static> WinInner<A> {
    // Window position stays pinned. Only change the Windows region when the
    // pixel geometry changes, even when content animates on every update.
    pub(super) fn sync_region(&self, st: &mut WinState<A>) {
        if self.framed { return; }
        let edge = st.desktop.as_mut().and_then(|d| {
            let area = st.frames.iter().filter(|f| d.ids.contains(&f.id))
                .map(|f| f.frame.rect).reduce(rect_union)
                .map(|r| self.logical_to_screen_rect(st.origin, st.scale, r));
            d.sync(area.filter(|_| st.visible));
            area
        });
        let mut shapes = Vec::with_capacity(st.frames.len() + st.exiting_frames.len() + 1);
        let mut add = |r: RectF, [left, top, right, bottom]: [f32; 4], radius: f32| {
            let r = RectF { x: r.x - left, y: r.y - top, w: r.w + left + right, h: r.h + top + bottom };
            let mut rect = self.logical_to_screen_rect(st.origin, st.scale, r);
            if top == BAR_APRON {
                // Round like the reserved space does, or the shadow takes one more row than Windows gave the bar.
                rect.top = st.origin.1 + (r.y * st.scale).round() as i32;
                rect.bottom = st.origin.1 + ((r.y + r.h) * st.scale).round() as i32;
            }
            rect.left -= st.hwnd_rect.left;
            rect.top -= st.hwnd_rect.top;
            rect.right -= st.hwnd_rect.left;
            rect.bottom -= st.hwnd_rect.top;
            shapes.push(Shape { rect, radius: (radius * st.scale).round() as i32 });
        };
        let now = Instant::now();
        if st.pages.as_ref().is_some_and(paging::Pages::busy) || st.ghost.is_some() || st.frames.iter().any(|f| f.held.is_some()) {
            // Mouse capture: reserve the drag path once, not at each move.
            let mut rect = st.area;
            rect.left -= st.hwnd_rect.left;
            rect.right -= st.hwnd_rect.left;
            rect.top -= st.hwnd_rect.top;
            rect.bottom -= st.hwnd_rect.top;
            shapes.push(Shape { rect, radius: 0 });
        } else {
            for f in st.frames.iter().chain(&st.exiting_frames) {
                let frame = &f.frame;
                if st.desktop.as_ref().is_some_and(|d| d.ids.contains(&f.id)) || frame.opacity <= 0. { continue; }
                let apron = shadow_apron(frame.shadow);
                let moving = !f.pos_track.is_settled(now) || !f.size_track.is_settled(now);
                let clip = st.desktop.as_ref().and_then(|d| d.clip).filter(|(key, _)| *key == f.id).map(|(_, r)| r);
                let icons = clip.iter().flat_map(|_| f.view.zoomed_bounds(now))
                    .map(|icon| RectF { x: frame.rect.x + icon.x, y: frame.rect.y + icon.y, ..icon });
                let r = clip.unwrap_or(frame.rect);
                if f.exiting_until.is_some() || moving {
                    let (at, p, size) = (frame.rect, f.pos_track.x0, f.size_track.x0);
                    let travel = |r: RectF| {
                        let mut path = r;
                        if moving {
                            path = rect_union(path, RectF {
                                x: p.x / st.scale + r.x - at.x,
                                y: p.y / st.scale + r.y - at.y,
                                w: if r.w == at.w { size.x / st.scale } else { r.w },
                                h: if r.h == at.h { size.y / st.scale } else { r.h },
                            });
                        }
                        if let Some(into) = frame.into.filter(|_| f.exiting_until.is_some()) {
                            path = rect_union(path, RectF { x: into.x + r.x - at.x, y: into.y + r.y - at.y, ..r });
                        }
                        path
                    };
                    for icon in icons { add(travel(icon), [0.; 4], 0.); }
                    add(travel(r), apron, 0.);
                } else {
                    let radius = match frame.shadow {
                        Shadow::Large => 0.,
                        _ => frame.radius.into_iter().fold(f32::INFINITY, f32::min) + apron[1],
                    };
                    for icon in icons { add(icon, [0.; 4], 0.); }
                    add(r, apron, radius);
                    // Fitts: keep the outermost screen pixel above each island.
                    if let Some(strip) = edge {
                        let y = if strip.top == st.origin.1 { strip.top } else { strip.bottom - 1 };
                        add(RectF { y: (y - st.origin.1) as f32 / st.scale, h: 1. / st.scale, ..r }, [0.; 4], 0.);
                    }
                }
            }
            if let Some(tip) = &st.tip_overlay { add(tip.rect, TIP_SHADOW, 0.); }
        }
        if st.region.as_ref() == Some(&shapes) { return; }
        // SAFETY: Windows owns the final region only after a successful call.
        // Intermediate regions belong to this thread and are released immediately.
        unsafe {
            let shape = CreateRectRgn(0, 0, 0, 0);
            if shape.is_invalid() { return; }
            for &Shape { rect: r, radius } in &shapes {
                let part = if radius > 0 {
                    CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, radius * 2, radius * 2)
                } else {
                    CreateRectRgn(r.left, r.top, r.right, r.bottom)
                };
                let joined = !part.is_invalid() && CombineRgn(Some(shape), Some(shape), Some(part), RGN_OR) != RGN_ERROR;
                let _ = DeleteObject(part.into());
                if !joined {
                    // Out of GDI handles: keep the old region and try again on the next change.
                    let _ = DeleteObject(shape.into());
                    return;
                }
            }
            #[cfg(test)]
            { st.region_calls += 1; }
            if SetWindowRgn(self.hwnd, Some(shape), false) == 0 {
                let _ = DeleteObject(shape.into());
            } else {
                st.region = Some(shapes);
            }
        }
    }
}

pub(super) struct DesktopStrip {
    hwnd: HWND,
    ids: [Key; 3],
    bounds: Option<RECT>,
    clip: Option<(Key, RectF)>,
}

impl Drop for DesktopStrip {
    fn drop(&mut self) {
        // SAFETY: Created on this UI thread, never shared with another owner.
        unsafe { let _ = DestroyWindow(self.hwnd); }
    }
}

impl DesktopStrip {
    pub(super) fn edge_y<A>(&self, st: &WinState<A>, x: f32, y: f32) -> f32 {
        let Some(r) = self.bounds else { return y };
        let at = (y * st.scale).round() as i32 + st.origin.1;
        if at != (if r.top == st.origin.1 { r.top } else { r.bottom - 1 }) { return y; }
        st.frames.iter().filter(|f| !self.ids.contains(&f.id))
            .map(|f| f.frame.rect).find(|r| x >= r.x && x < r.x + r.w)
            .map_or(y, |r| r.y + r.h * 0.5)
    }

    pub(super) fn sync(&mut self, bounds: Option<RECT>) {
        if self.bounds == bounds { return; }
        self.bounds = bounds;
        // SAFETY: The strip has no owner or topmost style. Apps above it get
        // real clicks even while moving, with no polling of their bounds.
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{HWND_BOTTOM, SWP_SHOWWINDOW};
            if let Some(r) = bounds {
                let _ = SetWindowPos(self.hwnd, Some(HWND_BOTTOM), r.left, r.top,
                    r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}

impl<A: Clone + PartialEq + 'static> Win<A> {
    /// Keep layout space for magnification without intercepting clicks above idle icons.
    pub fn clip_to_cluster(&self, clip: Option<(Key, RectF)>) {
        if let Some(d) = &mut self.inner.state.borrow_mut().desktop { d.clip = clip; }
    }

    /// Route empty-space gestures through a non-activating window below apps.
    /// It needs neither a Composition target nor a backing bitmap.
    pub fn desktop_strip(&self, ids: [Key; 3]) -> windows::core::Result<()> {
        let weak = Rc::downgrade(&self.inner);
        let dispatch = Rc::new(WndDispatch {
            target: None,
            handle: Box::new(move |hwnd, msg, wp, lp| {
                let inner = weak.upgrade()?;
                let gesture = match msg {
                    WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
                    WM_ERASEBKGND => return Some(LRESULT(1)),
                    WM_MOUSEWHEEL => return inner.on_msg(inner.hwnd, msg, wp, lp),
                    WM_RBUTTONUP => Gesture::Right,
                    WM_MBUTTONUP => Gesture::Middle,
                    WM_LBUTTONDBLCLK => Gesture::Double,
                    WM_LBUTTONUP => Gesture::Click,
                    _ => return None,
                };
                let mut point = [windows::Win32::Foundation::POINT {
                    x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32,
                }];
                // SAFETY: Both HWNDs and the point are valid during dispatch.
                unsafe { windows::Win32::Graphics::Gdi::MapWindowPoints(Some(hwnd), Some(inner.hwnd), &mut point); }
                let (x, y) = (point[0].x, point[0].y);
                {
                    let mut st = inner.state.borrow_mut();
                    st.pointer = inner.client_to_logical(&st, x, y);
                    st.hovered_frame = inner.find_frame_at(&st, st.pointer.0, st.pointer.1).map(|f| f.id);
                }
                inner.emit(inner.handle_button_action(x, y, gesture));
                Some(LRESULT(0))
            }),
        });
        // SAFETY: Same registered class and dispatch lifetime as the visual host.
        let hwnd = unsafe {
            let hwnd = CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW,
                HOST_CLASS, None, WS_POPUP, 0, 0, 1, 1, None, None, None, None)?;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Rc::into_raw(dispatch) as isize);
            hwnd
        };
        self.inner.state.borrow_mut().desktop = Some(DesktopStrip { hwnd, ids, bounds: None, clip: None });
        Ok(())
    }
}
