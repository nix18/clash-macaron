//! Shared low-level Objective-C, AppKit, CoreGraphics, and CoreText bindings for macOS.
//!
//! Zero external crate dependencies; targets macOS 11.0+ on both Apple Silicon (`aarch64`) and
//! Intel (`x86_64`). Used by `macos_tray_runner`, `macos_capsule`, and `macos_desktop_widget`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

#[cfg(target_arch = "aarch64")]
pub(crate) type ObjcBool = bool;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) type ObjcBool = i8;

#[cfg(target_arch = "aarch64")]
pub(crate) const OBJC_YES: ObjcBool = true;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) const OBJC_YES: ObjcBool = 1;

#[cfg(target_arch = "aarch64")]
pub(crate) const OBJC_NO: ObjcBool = false;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) const OBJC_NO: ObjcBool = 0;

pub(crate) const NS_UTF8_STRING_ENCODING: usize = 4;
pub(crate) const NS_BACKING_STORE_BUFFERED: usize = 2;
pub(crate) const NS_WINDOW_STYLE_MASK_BORDERLESS: usize = 0;
pub(crate) const NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL: usize = 1 << 7;
pub(crate) const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
pub(crate) const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
pub(crate) const NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE: usize = 1 << 6;

pub(crate) const K_CG_DESKTOP_ICON_WINDOW_LEVEL_KEY: i32 = 18;
pub(crate) const K_CG_FLOATING_WINDOW_LEVEL_KEY: i32 = 5;

const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_CG_BITMAP_BYTE_ORDER_DEFAULT: u32 = 0;
const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CT_LINE_TRUNCATION_END: u32 = 1;
const K_CT_FONT_UI_USER_FIXED_PITCH: u32 = 1;
const K_CT_FONT_UI_SYSTEM: u32 = 2;
const K_CT_FONT_UI_EMPHASIZED_SYSTEM: u32 = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NSPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NSSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct NSRect {
    pub origin: NSPoint,
    pub size: NSSize,
}

impl NSRect {
    #[inline]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self {
            origin: NSPoint { x, y },
            size: NSSize {
                width: w,
                height: h,
            },
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct CGAffineTransform {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(crate) struct CFRange {
    pub location: isize,
    pub length: isize,
}

#[repr(C)]
pub(crate) struct DispatchObject {
    _private: [u8; 0],
}

#[link(name = "objc", kind = "dylib")]
extern "C" {
    pub(crate) fn objc_getClass(name: *const c_char) -> *mut c_void;
    pub(crate) fn objc_lookUpClass(name: *const c_char) -> *mut c_void;
    pub(crate) fn objc_allocateClassPair(
        superclass: *mut c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    pub(crate) fn objc_registerClassPair(cls: *mut c_void);
    pub(crate) fn objc_getProtocol(name: *const c_char) -> *mut c_void;
    pub(crate) fn class_addProtocol(cls: *mut c_void, protocol: *mut c_void) -> ObjcBool;
    pub(crate) fn class_addMethod(
        cls: *mut c_void,
        sel: *const c_void,
        imp: *mut c_void,
        types: *const c_char,
    ) -> ObjcBool;
    pub(crate) fn sel_registerName(name: *const c_char) -> *const c_void;
    pub(crate) fn objc_autoreleasePoolPush() -> *mut c_void;
    pub(crate) fn objc_autoreleasePoolPop(pool: *mut c_void);
    pub(crate) fn objc_msgSend();
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn objc_msgSend_stret();
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

#[link(name = "Foundation", kind = "framework")]
extern "C" {}

#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRelease(cf: *const c_void);
    fn CFRetain(cf: *const c_void) -> *const c_void;
    fn CFStringCreateWithBytes(
        alloc: *const c_void,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> *mut c_void;
    fn CFDictionaryCreate(
        alloc: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *mut c_void;
    fn CFAttributedStringCreate(
        alloc: *const c_void,
        str_ref: *const c_void,
        attributes: *const c_void,
    ) -> *mut c_void;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    pub(crate) fn CGWindowLevelForKey(key: i32) -> i32;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGColorCreate(space: *mut c_void, components: *const f64) -> *mut c_void;
    fn CGColorRelease(color: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGBitmapContextCreateImage(context: *mut c_void) -> *mut c_void;
    fn CGContextRelease(context: *mut c_void);
    fn CGImageRelease(image: *mut c_void);
    fn CGContextSaveGState(context: *mut c_void);
    fn CGContextRestoreGState(context: *mut c_void);
    fn CGContextScaleCTM(context: *mut c_void, sx: f64, sy: f64);
    fn CGContextTranslateCTM(context: *mut c_void, tx: f64, ty: f64);
    fn CGContextSetShouldAntialias(context: *mut c_void, should_antialias: bool);
    fn CGContextSetAllowsAntialiasing(context: *mut c_void, allows_antialiasing: bool);
    fn CGContextSetRGBFillColor(context: *mut c_void, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetRGBStrokeColor(context: *mut c_void, r: f64, g: f64, b: f64, a: f64);
    fn CGContextSetLineWidth(context: *mut c_void, width: f64);
    fn CGContextSetLineCap(context: *mut c_void, cap: i32);
    fn CGContextSetLineJoin(context: *mut c_void, join: i32);
    fn CGContextClearRect(context: *mut c_void, rect: NSRect);
    fn CGContextFillEllipseInRect(context: *mut c_void, rect: NSRect);
    fn CGContextStrokeEllipseInRect(context: *mut c_void, rect: NSRect);
    fn CGContextBeginPath(context: *mut c_void);
    fn CGContextMoveToPoint(context: *mut c_void, x: f64, y: f64);
    fn CGContextAddLineToPoint(context: *mut c_void, x: f64, y: f64);
    fn CGContextClosePath(context: *mut c_void);
    fn CGContextAddPath(context: *mut c_void, path: *const c_void);
    fn CGContextFillPath(context: *mut c_void);
    fn CGContextStrokePath(context: *mut c_void);
    fn CGContextClip(context: *mut c_void);
    fn CGContextClipToRect(context: *mut c_void, rect: NSRect);
    fn CGContextSetTextMatrix(context: *mut c_void, t: CGAffineTransform);
    fn CGContextSetTextPosition(context: *mut c_void, x: f64, y: f64);
    fn CGPathCreateWithRoundedRect(
        rect: NSRect,
        corner_width: f64,
        corner_height: f64,
        transform: *const CGAffineTransform,
    ) -> *mut c_void;
    fn CGPathRelease(path: *mut c_void);
}

#[link(name = "CoreText", kind = "framework")]
extern "C" {
    static kCTFontAttributeName: *const c_void;
    static kCTForegroundColorAttributeName: *const c_void;
    fn CTFontCreateUIFontForLanguage(
        ui_type: u32,
        size: f64,
        language: *const c_void,
    ) -> *mut c_void;
    fn CTFontCreateWithName(
        name: *const c_void,
        size: f64,
        matrix: *const CGAffineTransform,
    ) -> *mut c_void;
    fn CTLineCreateWithAttributedString(attr_string: *const c_void) -> *mut c_void;
    fn CTLineCreateTruncatedLine(
        line: *const c_void,
        width: f64,
        truncation_type: u32,
        truncation_token: *const c_void,
    ) -> *mut c_void;
    fn CTLineGetTypographicBounds(
        line: *const c_void,
        ascent: *mut f64,
        descent: *mut f64,
        leading: *mut f64,
    ) -> f64;
    fn CTLineDraw(line: *const c_void, context: *mut c_void);
}

#[link(name = "System", kind = "dylib")]
extern "C" {
    pub(crate) static _dispatch_main_q: DispatchObject;
    pub(crate) fn pthread_main_np() -> c_int;
    pub(crate) fn dispatch_async_f(
        queue: *mut c_void,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

pub(crate) type MsgSend0 = unsafe extern "C" fn(*mut c_void, *const c_void) -> *mut c_void;
pub(crate) type MsgSend0Void = unsafe extern "C" fn(*mut c_void, *const c_void);
pub(crate) type MsgSend0Bool = unsafe extern "C" fn(*mut c_void, *const c_void) -> ObjcBool;
pub(crate) type MsgSend0Isize = unsafe extern "C" fn(*mut c_void, *const c_void) -> isize;
pub(crate) type MsgSend0Usize = unsafe extern "C" fn(*mut c_void, *const c_void) -> usize;
pub(crate) type MsgSend0F64 = unsafe extern "C" fn(*mut c_void, *const c_void) -> f64;
pub(crate) type MsgSend0Point = unsafe extern "C" fn(*mut c_void, *const c_void) -> NSPoint;
#[cfg(target_arch = "aarch64")]
pub(crate) type MsgSend0Rect = unsafe extern "C" fn(*mut c_void, *const c_void) -> NSRect;
pub(crate) type MsgSend1Ptr = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void);
pub(crate) type MsgSend1PtrRetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> *mut c_void;
pub(crate) type MsgSend1Bool = unsafe extern "C" fn(*mut c_void, *const c_void, ObjcBool);
pub(crate) type MsgSend1Isize = unsafe extern "C" fn(*mut c_void, *const c_void, isize);
pub(crate) type MsgSend1Usize = unsafe extern "C" fn(*mut c_void, *const c_void, usize);
pub(crate) type MsgSend1UsizeRetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void;
pub(crate) type MsgSend1F64 = unsafe extern "C" fn(*mut c_void, *const c_void, f64);
pub(crate) type MsgSend1F64RetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, f64) -> *mut c_void;
pub(crate) type MsgSend1Point = unsafe extern "C" fn(*mut c_void, *const c_void, NSPoint);
pub(crate) type MsgSend1Rect = unsafe extern "C" fn(*mut c_void, *const c_void, NSRect);
pub(crate) type MsgSend1RectRetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, NSRect) -> *mut c_void;
pub(crate) type MsgSend2RectBool =
    unsafe extern "C" fn(*mut c_void, *const c_void, NSRect, ObjcBool);
pub(crate) type MsgSend1SizeRetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, NSSize) -> *mut c_void;
pub(crate) type MsgSend2PointPtrRetPoint =
    unsafe extern "C" fn(*mut c_void, *const c_void, NSPoint, *mut c_void) -> NSPoint;
pub(crate) type MsgSend3BytesLenEnc =
    unsafe extern "C" fn(*mut c_void, *const c_void, *const u8, usize, usize) -> *mut c_void;
pub(crate) type MsgSend4RectUsizeUsizeBoolRetPtr =
    unsafe extern "C" fn(*mut c_void, *const c_void, NSRect, usize, usize, ObjcBool) -> *mut c_void;
pub(crate) type MsgSend10BitmapRep = unsafe extern "C" fn(
    *mut c_void,
    *const c_void,
    *mut *mut u8,
    isize,
    isize,
    isize,
    isize,
    ObjcBool,
    ObjcBool,
    *mut c_void,
    isize,
    isize,
) -> *mut c_void;
pub(crate) type MsgSend5Timer = unsafe extern "C" fn(
    *mut c_void,
    *const c_void,
    f64,
    *mut c_void,
    *const c_void,
    *mut c_void,
    ObjcBool,
) -> *mut c_void;

#[cfg(target_arch = "x86_64")]
type MsgSend0RectStret = unsafe extern "C" fn(*mut NSRect, *mut c_void, *const c_void);

#[inline]
pub(crate) unsafe fn sel(name: &CStr) -> *const c_void {
    sel_registerName(name.as_ptr())
}

#[inline]
pub(crate) unsafe fn cls(name: &CStr) -> *mut c_void {
    objc_getClass(name.as_ptr())
}

#[inline]
pub(crate) unsafe fn retain_obj(obj: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        return ptr::null_mut();
    }
    let f: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel(c"retain"))
}

#[inline]
pub(crate) unsafe fn release_obj(obj: *mut c_void) {
    if obj.is_null() {
        return;
    }
    let f: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel(c"release"));
}

#[inline]
pub(crate) unsafe fn autorelease_obj(obj: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        return ptr::null_mut();
    }
    let f: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    f(obj, sel(c"autorelease"))
}

/// Calls a zero-argument `NSRect`-returning Objective-C selector safely on both ARM64 and x86_64.
pub(crate) unsafe fn msg_send_rect0(obj: *mut c_void, s: *const c_void) -> NSRect {
    #[cfg(target_arch = "aarch64")]
    {
        let f: MsgSend0Rect = std::mem::transmute(objc_msgSend as *const ());
        f(obj, s)
    }
    #[cfg(target_arch = "x86_64")]
    {
        let mut out = NSRect::default();
        let f: MsgSend0RectStret = std::mem::transmute(objc_msgSend_stret as *const ());
        f(&mut out, obj, s);
        out
    }
}

/// RAII Objective-C autorelease pool guard.
pub(crate) struct AutoreleasePool {
    token: *mut c_void,
}

impl AutoreleasePool {
    #[inline]
    pub(crate) fn new() -> Self {
        // SAFETY: Paired push/pop on the same thread via `Drop`.
        let token = unsafe { objc_autoreleasePoolPush() };
        Self { token }
    }
}

impl Drop for AutoreleasePool {
    #[inline]
    fn drop(&mut self) {
        if !self.token.is_null() {
            // SAFETY: Matches the `objc_autoreleasePoolPush` call in `new`.
            unsafe { objc_autoreleasePoolPop(self.token) };
        }
    }
}

/// Returns `true` when executing on the macOS main thread.
#[inline]
pub(crate) fn is_main_thread() -> bool {
    // SAFETY: `pthread_main_np` is thread-safe and lock-free.
    unsafe { pthread_main_np() != 0 }
}

/// Dispatches a boxed closure to run on the macOS main thread.
/// Executes immediately if already on the main thread; otherwise schedules via GCD.
pub(crate) fn run_on_main_thread<F: FnOnce() + Send + 'static>(f: F) {
    extern "C" fn trampoline<F: FnOnce()>(ctx: *mut c_void) {
        let _pool = AutoreleasePool::new();
        // SAFETY: Pointer was created via `Box::into_raw` below and runs exactly once.
        let boxed = unsafe { Box::from_raw(ctx.cast::<F>()) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(boxed));
    }

    // SAFETY: `pthread_main_np` is thread-safe; `_dispatch_main_q` is a static GCD queue.
    unsafe {
        if pthread_main_np() != 0 {
            let _pool = AutoreleasePool::new();
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        } else {
            let ptr = Box::into_raw(Box::new(f)).cast::<c_void>();
            dispatch_async_f(
                (&raw const _dispatch_main_q) as *mut c_void,
                ptr,
                trampoline::<F>,
            );
        }
    }
}

/// Always schedules `f` asynchronously on the next iteration of the main GCD queue.
pub(crate) fn dispatch_main_async<F: FnOnce() + Send + 'static>(f: F) {
    extern "C" fn trampoline<F: FnOnce()>(ctx: *mut c_void) {
        let _pool = AutoreleasePool::new();
        // SAFETY: Pointer was created via `Box::into_raw` below and runs exactly once.
        let boxed = unsafe { Box::from_raw(ctx.cast::<F>()) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(boxed));
    }

    let ptr = Box::into_raw(Box::new(f)).cast::<c_void>();
    // SAFETY: `_dispatch_main_q` is the process-global main dispatch queue.
    unsafe {
        dispatch_async_f(
            (&raw const _dispatch_main_q) as *mut c_void,
            ptr,
            trampoline::<F>,
        );
    }
}

/// Creates an autoreleased `NSString*` from UTF-8 bytes without truncating on interior NULs.
pub(crate) unsafe fn ns_string(s: &str) -> *mut c_void {
    let ns_str_cls = cls(c"NSString");
    let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let init: MsgSend3BytesLenEnc = std::mem::transmute(objc_msgSend as *const ());
    let raw = alloc(ns_str_cls, sel(c"alloc"));
    let obj = init(
        raw,
        sel(c"initWithBytes:length:encoding:"),
        s.as_ptr(),
        s.len(),
        NS_UTF8_STRING_ENCODING,
    );
    autorelease_obj(obj)
}

/// Creates an autoreleased `NSImage*` from unpremultiplied RGBA8 pixels with logical point sizing.
pub(crate) unsafe fn rgba_to_ns_image(
    rgba: &[u8],
    pixel_w: u32,
    pixel_h: u32,
    logical_w: f64,
    logical_h: f64,
    is_template: bool,
) -> *mut c_void {
    if !logical_w.is_finite() || logical_w <= 0.0 || !logical_h.is_finite() || logical_h <= 0.0 {
        return ptr::null_mut();
    }
    let Some(px_count) = (pixel_w as usize).checked_mul(pixel_h as usize) else {
        return ptr::null_mut();
    };
    let Some(expected_bytes) = px_count.checked_mul(4) else {
        return ptr::null_mut();
    };
    let Ok(w_isize) = isize::try_from(pixel_w) else {
        return ptr::null_mut();
    };
    let Ok(h_isize) = isize::try_from(pixel_h) else {
        return ptr::null_mut();
    };
    let Some(bytes_per_row) = w_isize.checked_mul(4) else {
        return ptr::null_mut();
    };
    if pixel_w == 0 || pixel_h == 0 || rgba.len() < expected_bytes {
        return ptr::null_mut();
    }
    let rep_cls = cls(c"NSBitmapImageRep");
    let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let init_rep: MsgSend10BitmapRep = std::mem::transmute(objc_msgSend as *const ());
    let cs_name = ns_string("NSDeviceRGBColorSpace");
    if cs_name.is_null() {
        return ptr::null_mut();
    }
    let rep = init_rep(
        alloc(rep_cls, sel(c"alloc")),
        sel(c"initWithBitmapDataPlanes:pixelsWide:pixelsHigh:bitsPerSample:samplesPerPixel:hasAlpha:isPlanar:colorSpaceName:bytesPerRow:bitsPerPixel:"),
        ptr::null_mut(),
        w_isize,
        h_isize,
        8,
        4,
        OBJC_YES,
        OBJC_NO,
        cs_name,
        bytes_per_row,
        32,
    );
    if rep.is_null() {
        return ptr::null_mut();
    }

    let get_data: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let dst = get_data(rep, sel(c"bitmapData")).cast::<u8>();
    if dst.is_null() {
        release_obj(rep);
        return ptr::null_mut();
    }
    for i in 0..px_count {
        let base = i * 4;
        let a = rgba[base + 3] as u32;
        *dst.add(base) = ((rgba[base] as u32 * a + 127) / 255) as u8;
        *dst.add(base + 1) = ((rgba[base + 1] as u32 * a + 127) / 255) as u8;
        *dst.add(base + 2) = ((rgba[base + 2] as u32 * a + 127) / 255) as u8;
        *dst.add(base + 3) = a as u8;
    }

    let img_cls = cls(c"NSImage");
    let init_size: MsgSend1SizeRetPtr = std::mem::transmute(objc_msgSend as *const ());
    let add_rep: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
    let set_tmpl: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());

    let img = init_size(
        alloc(img_cls, sel(c"alloc")),
        sel(c"initWithSize:"),
        NSSize {
            width: logical_w,
            height: logical_h,
        },
    );
    if img.is_null() {
        release_obj(rep);
        return ptr::null_mut();
    }
    add_rep(img, sel(c"addRepresentation:"), rep);
    release_obj(rep);
    set_tmpl(
        img,
        sel(c"setTemplate:"),
        if is_template { OBJC_YES } else { OBJC_NO },
    );
    autorelease_obj(img)
}

/// Returns `(primary_screen_height, default_backing_scale)` from `[NSScreen screens][0]`.
pub(crate) unsafe fn primary_screen_metrics() -> (f64, f64) {
    let screen_cls = cls(c"NSScreen");
    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let count_fn: MsgSend0Usize = std::mem::transmute(objc_msgSend as *const ());
    let idx_fn: MsgSend1UsizeRetPtr = std::mem::transmute(objc_msgSend as *const ());
    let scale_fn: MsgSend0F64 = std::mem::transmute(objc_msgSend as *const ());

    let screens = msg0(screen_cls, sel(c"screens"));
    if !screens.is_null() && count_fn(screens, sel(c"count")) > 0 {
        let primary = idx_fn(screens, sel(c"objectAtIndex:"), 0);
        if !primary.is_null() {
            let frame = msg_send_rect0(primary, sel(c"frame"));
            let raw_scale = scale_fn(primary, sel(c"backingScaleFactor"));
            let scale = if raw_scale.is_finite() {
                raw_scale
            } else {
                2.0
            }
            .clamp(1.0, 4.0);
            if frame.size.height > 100.0 {
                return (frame.size.height, scale);
            }
        }
    }
    let main = msg0(screen_cls, sel(c"mainScreen"));
    if !main.is_null() {
        let frame = msg_send_rect0(main, sel(c"frame"));
        let raw_scale = scale_fn(main, sel(c"backingScaleFactor"));
        let scale = if raw_scale.is_finite() {
            raw_scale
        } else {
            2.0
        }
        .clamp(1.0, 4.0);
        if frame.size.height > 100.0 {
            return (frame.size.height, scale);
        }
    }
    (900.0, 2.0)
}

/// Returns `(primary_screen_width, primary_screen_height, scale)`.
pub(crate) unsafe fn primary_screen_bounds_and_scale() -> (f64, f64, f64) {
    let screen_cls = cls(c"NSScreen");
    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let count_fn: MsgSend0Usize = std::mem::transmute(objc_msgSend as *const ());
    let idx_fn: MsgSend1UsizeRetPtr = std::mem::transmute(objc_msgSend as *const ());
    let scale_fn: MsgSend0F64 = std::mem::transmute(objc_msgSend as *const ());

    let screens = msg0(screen_cls, sel(c"screens"));
    if !screens.is_null() && count_fn(screens, sel(c"count")) > 0 {
        let primary = idx_fn(screens, sel(c"objectAtIndex:"), 0);
        if !primary.is_null() {
            let frame = msg_send_rect0(primary, sel(c"frame"));
            let raw_scale = scale_fn(primary, sel(c"backingScaleFactor"));
            let scale = if raw_scale.is_finite() {
                raw_scale
            } else {
                2.0
            }
            .clamp(1.0, 4.0);
            if frame.size.width > 100.0 && frame.size.height > 100.0 {
                return (frame.size.width, frame.size.height, scale);
            }
        }
    }
    (1440.0, 900.0, 2.0)
}

/// Converts top-left logical coordinates (matching saved YAML/JSON files) to AppKit bottom-left origin.
#[inline]
pub(crate) fn top_left_to_appkit_y(top_left_y: f64, win_h: f64, primary_screen_h: f64) -> f64 {
    primary_screen_h - top_left_y - win_h
}

/// Converts AppKit bottom-left window origin to top-left logical coordinates.
#[inline]
pub(crate) fn appkit_to_top_left_y(appkit_y: f64, win_h: f64, primary_screen_h: f64) -> f64 {
    primary_screen_h - appkit_y - win_h
}

/// Returns the backing scale factor of `panel`, falling back to the primary screen scale.
pub(crate) unsafe fn panel_backing_scale(panel: *mut c_void) -> f64 {
    if !panel.is_null() {
        let scale_fn: MsgSend0F64 = std::mem::transmute(objc_msgSend as *const ());
        let s = scale_fn(panel, sel(c"backingScaleFactor"));
        if s.is_finite() && (1.0..=4.0).contains(&s) {
            return s;
        }
    }
    primary_screen_metrics().1
}

/// Registers (once) a borderless `NSPanel` subclass that can accept mouse/wheel events without
/// activating the main application.
pub(crate) unsafe fn ensure_nonactivating_panel_class() -> *mut c_void {
    const CLS_NAME: &CStr = c"CPMacaronNonActivatingPanel";
    let existing = objc_lookUpClass(CLS_NAME.as_ptr());
    if !existing.is_null() {
        return existing;
    }
    let super_cls = cls(c"NSPanel");
    let new_cls = objc_allocateClassPair(super_cls, CLS_NAME.as_ptr(), 0);
    if new_cls.is_null() {
        return super_cls;
    }
    extern "C" fn can_become_key(_self: *mut c_void, _cmd: *const c_void) -> ObjcBool {
        OBJC_YES
    }
    extern "C" fn can_become_main(_self: *mut c_void, _cmd: *const c_void) -> ObjcBool {
        OBJC_NO
    }
    #[cfg(target_arch = "aarch64")]
    const BOOL_RET_TYPES: &CStr = c"B@:";
    #[cfg(not(target_arch = "aarch64"))]
    const BOOL_RET_TYPES: &CStr = c"c@:";

    class_addMethod(
        new_cls,
        sel(c"canBecomeKeyWindow"),
        can_become_key as *const () as *mut c_void,
        BOOL_RET_TYPES.as_ptr(),
    );
    class_addMethod(
        new_cls,
        sel(c"canBecomeMainWindow"),
        can_become_main as *const () as *mut c_void,
        BOOL_RET_TYPES.as_ptr(),
    );
    objc_registerClassPair(new_cls);
    new_cls
}

/// Creates a retained transparent borderless non-activating `NSPanel` configured for overlays.
pub(crate) unsafe fn create_overlay_panel(rect: NSRect, level: isize) -> *mut c_void {
    let panel_cls = ensure_nonactivating_panel_class();
    let alloc: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let init_panel: MsgSend4RectUsizeUsizeBoolRetPtr =
        std::mem::transmute(objc_msgSend as *const ());
    let panel = init_panel(
        alloc(panel_cls, sel(c"alloc")),
        sel(c"initWithContentRect:styleMask:backing:defer:"),
        rect,
        NS_WINDOW_STYLE_MASK_BORDERLESS | NS_WINDOW_STYLE_MASK_NONACTIVATING_PANEL,
        NS_BACKING_STORE_BUFFERED,
        OBJC_NO,
    );
    if panel.is_null() {
        return ptr::null_mut();
    }

    let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
    let set_isize: MsgSend1Isize = std::mem::transmute(objc_msgSend as *const ());
    let set_usize: MsgSend1Usize = std::mem::transmute(objc_msgSend as *const ());
    let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());

    let clear = msg0(cls(c"NSColor"), sel(c"clearColor"));
    set_bool(panel, sel(c"setOpaque:"), OBJC_NO);
    set_ptr(panel, sel(c"setBackgroundColor:"), clear);
    set_bool(panel, sel(c"setHasShadow:"), OBJC_NO);
    set_bool(panel, sel(c"setReleasedWhenClosed:"), OBJC_NO);
    set_bool(panel, sel(c"setHidesOnDeactivate:"), OBJC_NO);
    set_bool(panel, sel(c"setMovableByWindowBackground:"), OBJC_NO);
    set_bool(panel, sel(c"setAcceptsMouseMovedEvents:"), OBJC_YES);
    set_bool(panel, sel(c"setFloatingPanel:"), OBJC_YES);
    set_bool(panel, sel(c"setBecomesKeyOnlyIfNeeded:"), OBJC_YES);
    set_isize(panel, sel(c"setLevel:"), level);
    set_usize(
        panel,
        sel(c"setCollectionBehavior:"),
        NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
            | NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
            | NS_WINDOW_COLLECTION_BEHAVIOR_IGNORES_CYCLE,
    );
    panel
}

/// Enables layer backing once on an AppKit overlay `NSView`.
pub(crate) unsafe fn init_view_layer(view: *mut c_void) {
    if view.is_null() {
        return;
    }
    let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    set_bool(view, sel(c"setWantsLayer:"), OBJC_YES);
    let layer = msg0(view, sel(c"layer"));
    if !layer.is_null() {
        set_bool(layer, sel(c"setOpaque:"), OBJC_NO);
    }
}

/// Attaches a `CGImage` (or `null` to release backing memory) as `CALayer.contents`.
pub(crate) unsafe fn set_view_layer_cg_image(view: *mut c_void, cg_image: *mut c_void, scale: f64) {
    if view.is_null() {
        return;
    }
    let set_bool: MsgSend1Bool = std::mem::transmute(objc_msgSend as *const ());
    let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
    let set_ptr: MsgSend1Ptr = std::mem::transmute(objc_msgSend as *const ());
    let set_f64: MsgSend1F64 = std::mem::transmute(objc_msgSend as *const ());

    let layer = msg0(view, sel(c"layer"));
    if layer.is_null() {
        return;
    }
    let tx_cls = cls(c"CATransaction");
    let msg0_void: MsgSend0Void = std::mem::transmute(objc_msgSend as *const ());
    msg0_void(tx_cls, sel(c"begin"));
    set_bool(tx_cls, sel(c"setDisableActions:"), OBJC_YES);
    set_f64(layer, sel(c"setContentsScale:"), scale);
    set_ptr(layer, sel(c"setContents:"), cg_image);
    msg0_void(tx_cls, sel(c"commit"));
}

/// RAII wrapper for owned CoreFoundation references (`CFRelease` on `Drop`).
pub(crate) struct CfOwned(pub *mut c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns one CF retain count.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// RAII wrapper for an owned `CGImageRef`.
pub(crate) struct CgImageOwned(pub *mut c_void);

impl Drop for CgImageOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns one CGImage retain count.
            unsafe { CGImageRelease(self.0) };
        }
    }
}

/// RAII wrapper for an owned `CGPathRef`.
struct CgPathOwned(*mut c_void);

impl Drop for CgPathOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGPathRelease(self.0) };
        }
    }
}

/// RAII wrapper for an owned `CGColorRef`.
struct CgColorOwned(*mut c_void);

impl Drop for CgColorOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGColorRelease(self.0) };
        }
    }
}

struct CgColorSpaceOwned(*mut c_void);

impl Drop for CgColorSpaceOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGColorSpaceRelease(self.0) };
        }
    }
}

static LAST_SYSTEM_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Seeds the cached macOS system appearance flag for off-main-thread callers.
pub(crate) fn seed_macos_system_dark(is_dark: bool) {
    LAST_SYSTEM_DARK.store(is_dark, std::sync::atomic::Ordering::Release);
}

/// Resolves macOS effective appearance on the main thread; returns cached value off-main-thread.
pub(crate) fn resolve_macos_system_dark() -> bool {
    if !is_main_thread() {
        return LAST_SYSTEM_DARK.load(std::sync::atomic::Ordering::Acquire);
    }
    let dark = unsafe {
        let _pool = AutoreleasePool::new();
        let msg0: MsgSend0 = std::mem::transmute(objc_msgSend as *const ());
        let app = msg0(cls(c"NSApplication"), sel(c"sharedApplication"));
        if app.is_null() {
            return LAST_SYSTEM_DARK.load(std::sync::atomic::Ordering::Acquire);
        }
        let appearance = msg0(app, sel(c"effectiveAppearance"));
        if appearance.is_null() {
            return LAST_SYSTEM_DARK.load(std::sync::atomic::Ordering::Acquire);
        }
        let name = msg0(appearance, sel(c"name"));
        if name.is_null() {
            return LAST_SYSTEM_DARK.load(std::sync::atomic::Ordering::Acquire);
        }
        let needle = ns_string("Dark");
        if needle.is_null() {
            return LAST_SYSTEM_DARK.load(std::sync::atomic::Ordering::Acquire);
        }
        type ContainsFn = unsafe extern "C" fn(*mut c_void, *const c_void, *mut c_void) -> ObjcBool;
        let contains: ContainsFn = std::mem::transmute(objc_msgSend as *const ());
        contains(name, sel(c"containsString:"), needle) == OBJC_YES
    };
    LAST_SYSTEM_DARK.store(dark, std::sync::atomic::Ordering::Release);
    dark
}

thread_local! {
    static CACHED_RGB_COLOR_SPACE: CgColorSpaceOwned =
        CgColorSpaceOwned(unsafe { CGColorSpaceCreateDeviceRGB() });
    static CACHED_CT_FONTS: RefCell<HashMap<(u8, u32), CfOwned>> = RefCell::new(HashMap::new());
}

#[inline]
unsafe fn cached_rgb_space() -> *mut c_void {
    CACHED_RGB_COLOR_SPACE.with(|space| space.0)
}

unsafe fn cached_ct_font(bold: bool, mono: bool, size: f32) -> *mut c_void {
    let kind = if mono {
        2u8
    } else if bold {
        1u8
    } else {
        0u8
    };
    let safe_size = if size.is_finite() { size } else { 12.0 };
    let size_tenths = (safe_size.clamp(4.0, 96.0) * 10.0).round() as u32;
    let key = (kind, size_tenths);
    CACHED_CT_FONTS.with(|cache| {
        let mut map = cache.borrow_mut();
        if let Some(existing) = map.get(&key) {
            return existing.0;
        }
        let pt_size = f64::from(size_tenths) / 10.0;
        let font_ptr = if mono {
            let name = CfOwned(CFStringCreateWithBytes(
                ptr::null(),
                b"Menlo-Regular".as_ptr(),
                13,
                K_CF_STRING_ENCODING_UTF8,
                0,
            ));
            let f = if name.0.is_null() {
                ptr::null_mut()
            } else {
                CTFontCreateWithName(name.0, pt_size, ptr::null())
            };
            if f.is_null() {
                CTFontCreateUIFontForLanguage(K_CT_FONT_UI_USER_FIXED_PITCH, pt_size, ptr::null())
            } else {
                f
            }
        } else {
            let ui_type = if bold {
                K_CT_FONT_UI_EMPHASIZED_SYSTEM
            } else {
                K_CT_FONT_UI_SYSTEM
            };
            CTFontCreateUIFontForLanguage(ui_type, pt_size, ptr::null())
        };
        if !font_ptr.is_null() {
            map.insert(key, CfOwned(font_ptr));
        }
        font_ptr
    })
}

/// Horizontal text alignment for [`CgCanvas::draw_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextAlign {
    Left,
    Center,
    Right,
}

/// Reusable CoreGraphics + CoreText 2D bitmap canvas using top-left logical coordinates.
/// Uses CoreGraphics-managed backing storage (`data = NULL`) so any derived `CGImageRef`
/// retained by `CALayer` stays valid and reference-counted after context release/resize.
pub(crate) struct CgCanvas {
    ctx: *mut c_void,
    pw: usize,
    ph: usize,
    logical_w: f64,
    logical_h: f64,
}

impl CgCanvas {
    pub(crate) fn new(logical_w: f32, logical_h: f32, scale: f64) -> Option<Self> {
        let scale = if scale.is_finite() { scale } else { 2.0 }.clamp(1.0, 4.0);
        let lw = f64::from(logical_w.max(1.0));
        let lh = f64::from(logical_h.max(1.0));
        let pw = (lw * scale).round().max(1.0) as usize;
        let ph = (lh * scale).round().max(1.0) as usize;
        let bytes_per_row = pw.checked_mul(4)?;
        let _ = bytes_per_row.checked_mul(ph)?;

        unsafe {
            let space = cached_rgb_space();
            if space.is_null() {
                return None;
            }
            let ctx = CGBitmapContextCreate(
                ptr::null_mut(),
                pw,
                ph,
                8,
                bytes_per_row,
                space,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_BITMAP_BYTE_ORDER_DEFAULT,
            );
            if ctx.is_null() {
                return None;
            }
            CGContextSetAllowsAntialiasing(ctx, true);
            CGContextSetShouldAntialias(ctx, true);
            // Flip into top-left logical coordinates so layout math matches egui / Win32 verbatim.
            CGContextScaleCTM(ctx, scale, -scale);
            CGContextTranslateCTM(ctx, 0.0, -lh);

            Some(Self {
                ctx,
                pw,
                ph,
                logical_w: lw,
                logical_h: lh,
            })
        }
    }

    /// Reuses the existing `CGContext` when dimensions and scale match; clears to transparent.
    pub(crate) fn begin_frame(
        slot: &mut Option<Self>,
        logical_w: f32,
        logical_h: f32,
        scale: f64,
    ) -> Option<&mut Self> {
        let scale = if scale.is_finite() { scale } else { 2.0 }.clamp(1.0, 4.0);
        let lw = f64::from(logical_w.max(1.0));
        let lh = f64::from(logical_h.max(1.0));
        let pw = (lw * scale).round().max(1.0) as usize;
        let ph = (lh * scale).round().max(1.0) as usize;
        let needs_new = slot.as_ref().is_none_or(|c| {
            c.pw != pw
                || c.ph != ph
                || (c.logical_w - lw).abs() > 0.01
                || (c.logical_h - lh).abs() > 0.01
        });
        if needs_new {
            *slot = Self::new(logical_w, logical_h, scale);
        }
        let canvas = slot.as_mut()?;
        // SAFETY: `canvas.ctx` is valid and `logical_w`/`logical_h` cover the full flipped canvas.
        unsafe {
            CGContextClearRect(
                canvas.ctx,
                NSRect::new(0.0, 0.0, canvas.logical_w, canvas.logical_h),
            );
        }
        Some(canvas)
    }

    pub(crate) fn finish_cg_image(&self) -> Option<CgImageOwned> {
        let img = unsafe { CGBitmapContextCreateImage(self.ctx) };
        if img.is_null() {
            None
        } else {
            Some(CgImageOwned(img))
        }
    }

    #[inline]
    fn set_fill(&self, rgb: (u8, u8, u8), alpha: u8) {
        unsafe {
            CGContextSetRGBFillColor(
                self.ctx,
                f64::from(rgb.0) / 255.0,
                f64::from(rgb.1) / 255.0,
                f64::from(rgb.2) / 255.0,
                f64::from(alpha) / 255.0,
            );
        }
    }

    #[inline]
    fn set_stroke(&self, rgb: (u8, u8, u8), alpha: u8, width: f32) {
        unsafe {
            CGContextSetRGBStrokeColor(
                self.ctx,
                f64::from(rgb.0) / 255.0,
                f64::from(rgb.1) / 255.0,
                f64::from(rgb.2) / 255.0,
                f64::from(alpha) / 255.0,
            );
            CGContextSetLineWidth(self.ctx, f64::from(width));
            CGContextSetLineCap(self.ctx, 1); // kCGLineCapRound
            CGContextSetLineJoin(self.ctx, 1); // kCGLineJoinRound
        }
    }

    pub(crate) fn save(&self) {
        unsafe { CGContextSaveGState(self.ctx) };
    }

    pub(crate) fn restore(&self) {
        unsafe { CGContextRestoreGState(self.ctx) };
    }

    pub(crate) fn clip_rounded_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = f64::from(radius.max(0.0)).min(f64::from(w.min(h) * 0.5).max(0.0));
        unsafe {
            let path = CgPathOwned(CGPathCreateWithRoundedRect(
                NSRect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
                r,
                r,
                ptr::null(),
            ));
            if !path.0.is_null() {
                CGContextAddPath(self.ctx, path.0);
                CGContextClip(self.ctx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fill_rounded_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if w <= 0.0 || h <= 0.0 || alpha == 0 {
            return;
        }
        let r = f64::from(radius.max(0.0)).min(f64::from(w.min(h) * 0.5).max(0.0));
        self.set_fill(rgb, alpha);
        unsafe {
            let path = CgPathOwned(CGPathCreateWithRoundedRect(
                NSRect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
                r,
                r,
                ptr::null(),
            ));
            if !path.0.is_null() {
                CGContextAddPath(self.ctx, path.0);
                CGContextFillPath(self.ctx);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stroke_rounded_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        stroke_w: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if w <= 0.0 || h <= 0.0 || stroke_w <= 0.0 || alpha == 0 {
            return;
        }
        let r = f64::from(radius.max(0.0)).min(f64::from(w.min(h) * 0.5).max(0.0));
        self.set_stroke(rgb, alpha, stroke_w);
        unsafe {
            let path = CgPathOwned(CGPathCreateWithRoundedRect(
                NSRect::new(f64::from(x), f64::from(y), f64::from(w), f64::from(h)),
                r,
                r,
                ptr::null(),
            ));
            if !path.0.is_null() {
                CGContextAddPath(self.ctx, path.0);
                CGContextStrokePath(self.ctx);
            }
        }
    }

    pub(crate) fn fill_circle(&self, cx: f32, cy: f32, radius: f32, rgb: (u8, u8, u8), alpha: u8) {
        self.fill_ellipse(cx, cy, radius, radius, rgb, alpha);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fill_ellipse(
        &self,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if rx <= 0.0 || ry <= 0.0 || alpha == 0 {
            return;
        }
        let (rx, ry) = (f64::from(rx), f64::from(ry));
        self.set_fill(rgb, alpha);
        unsafe {
            CGContextFillEllipseInRect(
                self.ctx,
                NSRect::new(f64::from(cx) - rx, f64::from(cy) - ry, rx * 2.0, ry * 2.0),
            );
        }
    }

    pub(crate) fn stroke_circle(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_w: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if radius <= 0.0 || stroke_w <= 0.0 || alpha == 0 {
            return;
        }
        let r = f64::from(radius);
        self.set_stroke(rgb, alpha, stroke_w);
        unsafe {
            CGContextStrokeEllipseInRect(
                self.ctx,
                NSRect::new(f64::from(cx) - r, f64::from(cy) - r, r * 2.0, r * 2.0),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_line(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        stroke_w: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if stroke_w <= 0.0 || alpha == 0 {
            return;
        }
        self.set_stroke(rgb, alpha, stroke_w);
        unsafe {
            CGContextBeginPath(self.ctx);
            CGContextMoveToPoint(self.ctx, f64::from(x0), f64::from(y0));
            CGContextAddLineToPoint(self.ctx, f64::from(x1), f64::from(y1));
            CGContextStrokePath(self.ctx);
        }
    }

    pub(crate) fn stroke_polyline(
        &self,
        pts: &[(f32, f32)],
        stroke_w: f32,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) {
        if pts.len() < 2 || stroke_w <= 0.0 || alpha == 0 {
            return;
        }
        self.set_stroke(rgb, alpha, stroke_w);
        unsafe {
            CGContextBeginPath(self.ctx);
            CGContextMoveToPoint(self.ctx, f64::from(pts[0].0), f64::from(pts[0].1));
            for &(px, py) in &pts[1..] {
                CGContextAddLineToPoint(self.ctx, f64::from(px), f64::from(py));
            }
            CGContextStrokePath(self.ctx);
        }
    }

    pub(crate) fn fill_polygon(&self, pts: &[(f32, f32)], rgb: (u8, u8, u8), alpha: u8) {
        if pts.len() < 3 || alpha == 0 {
            return;
        }
        self.set_fill(rgb, alpha);
        unsafe {
            CGContextBeginPath(self.ctx);
            CGContextMoveToPoint(self.ctx, f64::from(pts[0].0), f64::from(pts[0].1));
            for &(px, py) in &pts[1..] {
                CGContextAddLineToPoint(self.ctx, f64::from(px), f64::from(py));
            }
            CGContextClosePath(self.ctx);
            CGContextFillPath(self.ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        size: f32,
        bold: bool,
        mono: bool,
        align: TextAlign,
        rgb: (u8, u8, u8),
        alpha: u8,
    ) -> f32 {
        if text.is_empty() || max_w <= 1.0 || alpha == 0 {
            return 0.0;
        }
        unsafe {
            let space = cached_rgb_space();
            if space.is_null() {
                return 0.0;
            }
            let cf_text = CfOwned(CFStringCreateWithBytes(
                ptr::null(),
                text.as_ptr(),
                text.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            ));
            if cf_text.0.is_null() {
                return 0.0;
            }

            let font_ptr = cached_ct_font(bold, mono, size);
            if font_ptr.is_null() {
                return 0.0;
            }

            let comps = [
                f64::from(rgb.0) / 255.0,
                f64::from(rgb.1) / 255.0,
                f64::from(rgb.2) / 255.0,
                f64::from(alpha) / 255.0,
            ];
            let cg_color = CgColorOwned(CGColorCreate(space, comps.as_ptr()));
            if cg_color.0.is_null() {
                return 0.0;
            }

            let keys = [kCTFontAttributeName, kCTForegroundColorAttributeName];
            let vals = [font_ptr as *const c_void, cg_color.0 as *const c_void];
            let attrs = CfOwned(CFDictionaryCreate(
                ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                2,
                &raw const kCFTypeDictionaryKeyCallBacks,
                &raw const kCFTypeDictionaryValueCallBacks,
            ));
            if attrs.0.is_null() {
                return 0.0;
            }

            let attr_str = CfOwned(CFAttributedStringCreate(ptr::null(), cf_text.0, attrs.0));
            if attr_str.0.is_null() {
                return 0.0;
            }

            let full_line = CfOwned(CTLineCreateWithAttributedString(attr_str.0));
            if full_line.0.is_null() {
                return 0.0;
            }

            let mut ascent = 0.0_f64;
            let mut descent = 0.0_f64;
            let mut leading = 0.0_f64;
            let full_w =
                CTLineGetTypographicBounds(full_line.0, &mut ascent, &mut descent, &mut leading);

            let max_w_f64 = f64::from(max_w);
            let truncated_owned;
            let line_to_draw = if full_w > max_w_f64 + 0.5 {
                let ell = CfOwned(CFStringCreateWithBytes(
                    ptr::null(),
                    b"...".as_ptr(),
                    3,
                    K_CF_STRING_ENCODING_UTF8,
                    0,
                ));
                let tok = if ell.0.is_null() {
                    CfOwned(ptr::null_mut())
                } else {
                    let ell_attr = CfOwned(CFAttributedStringCreate(ptr::null(), ell.0, attrs.0));
                    if ell_attr.0.is_null() {
                        CfOwned(ptr::null_mut())
                    } else {
                        CfOwned(CTLineCreateWithAttributedString(ell_attr.0))
                    }
                };
                truncated_owned = CfOwned(CTLineCreateTruncatedLine(
                    full_line.0,
                    max_w_f64,
                    K_CT_LINE_TRUNCATION_END,
                    tok.0,
                ));
                if truncated_owned.0.is_null() {
                    full_line.0
                } else {
                    truncated_owned.0
                }
            } else {
                full_line.0
            };

            let draw_w =
                CTLineGetTypographicBounds(line_to_draw, &mut ascent, &mut descent, &mut leading);
            let draw_x = match align {
                TextAlign::Left => f64::from(x),
                TextAlign::Center => f64::from(x) + (max_w_f64 - draw_w) * 0.5,
                TextAlign::Right => f64::from(x) + (max_w_f64 - draw_w),
            };
            // `y` is the vertical center in Y-down logical coordinates.
            let baseline_y = f64::from(y) + (ascent - descent) * 0.5;

            CGContextSaveGState(self.ctx);
            CGContextClipToRect(
                self.ctx,
                NSRect::new(
                    f64::from(x) - 1.0,
                    f64::from(y) - f64::from(size) * 1.1,
                    max_w_f64 + 2.0,
                    f64::from(size) * 2.2,
                ),
            );
            CGContextSetTextMatrix(
                self.ctx,
                CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: -1.0,
                    tx: 0.0,
                    ty: 0.0,
                },
            );
            CGContextSetTextPosition(self.ctx, draw_x, baseline_y);
            CTLineDraw(line_to_draw, self.ctx);
            CGContextRestoreGState(self.ctx);

            draw_w as f32
        }
    }

    #[allow(dead_code)]
    pub(crate) fn size(&self) -> (f64, f64) {
        (self.logical_w, self.logical_h)
    }
}

impl Drop for CgCanvas {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { CGContextRelease(self.ctx) };
        }
    }
}

#[allow(dead_code)]
pub(crate) unsafe fn cf_retain(cf: *const c_void) -> CfOwned {
    if cf.is_null() {
        CfOwned(ptr::null_mut())
    } else {
        CfOwned(CFRetain(cf) as *mut c_void)
    }
}

#[allow(dead_code)]
pub(crate) fn cstring_lossy(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| CString::new(s.replace('\0', "")).unwrap_or_default())
}

#[allow(dead_code)]
pub(crate) const _KEEP_CF_RANGE_USED: Option<CFRange> = None;
