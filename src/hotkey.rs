//! Genel klavye kısayolu.
//!
//! Olay dinleyicisi (event tap) kendi thread'inde çalışır: buradaki her gecikme
//! tüm sistemin klavyesini geciktireceği için yalnızca karar verir, işi ana
//! thread'e bırakır.

use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::sync::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

use dispatch2::DispatchQueue;
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes,
    kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};

use crate::{app, sys};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    /// `session`, bu oturumu sonradan `end` ile bitirebilmek içindir.
    Open { reverse: bool, same_app: bool, session: u64 },
    Step { reverse: bool, repeat: bool },
    Row { down: bool },
    Confirm,
    Cancel,
    /// Panel açıkken basılan harf (sanal tuş kodu): kapat, küçült, gizle, çık.
    Key(u16),
}

/// "⌘ + Tab'ın üstündeki tuş" kısayolu açık mı?
pub static SAME_APP_ENABLED: AtomicBool = AtomicBool::new(false);

mod key {
    pub const TAB: u16 = 48;
    pub const ESCAPE: u16 = 53;
    pub const RETURN: u16 = 36;
    pub const ENTER: u16 = 76;
    pub const SPACE: u16 = 49;
    pub const LEFT: u16 = 123;
    pub const RIGHT: u16 = 124;
    pub const DOWN: u16 = 125;
    pub const UP: u16 = 126;
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Down,
    Up,
    Flags,
}

#[derive(Clone, Copy)]
struct Input {
    kind: Kind,
    code: u16,
    /// ⌘ basılı mı?
    command: bool,
    shift: bool,
    /// ⌥ veya ⌃ basılı: bu bizim kısayolumuz değil.
    other: bool,
    repeat: bool,
    /// "Aynı uygulama" tuşu (özellik kapalıysa hep `false`).
    same_app: bool,
}

#[derive(Default)]
struct Machine {
    active: bool,
    /// Son açılan oturumun numarası.
    session: u64,
    /// Yuttuğumuz tuş basışları: yalnızca bunların bırakılması da yutulur, böylece
    /// alttaki uygulama hiçbir tuşu basılı kalmış sanmaz.
    swallowed: u128,
}

impl Machine {
    /// Olayın karşılığı olan komut ve olayın yutulup yutulmayacağı.
    fn handle(&mut self, e: Input) -> (Option<Command>, bool) {
        let bit = 1u128.checked_shl(e.code.into()).unwrap_or(0);
        match e.kind {
            Kind::Flags => {
                if self.active && !e.command {
                    self.active = false;
                    return (Some(Command::Confirm), false);
                }
                (None, false)
            }
            Kind::Up => {
                let ours = self.swallowed & bit != 0;
                self.swallowed &= !bit;
                (None, ours)
            }
            Kind::Down => {
                // Oturumu bitiren tuş hâlâ basılı: tekrarları yeni odaklanan pencereye gitmesin.
                if e.repeat && !self.active && self.swallowed & bit != 0 {
                    return (None, true);
                }
                // ⌘'un bırakıldığını kaçırmışız (ör. ekran kilidi). Yazılanlar "çık",
                // "kapat" gibi komutlara dönüşmesin.
                if self.active && !e.command {
                    self.active = false;
                    self.swallowed &= !bit;
                    return (Some(Command::Cancel), false);
                }
                let command = if self.active { self.navigate(e) } else { self.open(e) };
                let swallow = self.active || command.is_some();
                if swallow {
                    self.swallowed |= bit;
                } else {
                    self.swallowed &= !bit;
                }
                (command, swallow)
            }
        }
    }

    fn open(&mut self, e: Input) -> Option<Command> {
        if !e.command || e.other || !(e.code == key::TAB || e.same_app) {
            return None;
        }
        self.active = true;
        self.session += 1;
        Some(Command::Open { reverse: e.shift, same_app: e.same_app, session: self.session })
    }

    fn navigate(&mut self, e: Input) -> Option<Command> {
        let step = |reverse| Some(Command::Step { reverse, repeat: e.repeat });
        match e.code {
            _ if e.same_app => step(e.shift),
            key::TAB => step(e.shift),
            key::LEFT => step(true),
            key::RIGHT => step(false),
            key::UP | key::DOWN => Some(Command::Row { down: e.code == key::DOWN }),
            key::ESCAPE => {
                self.active = false;
                Some(Command::Cancel)
            }
            key::RETURN | key::ENTER | key::SPACE => {
                self.active = false;
                Some(Command::Confirm)
            }
            // ⌃⌘Q (ekranı kilitle) gibi kısayollar panel komutu değildir.
            _ if e.repeat || e.other => None,
            code => Some(Command::Key(code)),
        }
    }
}

struct Port(CFRetained<CFMachPort>);
// CGEventTapEnable her thread'den çağrılabilir.
unsafe impl Send for Port {}

struct Source(CFRetained<CFRunLoopSource>);
// Kurulduktan sonra yalnızca dinleyici thread'inde kullanılır.
unsafe impl Send for Source {}

static MACHINE: Mutex<Machine> = Mutex::new(Machine { active: false, session: 0, swallowed: 0 });
static TAP: Mutex<Option<Port>> = Mutex::new(None);

fn machine() -> MutexGuard<'static, Machine> {
    MACHINE.lock().unwrap_or_else(|e| e.into_inner())
}

fn tap() -> MutexGuard<'static, Option<Port>> {
    TAP.lock().unwrap_or_else(|e| e.into_inner())
}

/// Oturumu klavye dışından (fareyle) bitirir. Bu arada yeni bir oturum açıldıysa
/// ona dokunmaz.
pub fn end(session: u64) {
    let mut machine = machine();
    if machine.session == session {
        machine.active = false;
    }
}

/// Oturum açık göründüğü hâlde ⌘ basılı değilse oturumun numarası.
pub fn stale_session() -> Option<u64> {
    let machine = machine();
    let held = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState)
        .contains(CGEventFlags::MaskCommand);
    (machine.active && !held).then_some(machine.session)
}

/// Dinleyicinin çalışmasını sağlar: yoksa kurar, macOS kapattıysa yeniden açar.
/// Düzenli çağrılabilir. Erişilebilirlik izni yoksa `false` döner.
pub fn ensure_running() -> bool {
    let mut slot = tap();
    if let Some(port) = &*slot {
        if CGEvent::tap_is_enabled(&port.0) {
            return true;
        }
        CGEvent::tap_enable(&port.0, true);
        if CGEvent::tap_is_enabled(&port.0) {
            return true;
        }
    }
    remove(&mut slot);
    let mask = [CGEventType::KeyDown, CGEventType::KeyUp, CGEventType::FlagsChanged]
        .iter()
        .fold(0u64, |m, t| m | 1 << t.0);
    let port = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            mask,
            Some(callback),
            ptr::null_mut(),
        )
    };
    let Some(port) = port else { return false };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&port), 0) else {
        port.invalidate();
        return false;
    };
    let for_thread = (Port(port.clone()), Source(source));
    *slot = Some(Port(port));
    std::thread::Builder::new()
        .name("hotkey".into())
        .spawn(move || {
            let (port, source) = for_thread;
            let run_loop = CFRunLoop::current().expect("run loop yok");
            run_loop.add_source(Some(&source.0), unsafe { kCFRunLoopCommonModes });
            // Geçersizleşen port run loop'u uyandırmaz; arada bir bakılır.
            while port.0.is_valid() {
                CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 60.0, false);
            }
        })
        .expect("hotkey thread'i başlatılamadı");
    true
}

/// İzin geri alındığında dinleyici açık kalırsa macOS tuşları bekletebilir.
pub fn stop() {
    remove(&mut tap());
    machine().active = false;
}

fn remove(slot: &mut Option<Port>) {
    if let Some(port) = slot.take() {
        CGEvent::tap_enable(&port.0, false);
        // Dinleyici thread'i bunu en geç bir dakika içinde görüp biter.
        port.0.invalidate();
    }
}

unsafe extern "C-unwind" fn callback(
    _: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    _: *mut c_void,
) -> *mut CGEvent {
    let pass = event.as_ptr();
    let ev = Some(unsafe { event.as_ref() });

    let (kind, flags) = match ty {
        CGEventType::KeyDown => (Kind::Down, CGEvent::flags(ev)),
        CGEventType::KeyUp => (Kind::Up, CGEvent::flags(ev)),
        CGEventType::FlagsChanged => (Kind::Flags, CGEvent::flags(ev)),
        CGEventType::TapDisabledByTimeout => {
            // Bu arada ⌘ bırakılmış olabilir; olayı kaçırdıysak durumu tazele.
            if let Some(port) = &*tap() {
                CGEvent::tap_enable(&port.0, true);
            }
            (Kind::Flags, CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState))
        }
        _ => return pass,
    };
    let field = |f| CGEvent::integer_value_field(ev, f);
    let code = if kind == Kind::Flags { 0 } else { field(CGEventField::KeyboardEventKeycode) as u16 };
    let held = flags.contains(CGEventFlags::MaskCommand);
    let input = Input {
        kind,
        code,
        command: held,
        shift: flags.contains(CGEventFlags::MaskShift),
        other: flags.intersects(CGEventFlags::MaskAlternate | CGEventFlags::MaskControl),
        repeat: kind == Kind::Down && field(CGEventField::KeyboardEventAutorepeat) != 0,
        same_app: held
            && SAME_APP_ENABLED.load(SeqCst)
            && is_key_above_tab(code, || field(CGEventField::KeyboardEventKeyboardType)),
    };

    let (command, swallow) = machine().handle(input);
    if let Some(command) = command {
        DispatchQueue::main().exec_async(move || app::command(command));
    }
    if swallow { ptr::null_mut() } else { pass }
}

fn is_key_above_tab(code: u16, keyboard_type: impl Fn() -> i64) -> bool {
    const ANSI_GRAVE: u16 = 50;
    const ISO_SECTION: u16 = 10;
    match code {
        ANSI_GRAVE => !sys::keyboard_is_iso(keyboard_type()),
        ISO_SECTION => sys::keyboard_is_iso(keyboard_type()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 0;

    fn input(kind: Kind, code: u16, command: bool) -> Input {
        Input { kind, code, command, shift: false, other: false, repeat: false, same_app: false }
    }
    fn down(code: u16) -> Input {
        input(Kind::Down, code, true)
    }

    #[test]
    fn hold_tab_tab_release() {
        let mut m = Machine::default();
        assert_eq!(m.handle(input(Kind::Flags, 0, true)), (None, false));
        assert_eq!(
            m.handle(down(key::TAB)),
            (Some(Command::Open { reverse: false, same_app: false, session: 1 }), true)
        );
        assert_eq!(m.handle(input(Kind::Up, key::TAB, true)), (None, true));
        assert_eq!(
            m.handle(Input { shift: true, ..down(key::TAB) }),
            (Some(Command::Step { reverse: true, repeat: false }), true)
        );
        assert_eq!(m.handle(input(Kind::Flags, 0, false)), (Some(Command::Confirm), false));
        // ⌘, Tab'dan önce bırakıldı: Tab'ın bırakılması da uygulamaya gitmemeli.
        assert_eq!(m.handle(input(Kind::Up, key::TAB, false)), (None, true));
        assert!(!m.active);
    }

    #[test]
    fn ordinary_typing_is_untouched() {
        let mut m = Machine::default();
        for command in [false, true] {
            assert_eq!(m.handle(input(Kind::Down, A, command)), (None, false));
            assert_eq!(m.handle(input(Kind::Up, A, command)), (None, false));
        }
        assert_eq!(m.handle(input(Kind::Down, key::TAB, false)), (None, false));
        assert_eq!(m.handle(Input { other: true, ..down(key::TAB) }), (None, false));
    }

    #[test]
    fn key_held_before_opening_is_released_normally() {
        let mut m = Machine::default();
        assert_eq!(m.handle(input(Kind::Down, A, false)), (None, false));
        m.handle(down(key::TAB));
        assert_eq!(m.handle(input(Kind::Up, A, true)), (None, false));
    }

    #[test]
    fn escape_cancels_and_release_does_nothing() {
        let mut m = Machine::default();
        m.handle(down(key::TAB));
        assert_eq!(m.handle(down(key::ESCAPE)), (Some(Command::Cancel), true));
        assert_eq!(m.handle(input(Kind::Flags, 0, false)), (None, false));
    }

    #[test]
    fn key_still_held_after_the_session_never_reaches_the_app() {
        for end in [key::SPACE, key::RETURN, key::ESCAPE] {
            let mut m = Machine::default();
            m.handle(down(key::TAB));
            m.handle(down(end));
            assert_eq!(m.handle(Input { repeat: true, ..down(end) }), (None, true));
            assert_eq!(m.handle(input(Kind::Up, end, true)), (None, true));
            // Bırakıldıktan sonraki basış artık uygulamanındır.
            assert_eq!(m.handle(input(Kind::Down, end, false)), (None, false));
        }
        let mut m = Machine::default();
        m.handle(down(key::TAB));
        m.handle(input(Kind::Flags, 0, false));
        let held = Input { repeat: true, ..input(Kind::Down, key::TAB, false) };
        assert_eq!(m.handle(held), (None, true));
    }

    #[test]
    fn typing_after_a_missed_release_cancels_instead_of_acting() {
        const Q: u16 = 12;
        let mut m = Machine::default();
        m.handle(down(key::TAB));
        assert_eq!(m.handle(input(Kind::Down, Q, false)), (Some(Command::Cancel), false));
        assert_eq!(m.handle(input(Kind::Up, Q, false)), (None, false));
        assert_eq!(m.handle(input(Kind::Down, Q, false)), (None, false));
    }

    #[test]
    fn letters_act_once_while_open() {
        let mut m = Machine::default();
        m.handle(down(key::TAB));
        assert_eq!(m.handle(down(13)), (Some(Command::Key(13)), true));
        assert_eq!(m.handle(Input { repeat: true, ..down(13) }), (None, true));
        assert_eq!(m.handle(Input { other: true, ..down(12) }), (None, true));
    }
}
