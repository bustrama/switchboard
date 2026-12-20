//! The taskbar pill: a small always-on-top layered window next to the notification area that shows
//! the active microphone. Drawn in software (signed-distance shapes plus GDI text used as an
//! alpha mask) so it is crisp at any DPI and needs no graphics library.

use std::sync::OnceLock;

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::{
            ANTIALIASED_QUALITY, AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
            CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
            DeleteDC, DeleteObject, FF_DONTCARE, FW_NORMAL, GetDC, GetTextExtentPoint32W, HGDIOBJ, OUT_DEFAULT_PRECIS,
            ReleaseDC, SelectObject, SetBkColor, SetTextColor, TextOutW,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForWindow,
            Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent},
            Shell::{QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, EnumChildWindows, FindWindowExW, FindWindowW, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsWindowVisible, IDC_ARROW,
                LoadCursorW, RegisterClassW, RegisterWindowMessageW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
                SetWindowPos, ShowWindow, SW_HIDE, ULW_ALPHA, UpdateLayeredWindow, WM_LBUTTONUP,
                WM_MOUSEMOVE, WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{PCWSTR, w},
};

#[derive(Clone, Copy, Debug)]
pub enum WidgetEvent {
    HoverStart,
    HoverEnd,
    Click,
    RightClick,
}

const WM_MOUSELEAVE: u32 = 0x02A3;
static CALLBACK: OnceLock<Box<dyn Fn(WidgetEvent) + Send + Sync>> = OnceLock::new();
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

#[derive(Clone, PartialEq, Debug)]
pub struct PillState {
    pub text: String,
    pub dot: [u8; 3],
    pub muted: bool,
}

pub struct Widget {
    hwnd: HWND,
    last: Option<PillState>,
    size: (i32, i32),
    pos: (i32, i32),
    shown: bool,
    topmost_at: std::time::Instant,
}

// ---- tiny software rasteriser -------------------------------------------------------------

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// Signed distance to a rounded rectangle centred at (cx, cy) with half-size (hw, hh).
fn sd_rrect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

fn sd_seg(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let (pax, pay, bax, bay) = (px - ax, py - ay, bx - ax, by - ay);
    let h = clamp01((pax * bax + pay * bay) / (bax * bax + bay * bay));
    ((pax - bax * h).powi(2) + (pay - bay * h).powi(2)).sqrt()
}

/// Straight-alpha colour over a premultiplied destination pixel.
fn blend(dst: &mut [f32; 4], rgb: [f32; 3], a: f32) {
    let a = clamp01(a);
    for i in 0..3 {
        dst[i] = rgb[i] * a + dst[i] * (1.0 - a);
    }
    dst[3] = a + dst[3] * (1.0 - a);
}

struct Canvas {
    w: i32,
    h: i32,
    px: Vec<[f32; 4]>, // premultiplied RGBA, 0..1
}

impl Canvas {
    fn new(w: i32, h: i32) -> Self {
        Self { w, h, px: vec![[0.0; 4]; (w * h) as usize] }
    }
    fn paint(&mut self, rgb: [u8; 3], f: impl Fn(f32, f32) -> f32) {
        let c = [rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0];
        for y in 0..self.h {
            for x in 0..self.w {
                let cov = f(x as f32 + 0.5, y as f32 + 0.5);
                if cov > 0.0 {
                    blend(&mut self.px[(y * self.w + x) as usize], c, cov);
                }
            }
        }
    }
}

/// Rendered text as an 8-bit coverage mask (GDI grayscale antialiasing), plus its size.
fn text_mask(text: &str, px_height: i32) -> (Vec<u8>, i32, i32) {
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let face: Vec<u16> = "Segoe UI Variable Text\0".encode_utf16().collect();
        let font = CreateFontW(
            -px_height, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY, FF_DONTCARE.0 as u32, PCWSTR(face.as_ptr()),
        );
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        let (tw, th) = (sz.cx.max(1) + 2, sz.cy.max(1));
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tw,
                biHeight: -th,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
        let old_bm = SelectObject(dc, HGDIOBJ(dib.0));
        SetBkColor(dc, COLORREF(0));
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let _ = TextOutW(dc, 1, 0, &wide);
        let mut mask = vec![0u8; (tw * th) as usize];
        if !bits.is_null() {
            let src = std::slice::from_raw_parts(bits as *const u8, (tw * th * 4) as usize);
            for i in 0..(tw * th) as usize {
                mask[i] = src[i * 4 + 1]; // green channel = luminance of white-on-black text
            }
        }
        SelectObject(dc, old_bm);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        (mask, tw, th)
    }
}

/// Draw the whole pill; returns (premultiplied BGRA bytes, width, height).
fn render(state: &PillState, scale: f32) -> (Vec<u8>, i32, i32) {
    let s = scale;
    let h = (34.0 * s).round() as i32;
    let font_px = (13.0 * s).round() as i32;
    let (mask, tw, th) = text_mask(&state.text, font_px);
    let left_pad = 10.0 * s;
    let dot_d = 9.0 * s;
    let icon_w = 16.0 * s;
    let gap = 8.0 * s;
    let right_pad = 12.0 * s;
    let w = (left_pad + dot_d + gap + icon_w + gap + tw as f32 + right_pad).ceil() as i32;
    let mut cv = Canvas::new(w, h);
    let (hf, wf) = (h as f32, w as f32);

    let (fill, border, text_rgb, icon_rgb) = if state.muted {
        ([0x3a, 0x24, 0x27], [0x7a, 0x3a, 0x40], [0xff, 0xd1, 0xd1], [0xff, 0xb3, 0xb3])
    } else {
        ([0x2a, 0x2e, 0x34], [0x3a, 0x3f, 0x46], [0xe8, 0xea, 0xed], [0xe8, 0xea, 0xed])
    };
    let r = hf / 2.0;
    cv.paint(border, |x, y| clamp01(0.5 - sd_rrect(x, y, wf / 2.0, hf / 2.0, wf / 2.0, hf / 2.0, r)));
    let bw = s.max(1.0);
    cv.paint(fill, |x, y| clamp01(0.5 - sd_rrect(x, y, wf / 2.0, hf / 2.0, wf / 2.0 - bw, hf / 2.0 - bw, r - bw)));

    // status dot
    let dcx = left_pad + dot_d / 2.0;
    cv.paint(state.dot, |x, y| clamp01(dot_d / 2.0 + 0.5 - ((x - dcx).powi(2) + (y - hf / 2.0).powi(2)).sqrt()));

    // microphone icon (24-unit icon grid scaled to icon_w)
    let ix = left_pad + dot_d + gap;
    let u = icon_w / 24.0;
    let (cx, cy) = (ix + icon_w / 2.0, hf / 2.0);
    let stroke = 2.0 * u;
    cv.paint(icon_rgb, |x, y| {
        let mut d = (sd_rrect(x, y, cx, cy - 4.5 * u, 3.0 * u, 5.5 * u, 3.0 * u)).abs() - stroke / 2.0;
        // stand: lower half of a ring of radius 7 around (cx, cy - 1u)
        let (dx, dy) = (x - cx, y - (cy - 1.0 * u));
        if dy >= 0.0 {
            d = d.min(((dx * dx + dy * dy).sqrt() - 7.0 * u).abs() - stroke / 2.0);
        }
        d = d.min(sd_seg(x, y, cx, cy + 6.0 * u, cx, cy + 9.0 * u) - stroke / 2.0);
        if state.muted {
            d = d.min(sd_seg(x, y, cx - 9.0 * u, cy - 9.0 * u, cx + 9.0 * u, cy + 9.0 * u) - stroke / 2.0);
        }
        clamp01(0.5 - d)
    });

    // text from the mask
    let tx = (ix + icon_w + gap).round() as i32 - 1;
    let ty = ((hf - th as f32) / 2.0).round() as i32;
    let tc = [text_rgb[0] as f32 / 255.0, text_rgb[1] as f32 / 255.0, text_rgb[2] as f32 / 255.0];
    for my in 0..th {
        for mx in 0..tw {
            let a = mask[(my * tw + mx) as usize] as f32 / 255.0;
            let (x, y) = (tx + mx, ty + my);
            if a > 0.0 && x >= 0 && y >= 0 && x < w && y < h {
                blend(&mut cv.px[(y * w + x) as usize], tc, a);
            }
        }
    }

    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for p in &cv.px {
        // already premultiplied by `blend` accumulation of colour * alpha
        out.extend_from_slice(&[(p[2] * 255.0 + 0.5) as u8, (p[1] * 255.0 + 0.5) as u8, (p[0] * 255.0 + 0.5) as u8, (p[3] * 255.0 + 0.5) as u8]);
    }
    (out, w, h)
}

// ---- window -----------------------------------------------------------------------------

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let send = |e: WidgetEvent| {
        if let Some(cb) = CALLBACK.get() {
            cb(e);
        }
    };
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut t) };
            send(WidgetEvent::HoverStart);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            send(WidgetEvent::HoverEnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            send(WidgetEvent::Click);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            send(WidgetEvent::RightClick);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

struct Tray {
    rect: RECT,
    dpi: u32,
    /// Windows other apps (BatteryHub, say) have placed inside the taskbar; the pill keeps clear of them.
    obstacles: Vec<RECT>,
}

fn tray() -> Option<Tray> {
    unsafe {
        let bar = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).ok()?;
        let notify = FindWindowExW(Some(bar), None, w!("TrayNotifyWnd"), PCWSTR::null()).ok()?;
        let mut r = RECT::default();
        GetWindowRect(notify, &mut r).ok()?;
        let mut bar_r = RECT::default();
        GetWindowRect(bar, &mut bar_r).ok()?;
        // Only horizontal taskbars (top or bottom) are supported.
        if (r.right - r.left) <= 0 || (bar_r.right - bar_r.left) < (bar_r.bottom - bar_r.top) {
            return None;
        }
        Some(Tray { rect: r, dpi: GetDpiForWindow(bar).max(96), obstacles: foreign_children(bar) })
    }
}

struct Collect {
    explorer_pid: u32,
    out: Vec<RECT>,
}

unsafe extern "system" fn collect_child(h: HWND, lp: LPARAM) -> windows::core::BOOL {
    let c = unsafe { &mut *(lp.0 as *mut Collect) };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid != c.explorer_pid && pid != std::process::id() && unsafe { IsWindowVisible(h) }.as_bool() {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(h, &mut r) }.is_ok() && r.right > r.left && r.bottom > r.top {
            c.out.push(r);
        }
    }
    true.into()
}

/// Visible taskbar children that belong to other apps than the shell.
fn foreign_children(bar: HWND) -> Vec<RECT> {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(bar, Some(&mut pid)) };
    let mut c = Collect { explorer_pid: pid, out: Vec::new() };
    unsafe {
        let _ = EnumChildWindows(Some(bar), Some(collect_child), LPARAM(&mut c as *mut Collect as isize));
    }
    c.out
}

fn fullscreen_app_running() -> bool {
    unsafe {
        match SHQueryUserNotificationState() {
            Ok(s) => s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE,
            Err(_) => false,
        }
    }
}

impl Widget {
    pub fn new(cb: impl Fn(WidgetEvent) + Send + Sync + 'static) -> Option<Self> {
        let _ = CALLBACK.set(Box::new(cb));
        unsafe {
            let hinst = GetModuleHandleW(None).ok()?;
            let class = w!("SwitchboardPill");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Switchboard"),
                WS_POPUP,
                0, 0, 10, 10,
                None, None, Some(hinst.into()), None,
            )
            .ok()?;
            let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            Some(Self { hwnd, last: None, size: (0, 0), pos: (i32::MIN, i32::MIN), shown: false, topmost_at: std::time::Instant::now() })
        }
    }

    /// Redraw if the content changed, then (re)position next to the notification area.
    pub fn update(&mut self, state: Option<&PillState>) {
        let Some(state) = state else {
            self.hide();
            return;
        };
        let Some(tray) = tray() else {
            self.hide();
            return;
        };
        if fullscreen_app_running() {
            self.hide();
            return;
        }
        let scale = tray.dpi as f32 / 96.0;
        if self.last.as_ref() != Some(state) || !self.shown {
            let (bgra, w, h) = render(state, scale);
            self.size = (w, h);
            self.present(&bgra, w, h, &tray);
            self.last = Some(state.clone());
            self.shown = true;
            self.topmost_at = std::time::Instant::now();
        } else {
            // Unchanged content: touch the window only when it must move, or now and then to stay
            // above the taskbar (which raises itself). No show/hide, so nothing flashes.
            let (x, y) = self.position(&tray);
            if (x, y) != self.pos {
                self.pos = (x, y);
                unsafe {
                    let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                }
                self.topmost_at = std::time::Instant::now();
            } else if self.topmost_at.elapsed().as_secs() >= 3 {
                unsafe {
                    let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                self.topmost_at = std::time::Instant::now();
            }
        }
    }
    fn position(&self, tray: &Tray) -> (i32, i32) {
        let gap = (8.0 * tray.dpi as f32 / 96.0) as i32;
        let mut x = tray.rect.left - self.size.0 - gap;
        // Slide left past anything another app has put where the pill would sit.
        let mut obstacles = tray.obstacles.clone();
        obstacles.sort_by_key(|o| std::cmp::Reverse(o.right));
        for o in &obstacles {
            if x < o.right + gap && x + self.size.0 + gap > o.left {
                x = o.left - self.size.0 - gap;
            }
        }
        let y = tray.rect.top + ((tray.rect.bottom - tray.rect.top) - self.size.1) / 2;
        (x, y)
    }

    fn present(&mut self, bgra: &[u8], w: i32, h: i32, tray: &Tray) {
        unsafe {
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            if let Ok(dib) = CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                if !bits.is_null() {
                    std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
                }
                let old = SelectObject(dc, HGDIOBJ(dib.0));
                let (x, y) = self.position(tray);
                self.pos = (x, y);
                let pt = POINT { x, y };
                let sz = SIZE { cx: w, cy: h };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
                let _ = UpdateLayeredWindow(self.hwnd, Some(screen), Some(&pt), Some(&sz), Some(dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
                let flags = if self.shown { SWP_NOSIZE | SWP_NOACTIVATE } else { SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW };
                let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), x, y, 0, 0, flags);
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(dib.0));
            }
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
        }
    }

    pub fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    /// Screen rectangle of the pill (for anchoring popups).
    pub fn rect(&self) -> Option<RECT> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut r).ok()? };
        Some(r)
    }
}
