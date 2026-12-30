//! Uygulamanın ana thread tarafı: panel, menü çubuğu, izinler ve oturum akışı.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::NonNull;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchTime};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
    NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSImage,
    NSMenu, NSMenuDelegate, NSMenuItem, NSPanel, NSPopUpMenuWindowLevel, NSScreen, NSStatusBar,
    NSStatusItem, NSVariableStatusItemLength, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
    NSVisualEffectState, NSVisualEffectView, NSWindowCollectionBehavior, NSWindowStyleMask,
    NSWorkspace, NSWorkspaceActiveSpaceDidChangeNotification,
    NSWorkspaceDidActivateApplicationNotification, NSWorkspaceDidLaunchApplicationNotification,
    NSWorkspaceDidTerminateApplicationNotification,
};
use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString};
use objc2_core_graphics::{
    CGEvent, CGImage, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
};
use objc2_foundation::{
    NSNotification, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSTimer, NSURL,
    NSUserDefaults, ns_string,
};

use crate::hotkey::{self, Command, modifier};
use crate::layout;
use crate::recency::Recency;
use crate::thumbs;
use crate::view::{SwitcherView, Tile};
use crate::windows::{self, Current, Window};

/// Hızlı bir kısayol dokunuşunda panel hiç yanıp sönmesin.
const SHOW_DELAY: Duration = Duration::from_millis(100);
const SCREEN_FRACTION: f64 = 0.9;
/// Kapatılan pencerenin listeden düşmesi için tanınan süre. Sonrasında hâlâ
/// duruyorsa (ör. "Kaydedilsin mi?" sorusu) yeniden seçilebilir.
const CLOSING: Duration = Duration::from_millis(1200);

struct Session {
    /// Dinleyicinin verdiği oturum numarası.
    id: u64,
    windows: Vec<Window>,
    selected: usize,
    /// Yalnızca öndeki uygulamanın pencereleri mi gösterilsin, öyleyse hangisinin?
    same_app: bool,
    only_pid: Option<i32>,
    layout: layout::Layout,
    /// Bu oturumda kapatılan pencereler ve kapatılma anları.
    closed: Vec<(u32, Instant)>,
}

impl Session {
    /// Geçilecek pencere: seçili olan, o kapanıyorsa sıradaki.
    fn into_target(self) -> Option<Window> {
        let closing: Vec<bool> = self
            .windows
            .iter()
            .map(|w| self.closed.iter().any(|(id, at)| *id == w.id && at.elapsed() < CLOSING))
            .collect();
        self.windows.into_iter().nth(landing(&closing, self.selected)?)
    }
}

/// `selected`'dan başlayarak kapanmayan ilk pencere; sonrasında yoksa öncekilerden en yakını.
fn landing(closing: &[bool], selected: usize) -> Option<usize> {
    (selected..closing.len())
        .chain((0..selected.min(closing.len())).rev())
        .find(|i| !closing[*i])
}

struct Controller {
    panel: Retained<NSPanel>,
    view: Retained<SwitcherView>,
    recency: Recency,
    thumbnails: HashMap<u32, Retained<NSImage>>,
    icons: HashMap<i32, Option<Retained<NSImage>>>,
    session: Option<Session>,
    /// Gecikmeli gösterimin eski bir oturuma ait olup olmadığını anlamak için.
    generation: u64,
}

thread_local! {
    static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
}

/// Denetleyiciye erişir. AppKit bizi iç içe çağırırsa olay yok sayılır.
fn with(f: impl FnOnce(&mut Controller)) {
    CONTROLLER.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut()
            && let Some(c) = c.as_mut()
        {
            f(c);
        }
    });
}

fn after(delay: Duration, work: impl FnOnce() + Send + 'static) {
    if let Ok(when) = DispatchTime::try_from(delay) {
        let _ = DispatchQueue::main().after(when, work);
    }
}

fn front_pid() -> Option<i32> {
    Some(NSWorkspace::sharedWorkspace().frontmostApplication()?.processIdentifier())
}

pub fn command(command: Command) {
    with(|c| match command {
        Command::Open { reverse, same_app, session } => c.open(reverse, same_app, session),
        Command::Step { reverse, repeat } => {
            c.select(|s| layout::step(s.selected, s.windows.len(), reverse, repeat))
        }
        Command::Row { down } => c.select(|s| s.layout.vertical(s.selected, down)),
        Command::Confirm => c.confirm(),
        Command::Cancel => c.dismiss(),
        Command::Key(code) => c.act(code),
    });
}

pub fn hovered(i: usize) {
    with(|c| c.select(|_| i));
}

pub fn clicked(i: usize) {
    with(|c| {
        // Oturumu klavye değil fare bitiriyor; dinleyici bunu bizden öğrenir.
        if let Some(s) = &mut c.session {
            hotkey::end(s.id);
            // Kapatılmak istenen pencereye bile bile tıklandı: ona geçilsin.
            if let Some(w) = s.windows.get(i) {
                s.closed.retain(|(id, _)| *id != w.id);
            }
        }
        c.select(|_| i);
        c.confirm();
    });
}

/// Paneli açık bırakıp pencereyi kapatır; kısayol tuşu basılı kaldıkça sıradakiler de kapatılabilir.
pub fn close_clicked(i: usize) {
    with(|c| {
        c.select(|_| i);
        c.close_selected();
    });
}

pub fn thumbnail_ready(id: u32, image: CFRetained<CGImage>) {
    with(|c| c.set_thumbnail(id, &image));
}

pub fn window_focused(pid: i32, id: u32) {
    // Arka plandaki uygulamaların kendi iç odak değişimleri sırayı bozmasın.
    if front_pid() == Some(pid) {
        with(|c| c.recency.focused(id, pid, Instant::now()));
    }
}

pub fn scan_finished() {
    with(|c| c.refresh());
}

impl Controller {
    fn new(mtm: MainThreadMarker) -> Self {
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            NSRect::ZERO,
            NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            NSBackingStoreType::Buffered,
            false,
        );
        panel.setLevel(NSPopUpMenuWindowLevel);
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setHidesOnDeactivate(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );

        let effect = NSVisualEffectView::new(mtm);
        effect.setMaterial(NSVisualEffectMaterial::HUDWindow);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setWantsLayer(true);
        // Yalnızca bu iki özellik için QuartzCore bağımlılığı eklemeye değmez.
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![&effect, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&layer, setCornerRadius: 20.0f64];
                let _: () = msg_send![&layer, setMasksToBounds: true];
            }
        }
        panel.setContentView(Some(&effect));

        let view = SwitcherView::new(mtm);
        effect.addSubview(&view);

        Self {
            panel,
            view,
            recency: Recency::default(),
            thumbnails: HashMap::new(),
            icons: HashMap::new(),
            session: None,
            generation: 0,
        }
    }

    fn open(&mut self, reverse: bool, same_app: bool, id: u64) {
        self.session = Some(Session {
            id,
            windows: Vec::new(),
            selected: 0,
            same_app,
            only_pid: None,
            layout: layout::Layout::default(),
            closed: Vec::new(),
        });
        self.generation += 1;
        let current = self.load();

        let Some(s) = &mut self.session else { return };
        // İlk sıradaki pencere zaten önde ise bir sonrakinden başla. Uygulamanın açık
        // penceresi yoksa (ör. az önce küçültüldü) uygulamanın kendisine bakılır.
        let first_is_current = s.windows.first().is_some_and(|w| match current.window {
            Some(id) => w.id == id,
            None => Some(w.pid) == current.pid,
        });
        s.selected = match (reverse, first_is_current) {
            (true, _) => s.windows.len().saturating_sub(1),
            (false, true) => 1.min(s.windows.len().saturating_sub(1)),
            (false, false) => 0,
        };
        self.render();
        self.capture();
        windows::request_scan();

        let generation = self.generation;
        after(SHOW_DELAY, move || {
            with(|c| {
                if c.generation == generation && c.session.is_some() {
                    c.panel.orderFrontRegardless();
                }
            });
        });
    }

    /// Pencere listesini tazeler; seçili pencere hâlâ varsa seçimi korur.
    fn load(&mut self) -> Current {
        let (mut list, current) = windows::list(&mut self.recency, front_pid());
        self.thumbnails.retain(|id, _| list.iter().any(|w| w.id == *id));
        let Some(s) = &mut self.session else { return current };
        if s.same_app && s.only_pid.is_none() {
            s.only_pid = current.pid;
        }
        if let Some(pid) = s.only_pid {
            list.retain(|w| w.pid == pid);
        }
        // Oturum sırasında kutular yer değiştirmesin: eskiler yerinde, yeniler sonda.
        if !s.windows.is_empty() {
            let place = |w: &Window| s.windows.iter().position(|o| o.id == w.id);
            list.sort_by_key(|w| place(w).unwrap_or(usize::MAX));
        }
        let selected_id = s.windows.get(s.selected).map(|w| w.id);
        s.selected = list
            .iter()
            .position(|w| Some(w.id) == selected_id)
            .unwrap_or(s.selected.min(list.len().saturating_sub(1)));
        s.windows = list;

        let live = &s.windows;
        self.icons.retain(|pid, _| live.iter().any(|w| w.pid == *pid));
        current
    }

    fn refresh(&mut self) {
        let Some(s) = &self.session else { return };
        let before: Vec<_> = s.windows.iter().map(|w| w.id).collect();
        self.load();
        let Some(s) = &self.session else { return };
        let added = s.windows.iter().any(|w| !before.contains(&w.id));
        self.render();
        if added {
            self.capture();
        }
    }

    fn capture(&self) {
        let (Some(s), Some(screen)) = (&self.session, screen()) else { return };
        let scale = screen.backingScaleFactor();
        let ids = s.windows.iter().map(|w| w.id).collect();
        thumbs::capture(ids, (290.0 * scale, 150.0 * scale));
    }

    fn render(&mut self) {
        let (Some(s), Some(screen)) = (&mut self.session, screen()) else { return };
        let area = screen.visibleFrame();
        let sizes: Vec<_> = s.windows.iter().map(|w| (w.width, w.height)).collect();
        s.layout = layout::compute(
            &sizes,
            area.size.width * SCREEN_FRACTION,
            area.size.height * SCREEN_FRACTION,
        );
        let (w, h) = if s.windows.is_empty() {
            (0.0, 0.0)
        } else {
            (s.layout.width, s.layout.height)
        };
        let tiles = s
            .windows
            .iter()
            .map(|w| Tile {
                id: w.id,
                title: w.title.clone(),
                icon: self.icons.entry(w.pid).or_insert_with(|| w.app.icon()).clone(),
                thumbnail: self.thumbnails.get(&w.id).cloned(),
                state: w.state,
            })
            .collect();

        let origin = NSPoint::new(
            (area.origin.x + (area.size.width - w) / 2.0).round(),
            (area.origin.y + (area.size.height - h) / 2.0).round(),
        );
        self.panel.setFrame_display(NSRect::new(origin, NSSize::new(w, h)), false);
        self.view.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(w, h)));
        let (layout, selected) = (s.layout.clone(), s.selected);
        self.view.update(|content| {
            content.tiles = tiles;
            content.layout = layout;
            content.selected = selected;
        });
        self.panel.invalidateShadow();
    }

    fn select(&mut self, choose: impl FnOnce(&Session) -> usize) {
        let Some(s) = &mut self.session else { return };
        let i = choose(s);
        if i < s.windows.len() && i != s.selected {
            s.selected = i;
            self.view.update(|content| content.selected = i);
        }
    }

    fn set_thumbnail(&mut self, id: u32, image: &CGImage) {
        let size = NSSize::new(
            CGImage::width(Some(image)) as f64,
            CGImage::height(Some(image)) as f64,
        );
        let image = NSImage::initWithCGImage_size(NSImage::alloc(), image, size);
        self.thumbnails.insert(id, image.clone());
        if let Some(i) =
            self.session.as_ref().and_then(|s| s.windows.iter().position(|w| w.id == id))
        {
            self.view.update(|content| {
                if let Some(tile) = content.tiles.get_mut(i) {
                    tile.thumbnail = Some(image);
                }
            });
        }
    }

    fn dismiss(&mut self) {
        self.session = None;
        self.panel.orderOut(None);
    }

    fn confirm(&mut self) {
        let chosen = self.session.take().and_then(Session::into_target);
        self.dismiss();
        if let Some(w) = chosen {
            self.recency.chose(w.id, w.pid, front_pid(), Instant::now());
            w.focus();
        }
    }

    /// AltTab ile aynı harfler: W kapat, M küçült, H gizle, Q uygulamadan çık.
    fn act(&mut self, code: u16) {
        match typed_letter(code).as_deref() {
            Some("w") => self.close_selected(),
            Some("m") => self.change(Window::toggle_minimized),
            Some("h") => self.change(Window::toggle_hidden),
            Some("q") => {
                self.change(Window::quit_app);
                self.mark_closed(|w, selected| w.pid == selected.pid);
            }
            _ => {}
        }
    }

    fn close_selected(&mut self) {
        self.change(Window::close);
        self.mark_closed(|w, selected| w.id == selected.id);
    }

    fn mark_closed(&mut self, gone: impl Fn(&Window, &Window) -> bool) {
        let Some(s) = &mut self.session else { return };
        let Some(selected) = s.windows.get(s.selected) else { return };
        let now = Instant::now();
        s.closed.extend(s.windows.iter().filter(|w| gone(w, selected)).map(|w| (w.id, now)));
    }

    /// Seçili pencereye bir işlem uygular ve listeyi tazeletir.
    fn change(&self, action: impl FnOnce(&Window)) {
        let Some(w) = self.session.as_ref().and_then(|s| s.windows.get(s.selected)) else {
            return;
        };
        action(w);
        // İşlemin etkisi animasyondan sonra görünür.
        for ms in [150, 500, 1200] {
            after(Duration::from_millis(ms), windows::request_scan);
        }
    }
}

/// Etkin menü çubuğunun bulunduğu ekran.
fn screen() -> Option<Retained<NSScreen>> {
    NSScreen::mainScreen(MainThreadMarker::new()?)
}

/// Tuşun, etkin klavye düzeninde tek başına ürettiği harf (Q ve F klavye için aynı).
fn typed_letter(code: u16) -> Option<String> {
    let event = NSEvent::eventWithCGEvent(&*CGEvent::new_keyboard_event(None, code, true)?)?;
    let typed = event.charactersByApplyingModifiers(NSEventModifierFlags::empty())?;
    Some(typed.to_string().to_lowercase())
}

const SAME_APP_KEY: &str = "SameAppShortcut";
const MODIFIERS_KEY: &str = "ShortcutModifiers";

/// Kümedeki tuşların simgeleri: "⌘", "⌘ / ⌥".
fn symbols(set: u8) -> String {
    let chosen = modifier::ALL.iter().filter(|(m, ..)| set & m != 0);
    chosen.map(|(_, symbol, _)| *symbol).collect::<Vec<_>>().join(" / ")
}

define_class!(
    // SAFETY: NSObject'in alt sınıflar için ek koşulu yok; Drop uygulanmıyor.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SekmeDelegate"]
    #[ivars = RefCell<Option<Retained<NSStatusItem>>>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSApplicationDelegate for Delegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _: &NSNotification) {
            self.launch();
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.fill_menu(menu);
        }
    }

    impl Delegate {
        #[unsafe(method(askAccessibility:))]
        fn ask_accessibility(&self, _: Option<&AnyObject>) {
            prompt_accessibility();
            open_settings("Privacy_Accessibility");
        }

        #[unsafe(method(askScreenRecording:))]
        fn ask_screen_recording(&self, _: Option<&AnyObject>) {
            CGRequestScreenCaptureAccess();
            open_settings("Privacy_ScreenCapture");
        }

        #[unsafe(method(toggleModifier:))]
        fn toggle_modifier(&self, item: &NSMenuItem) {
            let set = modifier::toggled(hotkey::MODIFIERS.load(SeqCst), item.tag() as u8);
            hotkey::MODIFIERS.store(set, SeqCst);
            NSUserDefaults::standardUserDefaults()
                .setInteger_forKey(set.into(), &NSString::from_str(MODIFIERS_KEY));
        }

        #[unsafe(method(toggleSameApp:))]
        fn toggle_same_app(&self, _: Option<&AnyObject>) {
            let on = !hotkey::SAME_APP_ENABLED.load(SeqCst);
            hotkey::SAME_APP_ENABLED.store(on, SeqCst);
            NSUserDefaults::standardUserDefaults()
                .setBool_forKey(on, &NSString::from_str(SAME_APP_KEY));
        }
    }
);

impl Delegate {
    fn launch(&self) {
        let mtm = self.mtm();
        CONTROLLER.with(|c| *c.borrow_mut() = Some(Controller::new(mtm)));
        let defaults = NSUserDefaults::standardUserDefaults();
        let key = NSString::from_str(SAME_APP_KEY);
        // Kullanıcı menüden kapatmadıkça açık.
        let same_app = defaults.objectForKey(&key).is_none() || defaults.boolForKey(&key);
        hotkey::SAME_APP_ENABLED.store(same_app, SeqCst);
        let saved = defaults.integerForKey(&NSString::from_str(MODIFIERS_KEY));
        hotkey::MODIFIERS.store(modifier::from_saved(saved), SeqCst);
        self.add_status_item(mtm);
        watch_workspace();

        if unsafe { AXIsProcessTrusted() } {
            became_trusted();
        } else {
            prompt_accessibility();
        }
        // İzin verildiğinde yeniden başlatmadan devreye gir, geri alınırsa dur.
        let was_trusted = std::cell::Cell::new(unsafe { AXIsProcessTrusted() });
        let suspect = std::cell::Cell::new(None);
        let check = RcBlock::new(move |_: NonNull<NSTimer>| {
            let trusted = unsafe { AXIsProcessTrusted() };
            if was_trusted.replace(trusted) != trusted {
                if trusted {
                    became_trusted();
                } else {
                    hotkey::stop();
                    with(|c| c.dismiss());
                }
            } else if trusted {
                hotkey::ensure_running();
            }
            // Kısayol tuşunun bırakıldığı kaçırıldıysa panel açık kalmasın. Olay hâlâ yolda
            // olabilir; bu yüzden ancak iki denetimde üst üste görülürse kapatılır.
            let stale = hotkey::stale_session();
            if suspect.replace(stale) == stale
                && let Some(id) = stale
            {
                hotkey::end(id);
                with(|c| c.dismiss());
            }
        });
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(2.0, true, &check) };
    }

    fn add_status_item(&self, mtm: MainThreadMarker) {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = item.button(mtm) {
            let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("rectangle.stack"),
                Some(ns_string!("Sekme")),
            );
            match icon {
                Some(icon) => button.setImage(Some(&icon)),
                None => button.setTitle(ns_string!("⇥")),
            }
        }
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        item.setMenu(Some(&menu));
        *self.ivars().borrow_mut() = Some(item);
    }

    fn fill_menu(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        let add = |title: &str, action, key: &str| {
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    action,
                    &NSString::from_str(key),
                )
            };
            menu.addItem(&item);
            item
        };
        let add_own = |title: &str, action| {
            let item = add(title, Some(action), "");
            unsafe { item.setTarget(Some(self)) };
            item
        };

        let check = |item: &NSMenuItem, on| {
            item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
        };
        let set = hotkey::MODIFIERS.load(SeqCst);

        menu.removeAllItems();
        add(&format!("Sekme: pencereler için {} + Tab", symbols(set)), None, "");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        if !unsafe { AXIsProcessTrusted() } {
            add_own("⚠️ Erişilebilirlik izni ver (gerekli)…", sel!(askAccessibility:));
        }
        if !CGPreflightScreenCaptureAccess() {
            add_own("⚠️ Ekran Kaydı izni ver (önizlemeler için)…", sel!(askScreenRecording:));
        }
        add("Kısayol tuşu (birden fazla seçilebilir):", None, "");
        for (m, symbol, name) in modifier::ALL {
            let title = format!("{symbol} {name} + Tab");
            // Son kalan tuş kapatılamaz; menüde soluk görünür.
            let item = if set == m {
                add(&title, None, "")
            } else {
                add_own(&title, sel!(toggleModifier:))
            };
            item.setTag(m.into());
            item.setIndentationLevel(1);
            check(&item, set & m != 0);
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let same_app = match modifier::for_same_app(set) {
            0 => add("Tab'ın üstündeki tuş: ⌥ ile kullanılamaz, yazı yazar", None, ""),
            usable => add_own(
                &format!("{} + Tab'ın üstündeki tuş: aynı uygulamanın pencereleri", symbols(usable)),
                sel!(toggleSameApp:),
            ),
        };
        check(&same_app, modifier::for_same_app(set) != 0 && hotkey::SAME_APP_ENABLED.load(SeqCst));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Sekme'den Çık", Some(sel!(terminate:)), "q");
    }
}

fn became_trusted() {
    if !hotkey::ensure_running() {
        eprintln!("sekme: klavye dinleyicisi kurulamadı");
    }
    windows::request_scan();
    // İki izin penceresi üst üste binmesin diye bu, ilk izinden sonra istenir.
    if !CGPreflightScreenCaptureAccess() {
        CGRequestScreenCaptureAccess();
    }
}

fn prompt_accessibility() {
    unsafe {
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(
            &[kAXTrustedCheckOptionPrompt],
            &[CFBoolean::new(true)],
        );
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
    }
}

fn open_settings(pane: &str) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(&url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

fn watch_workspace() {
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    let on = |name: &NSString, handler: fn()| {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| handler());
        // Dönen belirteç, uygulama ömrü boyunca merkez tarafından tutulur.
        unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) };
    };
    unsafe {
        on(NSWorkspaceDidActivateApplicationNotification, || {
            if let Some(pid) = front_pid() {
                windows::activated(pid);
            }
        });
        on(NSWorkspaceActiveSpaceDidChangeNotification, windows::request_scan);
        on(NSWorkspaceDidTerminateApplicationNotification, windows::request_scan);
        on(NSWorkspaceDidLaunchApplicationNotification, || {
            // Yeni uygulama AX isteklerine hemen yanıt vermeyebilir.
            for s in [1, 4] {
                after(Duration::from_secs(s), windows::request_scan);
            }
        });
    }
}

pub fn run(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let delegate = Delegate::alloc(mtm).set_ivars(RefCell::new(None));
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}

/// `--render`: paneli ekranda göstermeden, gerçek pencerelerle bir PNG'ye çizer.
pub fn render_png(mtm: MainThreadMarker, path: &str) -> Result<(), String> {
    use objc2_app_kit::NSBitmapImageFileType;
    use objc2_foundation::NSDictionary;

    NSApplication::sharedApplication(mtm);
    windows::scan_blocking();
    let mut c = Controller::new(mtm);
    c.session = Some(Session {
        id: 0,
        windows: Vec::new(),
        selected: 0,
        same_app: false,
        only_pid: None,
        layout: layout::Layout::default(),
        closed: Vec::new(),
    });
    c.load();
    let ids: Vec<u32> = c.session.iter().flat_map(|s| &s.windows).map(|w| w.id).collect();
    if ids.is_empty() {
        return Err("gösterilecek pencere yok".into());
    }
    if CGPreflightScreenCaptureAccess() {
        for id in ids {
            if let Some(image) = thumbs::capture_one(id, (580.0, 300.0)) {
                c.set_thumbnail(id, &image);
            }
        }
    }
    c.select(|s| layout::step(0, s.windows.len(), false, true));
    c.render();
    let bounds = c.view.bounds();
    let rep = c.view.bitmapImageRepForCachingDisplayInRect(bounds).ok_or("bitmap oluşturulamadı")?;
    c.view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("PNG oluşturulamadı")?;
    std::fs::write(path, png.to_vec()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::landing;

    #[test]
    fn releasing_after_a_close_lands_on_a_window_that_stays() {
        assert_eq!(landing(&[false, false, false], 1), Some(1));
        assert_eq!(landing(&[false, true, false], 1), Some(2));
        assert_eq!(landing(&[false, false, true], 2), Some(1));
        assert_eq!(landing(&[true, true], 0), None);
        assert_eq!(landing(&[], 0), None);
    }
}
