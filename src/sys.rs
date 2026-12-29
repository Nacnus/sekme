//! Accessibility yardımcıları ve belgelenmemiş (private) macOS API'leri.
//!
//! Private semboller `dlsym` ile çalışma anında aranır: Apple birini kaldırırsa
//! uygulama açılmaya devam eder, yalnızca o özellik devre dışı kalır.

use std::ffi::{CStr, c_void};
use std::ptr::{self, NonNull};
use std::sync::LazyLock;

use objc2_application_services::{AXError, AXUIElement};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::CGImage;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Psn {
    high: u32,
    low: u32,
}

type RawArray = Option<NonNull<CFArray>>;

struct Private {
    main_connection: Option<unsafe extern "C" fn() -> i32>,
    spaces_for_windows: Option<unsafe extern "C" fn(i32, i32, *const CFArray) -> RawArray>,
    managed_display_spaces: Option<unsafe extern "C" fn(i32) -> RawArray>,
    capture_windows: Option<unsafe extern "C" fn(i32, *const u32, u32, u32) -> RawArray>,
    process_for_pid: Option<unsafe extern "C" fn(i32, *mut Psn) -> i32>,
    set_front_process: Option<unsafe extern "C" fn(*const Psn, u32, u32) -> i32>,
    post_event_record: Option<unsafe extern "C" fn(*const Psn, *const u8) -> i32>,
    ax_window_id: Option<unsafe extern "C" fn(*const AXUIElement, *mut u32) -> i32>,
    ax_from_token: Option<unsafe extern "C" fn(*const CFData) -> Option<NonNull<AXUIElement>>>,
    keyboard_layout_type: Option<unsafe extern "C" fn(i16) -> u32>,
}

/// # Safety
/// `T`, sembolün gerçek imzasına sahip bir fonksiyon işaretçisi olmalı.
unsafe fn sym<T: Copy>(name: &CStr) -> Option<T> {
    const { assert!(size_of::<T>() == size_of::<*mut c_void>()) };
    let p = unsafe { libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr()) };
    (!p.is_null()).then(|| unsafe { std::mem::transmute_copy(&p) })
}

static PRIVATE: LazyLock<Private> = LazyLock::new(|| unsafe {
    for lib in [
        c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight",
        c"/System/Library/Frameworks/Carbon.framework/Carbon",
    ] {
        libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_GLOBAL);
    }
    Private {
        main_connection: sym(c"CGSMainConnectionID"),
        spaces_for_windows: sym(c"CGSCopySpacesForWindows"),
        managed_display_spaces: sym(c"CGSCopyManagedDisplaySpaces"),
        capture_windows: sym(c"CGSHWCaptureWindowList"),
        process_for_pid: sym(c"GetProcessForPID"),
        set_front_process: sym(c"_SLPSSetFrontProcessWithOptions"),
        post_event_record: sym(c"SLPSPostEventRecordTo"),
        ax_window_id: sym(c"_AXUIElementGetWindow"),
        ax_from_token: sym(c"_AXUIElementCreateWithRemoteToken"),
        keyboard_layout_type: sym(c"KBGetLayoutType"),
    }
});

/// Copy/Create kuralıyla dönen diziyi sahiplenir.
fn own(raw: RawArray) -> Option<CFRetained<CFArray>> {
    raw.map(|p| unsafe { CFRetained::from_raw(p) })
}

pub fn dict_get(dict: &CFDictionary, key: &str) -> Option<CFRetained<CFType>> {
    let dict = unsafe { dict.cast_unchecked::<CFString, CFType>() };
    dict.get(&CFString::from_str(key))
}

pub fn as_i64(v: CFRetained<CFType>) -> Option<i64> {
    v.downcast_ref::<CFNumber>()?.as_i64()
}

/// Şu an herhangi bir ekranda görünen Space'lerin kimlikleri.
pub fn visible_spaces() -> Vec<i64> {
    let (Some(conn), Some(copy)) = (PRIVATE.main_connection, PRIVATE.managed_display_spaces) else {
        return Vec::new();
    };
    let Some(displays) = own(unsafe { copy(conn()) }) else {
        return Vec::new();
    };
    let displays = unsafe { displays.cast_unchecked::<CFDictionary>() };
    displays
        .iter()
        .filter_map(|d| {
            let current = dict_get(&d, "Current Space")?;
            as_i64(dict_get(current.downcast_ref::<CFDictionary>()?, "id64")?)
        })
        .collect()
}

/// Pencerenin bulunduğu Space'ler. Ekrandan kaldırılmış pencerelerde boş döner.
pub fn window_spaces(id: u32) -> Vec<i64> {
    const ALL_SPACES: i32 = 7;
    let (Some(conn), Some(copy)) = (PRIVATE.main_connection, PRIVATE.spaces_for_windows) else {
        return Vec::new();
    };
    let ids = CFArray::from_retained_objects(&[CFNumber::new_i64(id.into())]);
    let Some(spaces) = own(unsafe { copy(conn(), ALL_SPACES, ids.as_opaque()) }) else {
        return Vec::new();
    };
    let spaces = unsafe { spaces.cast_unchecked::<CFNumber>() };
    spaces.iter().filter_map(|n| n.as_i64()).collect()
}

/// Pencerenin görüntüsü; simge durumundaki ve başka Space'teki pencerelerde de çalışır.
/// Ekran Kaydı izni gerektirir.
pub fn capture_window(id: u32) -> Option<CFRetained<CGImage>> {
    const IGNORE_GLOBAL_CLIP: u32 = 1 << 11;
    const NOMINAL_RESOLUTION: u32 = 1 << 9;
    let (conn, capture) = (PRIVATE.main_connection?, PRIVATE.capture_windows?);
    let images = own(unsafe { capture(conn(), &id, 1, IGNORE_GLOBAL_CLIP | NOMINAL_RESOLUTION) })?;
    unsafe { images.cast_unchecked::<CGImage>() }.get(0)
}

/// Uygulamayı yalnızca verilen pencereyle öne getirir (gerekirse Space değiştirir)
/// ve o pencereyi klavye odağı yapar. Private API yoksa `false` döner.
pub fn front_window(pid: i32, id: u32) -> bool {
    const USER_GENERATED: u32 = 0x200;
    let (Some(psn_for), Some(set_front), Some(post)) = (
        PRIVATE.process_for_pid,
        PRIVATE.set_front_process,
        PRIVATE.post_event_record,
    ) else {
        return false;
    };
    let mut psn = Psn::default();
    if unsafe { psn_for(pid, &mut psn) } != 0 || unsafe { set_front(&psn, id, USER_GENERATED) } != 0
    {
        return false;
    }
    // WindowServer'ın "bu pencere artık key window" olay kaydı (basma + bırakma).
    let mut rec = [0u8; 0xf8];
    rec[0x04] = 0xf8;
    rec[0x3a] = 0x10;
    rec[0x20..0x30].fill(0xff);
    rec[0x3c..0x40].copy_from_slice(&id.to_ne_bytes());
    for phase in [1, 2] {
        rec[0x08] = phase;
        unsafe { post(&psn, rec.as_ptr()) };
    }
    true
}

/// Klavye ISO düzeninde mi? (Tab'ın üstündeki tuşun kodu buna göre değişir.)
pub fn keyboard_is_iso(keyboard_type: i64) -> bool {
    const ISO: u32 = u32::from_be_bytes(*b"ISO ");
    PRIVATE
        .keyboard_layout_type
        .is_some_and(|f| unsafe { f(keyboard_type as i16) } == ISO)
}

/// Thread'ler arasında taşınabilen AX öğesi.
#[derive(Clone)]
pub struct Ax(CFRetained<AXUIElement>);

// AXUIElement değişmez bir (pid, token) tutamacıdır; çağrılar mach mesajıdır.
unsafe impl Send for Ax {}
unsafe impl Sync for Ax {}

impl Ax {
    pub fn app(pid: i32) -> Self {
        Self(unsafe { AXUIElement::new_application(pid) })
    }

    /// Yanıt vermeyen bir uygulama bizi saniyelerce kilitlemesin. Sistem geneli
    /// öğeye verilen süre bu process'teki tüm AX çağrılarında geçerlidir.
    pub fn limit_timeout() {
        unsafe { AXUIElement::new_system_wide().set_messaging_timeout(0.3) };
    }

    /// `AXWindows` yalnızca etkin Space'i döndürür; diğer Space'lerdeki pencereler
    /// için öğeyi uygulama içi sıra numarasından kurarız.
    fn from_token(pid: i32, element_id: u64) -> Option<Self> {
        let mut token = [0u8; 20];
        token[0..4].copy_from_slice(&pid.to_ne_bytes());
        token[8..12].copy_from_slice(&0x636f_636f_u32.to_ne_bytes());
        token[12..20].copy_from_slice(&element_id.to_ne_bytes());
        let data = CFData::from_bytes(&token);
        let el = unsafe { PRIVATE.ax_from_token?(&*data) }?;
        Some(Self(unsafe { CFRetained::from_raw(el) }))
    }

    /// `wanted` içindeki pencereleri, `from`'dan başlayarak sıra numaralarını deneyip
    /// bulur. Süre yetmezse devam edilecek numarayı da döndürür; `None`: arama bitti.
    pub fn find_by_token(pid: i32, wanted: &[u32], from: u64) -> (Vec<(u32, Self)>, Option<u64>) {
        const LAST: u64 = 4000;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
        let mut found: Vec<(u32, Self)> = Vec::new();
        for element_id in from..LAST {
            if found.len() == wanted.len() {
                break;
            }
            if std::time::Instant::now() > deadline {
                return (found, Some(element_id));
            }
            let Some(el) = Self::from_token(pid, element_id) else { break };
            let Some(id) = el.window_id() else { continue };
            // Bir pencerenin alt öğeleri de aynı kimliği verir; yalnızca pencerenin kendisi.
            if wanted.contains(&id)
                && !found.iter().any(|(f, _)| *f == id)
                && el.string("AXRole").as_deref() == Some("AXWindow")
            {
                found.push((id, el));
            }
        }
        (found, None)
    }

    pub fn raw(&self) -> &AXUIElement {
        &self.0
    }

    pub fn attr(&self, name: &str) -> Result<CFRetained<CFType>, AXError> {
        let mut out: *const CFType = ptr::null();
        let err = unsafe {
            self.0.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut out))
        };
        match NonNull::new(out.cast_mut()) {
            Some(p) if err == AXError::Success => Ok(unsafe { CFRetained::from_raw(p) }),
            _ if err == AXError::Success => Err(AXError::NoValue),
            _ => Err(err),
        }
    }

    pub fn string(&self, name: &str) -> Option<String> {
        Some(self.attr(name).ok()?.downcast_ref::<CFString>()?.to_string())
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        Some(self.attr(name).ok()?.downcast_ref::<CFBoolean>()?.as_bool())
    }

    pub fn element(&self, name: &str) -> Option<Self> {
        let el = self.attr(name).ok()?.downcast::<AXUIElement>().ok()?;
        Some(Self(el))
    }

    pub fn windows(&self) -> Result<Vec<Self>, AXError> {
        let list = self.attr("AXWindows")?;
        let Some(list) = list.downcast_ref::<CFArray>() else {
            return Ok(Vec::new());
        };
        let list = unsafe { list.cast_unchecked::<AXUIElement>() };
        Ok(list.iter().map(Self).collect())
    }

    pub fn window_id(&self) -> Option<u32> {
        window_id(&self.0)
    }

    pub fn set_bool(&self, name: &str, value: bool) {
        unsafe { self.0.set_attribute_value(&CFString::from_str(name), CFBoolean::new(value)) };
    }

    pub fn perform(&self, action: &str) {
        unsafe { self.0.perform_action(&CFString::from_str(action)) };
    }
}

pub fn window_id(el: &AXUIElement) -> Option<u32> {
    let mut id = 0;
    let err = unsafe { PRIVATE.ax_window_id?(el, &mut id) };
    (err == 0 && id != 0).then_some(id)
}
