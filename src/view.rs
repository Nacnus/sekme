//! Panelin içeriği: önizleme kutularını çizer ve fareyi dinler.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSCompositingOperation, NSEvent, NSFont, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSImageSymbolConfiguration, NSLineBreakMode,
    NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSStringDrawing, NSTrackingArea,
    NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize, NSString, ns_string};

use crate::app;
use crate::layout::{HEADER, INSET, Layout, Rect};
use crate::windows::State;

pub struct Tile {
    /// Pencerenin kimliği.
    pub id: u32,
    pub title: String,
    pub icon: Option<Retained<NSImage>>,
    pub thumbnail: Option<Retained<NSImage>>,
    pub state: State,
}

#[derive(Default)]
pub struct Content {
    pub tiles: Vec<Tile>,
    pub layout: Layout,
    pub selected: usize,
    pressed: Option<Target>,
}

/// Farenin bastığı yer. Kutular bu sırada kayabildiği için sıra değil pencere tutulur.
#[derive(Clone, Copy, PartialEq)]
enum Target {
    Tile(u32),
    Close(u32),
}

impl Content {
    /// Kapatma düğmesi yalnızca seçili kutuda görünür, yalnızca orada tıklanır.
    fn target(&self, x: f64, y: f64) -> Option<(usize, Target)> {
        let i = self.layout.hit(x, y)?;
        let id = self.tiles.get(i)?.id;
        let close = i == self.selected && self.layout.tiles[i].close_button().contains(x, y);
        Some((i, if close { Target::Close(id) } else { Target::Tile(id) }))
    }
}

define_class!(
    // SAFETY: NSView'in alt sınıflar için ek koşulu yok; Drop uygulanmıyor.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SekmeSwitcherView"]
    #[ivars = RefCell<Content>]
    pub struct SwitcherView;

    impl SwitcherView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _: NSRect) {
            let content = self.ivars().borrow();
            for (i, (tile, rect)) in content.tiles.iter().zip(&content.layout.tiles).enumerate() {
                draw_tile(tile, rect, i == content.selected);
            }
        }

        // Panel, duran imlecin altında açılabilir; seçim yalnızca fare gerçekten
        // hareket ederse değişsin diye mouseEntered kullanılmıyor.
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if let Some((i, _)) = self.target_at(event) {
                app::hovered(i);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let target = self.target_at(event).map(|(_, target)| target);
            self.ivars().borrow_mut().pressed = target;
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let pressed = self.ivars().borrow_mut().pressed.take();
            let Some((i, target)) = self.target_at(event) else { return };
            if pressed != Some(target) {
                return;
            }
            match target {
                Target::Tile(_) => app::clicked(i),
                // Çift tıklamanın ikincisi, kayıp gelen sıradaki pencereyi kapatmasın.
                Target::Close(_) if event.clickCount() == 1 => app::close_clicked(i),
                Target::Close(_) => {}
            }
        }
    }
);

impl SwitcherView {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::default());
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                NSRect::ZERO,
                NSTrackingAreaOptions::MouseMoved
                    | NSTrackingAreaOptions::ActiveAlways
                    | NSTrackingAreaOptions::InVisibleRect,
                Some(&this),
                None,
            )
        };
        this.addTrackingArea(&area);
        this
    }

    pub fn update(&self, change: impl FnOnce(&mut Content)) {
        change(&mut self.ivars().borrow_mut());
        self.setNeedsDisplay(true);
    }

    fn target_at(&self, event: &NSEvent) -> Option<(usize, Target)> {
        let p = self.convertPoint_fromView(event.locationInWindow(), None);
        self.ivars().borrow().target(p.x, p.y)
    }
}

fn ns_rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn rounded(rect: NSRect, radius: f64) -> Retained<NSBezierPath> {
    NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius)
}

fn draw_image(image: &NSImage, rect: NSRect, alpha: f64) {
    unsafe {
        image.drawInRect_fromRect_operation_fraction_respectFlipped_hints(
            rect,
            NSRect::ZERO,
            NSCompositingOperation::SourceOver,
            alpha,
            true,
            None,
        );
    }
}

/// `size` boyutunu, oranını koruyarak `area` içine ortalar.
fn fit(size: NSSize, area: NSRect) -> NSRect {
    let scale = (area.size.width / size.width).min(area.size.height / size.height);
    let (w, h) = (size.width * scale, size.height * scale);
    ns_rect(
        area.origin.x + (area.size.width - w) / 2.0,
        area.origin.y + (area.size.height - h) / 2.0,
        w,
        h,
    )
}

fn draw_tile(tile: &Tile, r: &Rect, selected: bool) {
    let frame = ns_rect(r.x, r.y, r.w, r.h);
    if selected {
        let accent = NSColor::controlAccentColor();
        accent.colorWithAlphaComponent(0.30).setFill();
        rounded(frame, 12.0).fill();
        accent.setStroke();
        let border = rounded(ns_rect(r.x + 1.0, r.y + 1.0, r.w - 2.0, r.h - 2.0), 11.0);
        border.setLineWidth(2.0);
        border.stroke();
    }

    let (x, y, w) = (r.x + INSET, r.y + INSET, r.w - 2.0 * INSET);
    const ICON: f64 = 18.0;
    if let Some(icon) = &tile.icon {
        draw_image(icon, ns_rect(x, y, ICON, ICON), 1.0);
    }

    let badge = match tile.state {
        State::Normal => None,
        State::Minimized => Some(ns_string!("minus.circle.fill")),
        State::Hidden => Some(ns_string!("eye.slash.fill")),
        State::OtherSpace => Some(ns_string!("rectangle.on.rectangle")),
    }
    .and_then(|name| symbol(name, &NSColor::secondaryLabelColor()));
    let mut text_w = w - ICON - 6.0;
    if selected && let Some(close) = symbol(ns_string!("xmark.circle.fill"), &NSColor::labelColor()) {
        const CLOSE: f64 = 17.0;
        draw_image(&close, fit(close.size(), ns_rect(x + w - CLOSE, y + 0.5, CLOSE, CLOSE)), 1.0);
        text_w -= CLOSE + 5.0;
    }
    const BADGE: f64 = 13.0;
    if let Some(badge) = badge
        && text_w >= BADGE
    {
        let right = x + ICON + 6.0 + text_w;
        draw_image(&badge, fit(badge.size(), ns_rect(right - BADGE, y + 2.5, BADGE, BADGE)), 1.0);
        text_w -= BADGE + 5.0;
    }
    draw_title(&tile.title, ns_rect(x + ICON + 6.0, y + 1.0, text_w.max(0.0), 17.0));

    let area = ns_rect(x, y + HEADER, w, r.y + r.h - INSET - y - HEADER);
    match (&tile.thumbnail, &tile.icon) {
        (Some(thumb), _) => {
            let rect = fit(thumb.size(), area);
            NSGraphicsContext::saveGraphicsState_class();
            rounded(rect, 6.0).addClip();
            draw_image(thumb, rect, if tile.state == State::Normal { 1.0 } else { 0.75 });
            NSGraphicsContext::restoreGraphicsState_class();
        }
        (None, icon) => {
            NSColor::labelColor().colorWithAlphaComponent(0.06).setFill();
            rounded(area, 6.0).fill();
            if let Some(icon) = icon {
                let side = (area.size.height * 0.5).min(area.size.width * 0.5);
                let center = ns_rect(
                    area.origin.x + (area.size.width - side) / 2.0,
                    area.origin.y + (area.size.height - side) / 2.0,
                    side,
                    side,
                );
                draw_image(icon, center, 1.0);
            }
        }
    }
}

fn symbol(name: &NSString, color: &NSColor) -> Option<Retained<NSImage>> {
    // Şablon semboller doğrudan çizilince siyah kalır; rengi temadan al.
    let color = NSImageSymbolConfiguration::configurationWithHierarchicalColor(color);
    NSImage::imageWithSystemSymbolName_accessibilityDescription(name, None)?
        .imageWithSymbolConfiguration(&color)
}

fn draw_title(title: &str, rect: NSRect) {
    let style = NSMutableParagraphStyle::new();
    style.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let font = NSFont::systemFontOfSize(12.0);
    let color = NSColor::labelColor();
    unsafe {
        let attributes = NSDictionary::<NSString, AnyObject>::from_slices(
            &[NSFontAttributeName, NSForegroundColorAttributeName, NSParagraphStyleAttributeName],
            &[font.as_ref(), color.as_ref(), style.as_ref()],
        );
        NSString::from_str(title).drawInRect_withAttributes(rect, Some(&attributes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::compute;

    #[test]
    fn close_target_exists_only_on_the_selected_tile_and_names_its_window() {
        let tile = |id| Tile { id, title: String::new(), icon: None, thumbnail: None, state: State::Normal };
        let mut content = Content {
            tiles: vec![tile(7), tile(8)],
            layout: compute(&[(1000.0, 700.0); 2], 1300.0, 800.0),
            ..Content::default()
        };
        let close = content.layout.tiles[0].close_button();
        let (x, y) = (close.x + 5.0, close.y + 5.0);
        assert!(content.target(x, y) == Some((0, Target::Close(7))));
        content.selected = 1;
        assert!(content.target(x, y) == Some((0, Target::Tile(7))));
        // Liste kayınca aynı nokta artık başka bir pencereyi gösterir.
        content.tiles.remove(0);
        content.selected = 0;
        assert!(content.target(x, y) == Some((0, Target::Close(8))));
        assert!(content.target(1.0, 1.0).is_none());
    }
}
