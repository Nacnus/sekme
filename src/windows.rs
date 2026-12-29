//! Pencerelerin bulunması, sıralanması ve onlara uygulanan işlemler.
//!
//! AX çağrıları karşıdaki uygulamayı beklediği için ayrı bir thread'de yapılır
//! (`Scanner`) ve sonuçlar `STORE`'da tutulur. Kısayola basıldığında ana thread
//! yalnızca hızlı olan `CGWindowList` sorgusunu bu önbellekle birleştirir.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained, GlobalQueueIdentifier};
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
};
use objc2_application_services::{AXError, AXObserver, AXUIElement};
use objc2_core_foundation::{
    CFDictionary, CFRetained, CFRunLoop, CFString, CGRect, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
};

use crate::app;
use crate::recency::Recency;
use crate::sys::{self, Ax};

const MIN_SIDE: f64 = 60.0;

pub struct CgWindow {
    pub id: u32,
    pub pid: i32,
    pub on_screen: bool,
    /// "Her zaman üstte" katmanı: palet de olabilir, kararı AX bilgisi verir.
    floating: bool,
    pub width: f64,
    pub height: f64,
    pub title: String,
}

/// Normal katmandaki, pencere sayılabilecek kadar büyük tüm pencereler;
/// ekrandakiler önde ve z sırasıyla.
pub fn cg_windows() -> Vec<CgWindow> {
    let query = |option| {
        CGWindowListCopyWindowInfo(option | CGWindowListOption::ExcludeDesktopElements, 0)
    };
    let mut out: Vec<CgWindow> = Vec::new();
    let mut seen = HashSet::new();
    // OptionAll'un sırası z sırası değildir; bu yüzden önce ekrandakiler alınır.
    for option in [CGWindowListOption::OptionOnScreenOnly, CGWindowListOption::OptionAll] {
        let Some(list) = query(option) else { continue };
        let list = unsafe { list.cast_unchecked::<CFDictionary>() };
        for d in list.iter() {
            if let Some(w) = parse(&d, option == CGWindowListOption::OptionOnScreenOnly)
                && seen.insert(w.id)
            {
                out.push(w);
            }
        }
    }
    out
}

fn parse(d: &CFDictionary, on_screen: bool) -> Option<CgWindow> {
    let int = |key| sys::as_i64(sys::dict_get(d, key)?);
    const NORMAL: i64 = 0;
    const FLOATING: i64 = 3;
    let layer = int("kCGWindowLayer")?;
    if layer != NORMAL && layer != FLOATING {
        return None;
    }
    let pid = int("kCGWindowOwnerPID")? as i32;
    let bounds = sys::dict_get(d, "kCGWindowBounds")?;
    let mut rect = CGRect::default();
    let ok = unsafe {
        CGRectMakeWithDictionaryRepresentation(bounds.downcast_ref::<CFDictionary>(), &mut rect)
    };
    if !ok
        || rect.size.width < MIN_SIDE
        || rect.size.height < MIN_SIDE
        || pid == std::process::id() as i32
    {
        return None;
    }
    let title = sys::dict_get(d, "kCGWindowName")
        .and_then(|t| Some(t.downcast_ref::<CFString>()?.to_string()))
        .unwrap_or_default();
    Some(CgWindow {
        id: int("kCGWindowNumber")? as u32,
        pid,
        on_screen,
        floating: layer == FLOATING,
        width: rect.size.width,
        height: rect.size.height,
        title,
    })
}

#[derive(Clone)]
struct AxWindow {
    pid: i32,
    el: Ax,
    title: String,
    minimized: bool,
    /// Kullanıcının pencere olarak gördüğü bir şey mi (açılır liste, balon vb. değil)?
    real: bool,
    /// Uygulamanın güncel pencere listesinde mi? Arkadaki sekmeler listede olmaz.
    listed: bool,
}

impl AxWindow {
    fn read(pid: i32, el: Ax, listed: bool, known: Option<&Self>) -> Self {
        let subrole = match (el.attr("AXSubrole"), known) {
            // Uygulama o an meşgul: bildiğimizi koru, pencere listeden düşmesin.
            (Err(AXError::CannotComplete), Some(known)) => {
                return Self { listed, ..known.clone() };
            }
            (value, _) => value
                .ok()
                .and_then(|v| Some(v.downcast_ref::<CFString>()?.to_string())),
        };
        let real = match subrole.as_deref() {
            Some("AXStandardWindow" | "AXDialog") => true,
            Some("AXFloatingWindow" | "AXSystemFloatingWindow" | "AXSystemDialog") => false,
            // Kenarlıksız ya da özel çizimli pencereler (oynatıcılar, bazı terminaller).
            _ => {
                el.string("AXRole").as_deref() == Some("AXWindow")
                    && (el.element("AXCloseButton").is_some()
                        || el.element("AXMinimizeButton").is_some()
                        || el.bool("AXFullScreen") == Some(true))
            }
        };
        // Okuma yarıda kesilirse eksik kalanı da eski bilgiden tamamla.
        let title = el.string("AXTitle").or_else(|| known.map(|k| k.title.clone()));
        let minimized = el.bool("AXMinimized").or_else(|| known.map(|k| k.minimized));
        Self {
            pid,
            listed,
            real,
            title: title.unwrap_or_default(),
            minimized: minimized.unwrap_or(false),
            el,
        }
    }
}

#[derive(Default)]
struct Store {
    windows: HashMap<u32, AxWindow>,
    /// Uygulamanın kendi AX listesinde bulunmayan pencereler.
    rejected: HashSet<u32>,
}

static STORE: LazyLock<Mutex<Store>> = LazyLock::new(Default::default);

fn store() -> std::sync::MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Normal,
    Minimized,
    Hidden,
    OtherSpace,
}

#[derive(Clone)]
pub struct Window {
    pub id: u32,
    pub pid: i32,
    pub app: Retained<NSRunningApplication>,
    pub app_name: String,
    pub title: String,
    pub state: State,
    floating: bool,
    pub width: f64,
    pub height: f64,
}

/// Kullanılmakta olan uygulama ve penceresi. Pencere, az önce seçilmişse henüz
/// listede olmayabilir; uygulamanın açık penceresi yoksa bilinmez.
pub struct Current {
    pub pid: Option<i32>,
    pub window: Option<u32>,
}

/// Değiştiricide gösterilecek pencereler, son kullanılandan eskiye.
pub fn list(recency: &mut Recency, front_pid: Option<i32>) -> (Vec<Window>, Current) {
    let cg = cg_windows();
    let alive: HashSet<u32> = cg.iter().map(|w| w.id).collect();
    let visible = sys::visible_spaces();
    /// Uygulama, adı, Dock'ta görünür mü, gizli mi.
    type App = (Retained<NSRunningApplication>, String, bool, bool);
    let mut apps: HashMap<i32, Option<App>> = HashMap::new();
    let store = store();

    let mut out: Vec<Window> = Vec::new();
    for w in cg {
        let Some((app, app_name, regular, hidden)) = apps.entry(w.pid).or_insert_with(|| {
            let app = NSRunningApplication::runningApplicationWithProcessIdentifier(w.pid)?;
            let policy = app.activationPolicy();
            if policy == NSApplicationActivationPolicy::Prohibited {
                return None;
            }
            let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
            let regular = policy == NSApplicationActivationPolicy::Regular;
            let hidden = app.isHidden();
            Some((app, name, regular, hidden))
        }) else {
            continue;
        };
        let ax = store.windows.get(&w.id);
        let accepted = match ax {
            Some(ax) => ax.real,
            // Henüz taranmamış yeni pencere: ekrandaysa şimdilik göster.
            None => w.on_screen && !w.floating && *regular && !store.rejected.contains(&w.id),
        };
        if !accepted {
            continue;
        }
        let state = if w.on_screen {
            State::Normal
        } else if ax.is_some_and(|a| a.minimized) {
            State::Minimized
        } else if *hidden && ax.is_some_and(|a| a.listed) {
            State::Hidden
        } else if in_other_space(w.id, &visible) {
            if *hidden { State::Hidden } else { State::OtherSpace }
        } else {
            // Kapatılmış ama bellekte duran pencere ya da arkadaki sekme.
            continue;
        };
        let title = ax
            .map(|a| a.title.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| Some(w.title).filter(|t| !t.is_empty()))
            .unwrap_or_else(|| app_name.clone());
        out.push(Window {
            id: w.id,
            pid: w.pid,
            app: app.clone(),
            app_name: app_name.clone(),
            title,
            state,
            floating: w.floating,
            width: w.width,
            height: w.height,
        });
    }
    drop(store);

    let now = Instant::now();
    recency.retain_alive(&alive);
    recency.settle(now);
    if let Some((id, pid)) = recency.settling(front_pid, now) {
        // Geçiş sürerken eski öndeki pencere değil, seçilen pencere başta durur;
        // o arada araya başka bir pencere girmiş olabilir.
        recency.touch(id);
        recency.sort(&mut out, |w| w.id);
        return (out, Current { pid: Some(pid), window: Some(id) });
    }
    // Odak bildirimi kaçmış olsa bile şu an öndeki pencere listenin başında olsun.
    let front: Vec<(u32, bool)> = out
        .iter()
        .filter(|w| w.state == State::Normal && Some(w.pid) == front_pid)
        .map(|w| (w.id, w.floating))
        .collect();
    let window = current_window(&front, recency.latest());
    if let Some(id) = window {
        recency.touch(id);
    }
    recency.sort(&mut out, |w| w.id);
    (out, Current { pid: front_pid, window })
}

/// Öndeki uygulamanın z sırasındaki `(kimlik, her zaman üstte mi)` pencerelerinden
/// kullanılmakta olan. "Her zaman üstte" bir pencere, odakta olmasa da en önde durur.
fn current_window(front: &[(u32, bool)], latest: Option<u32>) -> Option<u32> {
    latest
        .filter(|id| front.contains(&(*id, true)))
        .or_else(|| front.iter().find(|(_, floating)| !floating).map(|w| w.0))
        .or_else(|| front.first().map(|w| w.0))
}

fn in_other_space(id: u32, visible: &[i64]) -> bool {
    let spaces = sys::window_spaces(id);
    !spaces.is_empty() && !spaces.iter().any(|s| visible.contains(s))
}

fn ax_window(id: u32) -> Option<Ax> {
    store().windows.get(&id).map(|w| w.el.clone())
}

/// Odaklama işleri sırayla yürür; beklerken yenisi seçilmiş olan atlanır, yoksa
/// yavaş yanıt veren eski uygulama odağı geri çalabilir.
static FOCUS: LazyLock<DispatchRetained<DispatchQueue>> =
    LazyLock::new(|| DispatchQueue::new("dev.sekme.focus", DispatchQueueAttr::SERIAL));
static LATEST_FOCUS: AtomicU64 = AtomicU64::new(0);

fn background(work: impl FnOnce() + Send + 'static) {
    DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
        dispatch2::DispatchQoS::UserInteractive,
    ))
    .exec_async(work);
}

impl Window {
    pub fn focus(&self) {
        if self.app.isHidden() {
            self.app.unhide();
        }
        let ax = ax_window(self.id);
        let (pid, id, app) = (self.pid, self.id, self.app.clone());
        let minimized = self.state == State::Minimized;
        let turn = LATEST_FOCUS.fetch_add(1, SeqCst) + 1;
        FOCUS.exec_async(move || {
            let outdated = || LATEST_FOCUS.load(SeqCst) != turn;
            if outdated() {
                return;
            }
            if minimized && let Some(ax) = &ax {
                ax.set_bool("AXMinimized", false);
                if outdated() {
                    return;
                }
            }
            if !sys::front_window(pid, id) {
                app.activateWithOptions(NSApplicationActivationOptions::empty());
            }
            if let Some(ax) = &ax {
                ax.perform("AXRaise");
            }
        });
    }

    pub fn close(&self) {
        let Some(ax) = ax_window(self.id) else { return };
        background(move || {
            if let Some(button) = ax.element("AXCloseButton") {
                button.perform("AXPress");
            }
        });
    }

    pub fn toggle_minimized(&self) {
        let Some(ax) = ax_window(self.id) else { return };
        let target = self.state != State::Minimized;
        background(move || ax.set_bool("AXMinimized", target));
    }

    pub fn toggle_hidden(&self) {
        if self.app.isHidden() {
            self.app.unhide();
        } else {
            self.app.hide();
        }
    }

    pub fn quit_app(&self) {
        self.app.terminate();
    }
}

/// Uygulama öne geldi: odaktaki penceresini öğren, sonra tara. Süren bir tarama
/// yanıt vermeyen uygulamaları bekleyebileceği için soru onun arkasında sıraya girmez.
pub fn activated(pid: i32) {
    background(move || {
        autoreleasepool(|_| {
            if let Some(w) = Ax::app(pid).element("AXFocusedWindow")
                && let Some(id) = w.window_id()
            {
                DispatchQueue::main().exec_async(move || app::window_focused(pid, id));
            }
        });
    });
    request_scan();
}

static SCANNER: LazyLock<Mutex<Sender<()>>> = LazyLock::new(|| {
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("scanner".into())
        .spawn(move || Scanner::default().run(rx))
        .expect("scanner thread'i başlatılamadı");
    Mutex::new(tx)
});

pub fn request_scan() {
    let tx = SCANNER.lock().unwrap_or_else(|e| e.into_inner());
    let _ = tx.send(());
}

/// Komut satırı kipleri için eşzamanlı tarama.
pub fn scan_blocking() {
    let mut scanner = Scanner::default();
    scanner.scan();
    while scanner.unfinished {
        scanner.scan();
    }
}

/// Bir uygulamanın başka Space'lerdeki pencereleri için yarım kalmış arama.
struct Search {
    wanted: Vec<u32>,
    next: u64,
}

#[derive(Default)]
struct Scanner {
    observers: HashMap<i32, CFRetained<AXObserver>>,
    /// Sıra numarası denenmiş ama AX karşılığı bulunamamış pencereler.
    unresolvable: HashSet<u32>,
    searches: HashMap<i32, Search>,
    /// Son taramada süresi yetmeyen bir arama oldu mu?
    unfinished: bool,
}

impl Scanner {
    fn run(mut self, rx: Receiver<()>) {
        while rx.recv().is_ok() {
            // Birikmiş istekleri tek taramada topla.
            rx.try_iter().for_each(drop);
            // Bu thread hiç bitmez; Cocoa'nın geçici nesneleri her turda bırakılmalı.
            autoreleasepool(|_| self.serve());
        }
    }

    fn serve(&mut self) {
        let pids = self.scan();
        self.observe(&pids);
        DispatchQueue::main().exec_async(app::scan_finished);
        if self.unfinished {
            request_scan();
        }
    }

    fn scan(&mut self) -> HashSet<i32> {
        let cg = cg_windows();
        let live: HashSet<u32> = cg.iter().map(|w| w.id).collect();
        let mut by_pid: HashMap<i32, Vec<&CgWindow>> = HashMap::new();
        for w in &cg {
            by_pid.entry(w.pid).or_default().push(w);
        }
        by_pid.retain(|pid, _| {
            NSRunningApplication::runningApplicationWithProcessIdentifier(*pid)
                .is_some_and(|a| a.activationPolicy() != NSApplicationActivationPolicy::Prohibited)
        });
        self.unresolvable.retain(|id| live.contains(id));
        self.searches.retain(|pid, _| by_pid.contains_key(pid));
        self.unfinished = false;

        let known: HashMap<u32, AxWindow> = store().windows.clone();
        let visible = sys::visible_spaces();
        let mut next = Store::default();

        for (&pid, windows) in &by_pid {
            let listed = match Ax::app(pid).windows() {
                Ok(list) => list,
                Err(_) => {
                    // Uygulama yanıt vermedi: bildiklerimizi koru.
                    for w in windows {
                        if let Some(k) = known.get(&w.id) {
                            next.windows.insert(w.id, k.clone());
                        }
                    }
                    continue;
                }
            };
            for el in listed {
                if let Some(id) = el.window_id() {
                    next.windows.insert(id, AxWindow::read(pid, el, true, known.get(&id)));
                }
            }
            let mut unknown = Vec::new();
            for w in windows.iter().filter(|w| !next.windows.contains_key(&w.id)).collect::<Vec<_>>()
            {
                if let Some(k) = known.get(&w.id).filter(|k| k.pid == pid) {
                    next.windows.insert(w.id, AxWindow::read(pid, k.el.clone(), false, Some(k)));
                } else if w.on_screen {
                    next.rejected.insert(w.id);
                } else if !self.unresolvable.contains(&w.id) && in_other_space(w.id, &visible) {
                    unknown.push(w.id);
                }
            }
            if unknown.is_empty() {
                self.searches.remove(&pid);
                continue;
            }
            // Yarım kalan arama kendi pencereleriyle biter; yeni gelenler sonrakini bekler.
            let mut search =
                self.searches.remove(&pid).unwrap_or(Search { wanted: unknown.clone(), next: 0 });
            search.wanted.retain(|id| unknown.contains(id));
            let newcomers = unknown.iter().any(|id| !search.wanted.contains(id));
            let (found, resume) = Ax::find_by_token(pid, &search.wanted, search.next);
            search.wanted.retain(|id| !found.iter().any(|(f, _)| f == id));
            for (id, el) in found {
                next.windows.insert(id, AxWindow::read(pid, el, false, None));
            }
            match resume {
                Some(at) => {
                    self.searches.insert(pid, Search { next: at, ..search });
                    self.unfinished = true;
                }
                None => {
                    self.unresolvable.extend(search.wanted);
                    self.unfinished |= newcomers;
                }
            }
        }
        *store() = next;
        by_pid.into_keys().collect()
    }

    /// Yeni uygulamalar için odak/pencere bildirimlerine abone olur. Yeni açılan
    /// uygulama henüz hazır değilse bir sonraki taramada yeniden denenir.
    fn observe(&mut self, pids: &HashSet<i32>) {
        let Some(main) = CFRunLoop::main() else { return };
        self.observers.retain(|pid, observer| {
            let keep = pids.contains(pid);
            if !keep {
                let source = unsafe { observer.run_loop_source() };
                main.remove_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            }
            keep
        });
        for &pid in pids {
            if self.observers.contains_key(&pid) {
                continue;
            }
            let mut raw: *mut AXObserver = std::ptr::null_mut();
            let err =
                unsafe { AXObserver::create(pid, Some(on_ax_event), NonNull::from(&mut raw)) };
            let Some(raw) = NonNull::new(raw).filter(|_| err == AXError::Success) else { continue };
            let observer = unsafe { CFRetained::from_raw(raw) };
            let app = Ax::app(pid);
            let subscribe = |name: &str| unsafe {
                observer.add_notification(
                    app.raw(),
                    &CFString::from_str(name),
                    pid as usize as *mut c_void,
                )
            };
            if subscribe("AXFocusedWindowChanged") != AXError::Success {
                continue;
            }
            for name in ["AXWindowCreated", "AXWindowMiniaturized", "AXWindowDeminiaturized"] {
                subscribe(name);
            }
            let source = unsafe { observer.run_loop_source() };
            main.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            self.observers.insert(pid, observer);
        }
    }
}

unsafe extern "C-unwind" fn on_ax_event(
    _: NonNull<AXObserver>,
    element: NonNull<AXUIElement>,
    name: NonNull<CFString>,
    refcon: *mut c_void,
) {
    let name = unsafe { name.as_ref() }.to_string();
    if name == "AXFocusedWindowChanged"
        && let Some(id) = sys::window_id(unsafe { element.as_ref() })
    {
        app::window_focused(refcon as usize as i32, id);
    }
    request_scan();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_on_top_window_is_current_only_when_focused() {
        let front = [(1, true), (2, false), (3, false)];
        assert_eq!(current_window(&front, Some(2)), Some(2));
        assert_eq!(current_window(&front, Some(1)), Some(1));
        assert_eq!(current_window(&front, None), Some(2));
        assert_eq!(current_window(&front[..1], Some(9)), Some(1));
        assert_eq!(current_window(&[], Some(1)), None);
    }
}
