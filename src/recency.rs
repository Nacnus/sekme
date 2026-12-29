//! Pencerelerin son kullanılma sırası: en son durulan pencereler hep yan yana.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Seçilen pencere öne gelene kadar macOS hâlâ eskisini önde bildirir.
const SETTLE: Duration = Duration::from_millis(600);
/// Odak bir pencerede en az bu kadar kalırsa kullanılmış sayılır. Uygulama öne
/// gelirken önce eski penceresini, hemen ardından istenen pencereyi bildirebilir;
/// aradaki pencere sıraya girmemeli.
const DWELL: Duration = Duration::from_millis(200);

#[derive(Default)]
pub struct Recency {
    /// Son kullanılandan eskiye pencere kimlikleri.
    order: Vec<u32>,
    /// Odağı yeni almış, henüz yeterince durulmamış pencere.
    pending: Option<(u32, Instant)>,
    /// Değiştiriciyle son seçilen pencere.
    chosen: Option<Chosen>,
}

struct Chosen {
    id: u32,
    pid: i32,
    at: Instant,
    /// Geçiş tamamlanana kadar önde görünebilecek uygulamalar: seçim sırasında önde
    /// olan ve henüz tamamlanmamış önceki seçimlerinkiler.
    passing: Vec<i32>,
}

impl Chosen {
    /// Bu uygulama geçiş sırasında önde görünebilir mi?
    fn expects(&self, pid: i32) -> bool {
        pid == self.pid || self.passing.contains(&pid)
    }
}

impl Recency {
    /// macOS odağın bu pencereye geçtiğini bildirdi.
    pub fn focused(&mut self, id: u32, pid: i32, now: Instant) {
        self.settle(now);
        // Aynı pencere için yinelenen bildirim süreyi baştan başlatmasın.
        if self.pending.is_some_and(|(pending, _)| pending == id) {
            return;
        }
        // Geçişe karışan uygulamaların bildirdiği başka pencere ara adım da olabilir,
        // kullanıcının hemen ardından tıkladığı pencere de. Süresi geçişin sonunda
        // başlar; ara adımsa o zamana dek seçilen pencerenin bildirimi onun yerini
        // alır. İlgisiz bir uygulamanın penceresi ara adım sayılmaz.
        let since = match &self.chosen {
            Some(c) if c.id != id && c.expects(pid) => now.max(c.at + SETTLE),
            _ => now,
        };
        self.pending = Some((id, since));
    }

    /// Kullanıcı değiştiricide bu pencereyi seçti.
    pub fn chose(&mut self, id: u32, pid: i32, front_pid: Option<i32>, now: Instant) {
        self.settle(now);
        self.pending = None;
        self.touch(id);
        let mut passing = match self.chosen.take() {
            Some(c) if now.saturating_duration_since(c.at) < SETTLE => {
                [c.passing, vec![c.pid]].concat()
            }
            _ => Vec::new(),
        };
        passing.extend(front_pid);
        self.chosen = Some(Chosen { id, pid, at: now, passing });
    }

    /// Az önce seçilen ama henüz öne gelmemiş olabilecek pencere ve uygulaması.
    /// Önde ilgisiz bir uygulama varsa kullanıcı çoktan başka yere geçmiştir.
    pub fn settling(&self, front_pid: Option<i32>, now: Instant) -> Option<(u32, i32)> {
        self.chosen
            .as_ref()
            .filter(|c| now.saturating_duration_since(c.at) < SETTLE)
            .filter(|c| front_pid.is_none_or(|f| c.expects(f)))
            .map(|c| (c.id, c.pid))
    }

    /// Yeterince durulmuş pencereyi sıraya geçirir.
    pub fn settle(&mut self, now: Instant) {
        if let Some((id, at)) = self.pending
            && now.saturating_duration_since(at) >= DWELL
        {
            self.pending = None;
            self.touch(id);
        }
    }

    pub fn touch(&mut self, id: u32) {
        self.order.retain(|x| *x != id);
        self.order.insert(0, id);
    }

    /// Odağın bilinen son yeri; üzerinde henüz yeterince durulmamış olabilir.
    pub fn latest(&self) -> Option<u32> {
        self.pending.map(|(id, _)| id).or_else(|| self.order.first().copied())
    }

    /// Kapanan pencereleri unutur. Şu an gösterilmeyen ama hâlâ var olanlar yerini korur.
    pub fn retain_alive(&mut self, alive: &HashSet<u32>) {
        // Boş liste, pencere kalmadığını değil sorgunun başarısız olduğunu gösterir.
        if alive.is_empty() {
            return;
        }
        self.order.retain(|x| alive.contains(x));
        self.pending = self.pending.filter(|(id, _)| alive.contains(id));
        if self.chosen.as_ref().is_some_and(|c| !alive.contains(&c.id)) {
            self.chosen = None;
        }
    }

    /// Öğeleri son kullanılandan eskiye dizer; bilinmeyenler kendi sıralarıyla sona gider.
    pub fn sort<T>(&mut self, items: &mut [T], id: impl Fn(&T) -> u32) {
        let rank: HashMap<u32, usize> =
            self.order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        items.sort_by_key(|item| rank.get(&id(item)).copied().unwrap_or(usize::MAX));
        self.order.extend(items.iter().map(id).filter(|id| !rank.contains_key(id)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHROME: i32 = 10;
    const OTHER: i32 = 20;
    const THIRD: i32 = 30;

    fn order(r: &mut Recency, items: &[u32]) -> Vec<u32> {
        let mut out = items.to_vec();
        r.retain_alive(&items.iter().copied().collect());
        r.sort(&mut out, |x| *x);
        out
    }

    fn ms(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn recent_windows_come_first_and_unknown_keep_order() {
        let mut r = Recency { order: vec![4, 99, 2], ..Recency::default() };
        assert_eq!(order(&mut r, &[1, 2, 3, 4, 5]), [4, 2, 1, 3, 5]);
        r.touch(3);
        assert_eq!(order(&mut r, &[1, 2, 3, 4, 5]), [3, 4, 2, 1, 5]);
    }

    /// 1 ve 2 Chrome'da, 3 başka uygulamada. 3'ten 2'ye geçerken Chrome önce 1'i bildirir.
    #[test]
    fn window_announced_on_the_way_does_not_come_between() {
        let t = Instant::now();
        let mut r = Recency { order: vec![3, 2, 1], ..Recency::default() };
        r.chose(2, CHROME, Some(OTHER), t);
        r.focused(1, CHROME, ms(t, 40));
        r.focused(2, CHROME, ms(t, 90));
        r.settle(ms(t, 2000));
        assert_eq!(order(&mut r, &[1, 2, 3]), [2, 3, 1]);
    }

    #[test]
    fn clicking_a_window_skips_the_one_that_flashed_by() {
        let t = Instant::now();
        let mut r = Recency { order: vec![3, 2, 1], ..Recency::default() };
        r.focused(1, CHROME, t);
        r.focused(2, CHROME, ms(t, 50));
        r.settle(ms(t, 400));
        assert_eq!(order(&mut r, &[1, 2, 3]), [2, 3, 1]);
        // Üzerinde durulan pencere ise, ardından başkasına geçilse de sıraya girer.
        r.focused(1, CHROME, ms(t, 1000));
        r.focused(3, OTHER, ms(t, 5000));
        r.settle(ms(t, 9000));
        assert_eq!(order(&mut r, &[1, 2, 3]), [3, 1, 2]);
    }

    #[test]
    fn two_windows_of_one_app_alternate() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2, 3], ..Recency::default() };
        for (i, expected) in [[2, 1, 3], [1, 2, 3], [2, 1, 3]].into_iter().enumerate() {
            let now = ms(t, 3000 * i as u64);
            r.chose(expected[0], CHROME, Some(CHROME), now);
            r.focused(expected[0], CHROME, ms(now, 60));
            r.settle(ms(now, 1000));
            assert_eq!(order(&mut r, &[1, 2, 3]), expected);
        }
    }

    #[test]
    fn repeated_announcements_do_not_restart_the_clock() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2], ..Recency::default() };
        r.focused(2, CHROME, t);
        r.focused(2, CHROME, ms(t, 150));
        r.settle(ms(t, 250));
        assert_eq!(r.latest(), Some(2));
    }

    #[test]
    fn window_missing_for_a_moment_keeps_its_place() {
        let mut r = Recency { order: vec![1, 2, 3], ..Recency::default() };
        let mut shown = vec![1, 3];
        r.retain_alive(&HashSet::from([1, 2, 3]));
        r.sort(&mut shown, |x| *x);
        assert_eq!(order(&mut r, &[3, 2, 1]), [1, 2, 3]);
        // Başarısız sorgu sırayı silmez, kapanan pencere ise unutulur.
        r.retain_alive(&HashSet::new());
        assert_eq!(r.order, [1, 2, 3]);
        order(&mut r, &[1, 3]);
        assert_eq!(r.order, [1, 3]);
    }

    /// 2 seçildikten 400 ms sonra 3'e tıklanıp orada çalışılıyor, ardından 4'e geçiliyor.
    #[test]
    fn window_clicked_right_after_a_choice_is_remembered() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2, 3, 4], ..Recency::default() };
        r.chose(2, CHROME, Some(OTHER), t);
        r.focused(2, CHROME, ms(t, 60));
        r.focused(3, OTHER, ms(t, 400));
        r.focused(4, THIRD, ms(t, 60_000));
        r.settle(ms(t, 61_000));
        assert_eq!(order(&mut r, &[1, 2, 3, 4]), [4, 3, 2, 1]);
    }

    /// 2 seçildikten hemen sonra ilgisiz bir uygulamadaki 4'e tıklanıp orada kısa süre
    /// duruluyor, geçiş süresi dolar dolmaz da 3'e geçiliyor.
    #[test]
    fn unrelated_app_clicked_right_after_a_choice_needs_no_extra_time() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2, 3, 4], ..Recency::default() };
        r.chose(2, CHROME, Some(OTHER), t);
        r.focused(4, THIRD, ms(t, 150));
        r.focused(3, OTHER, ms(t, 750));
        r.settle(ms(t, 2000));
        assert_eq!(order(&mut r, &[1, 2, 3, 4]), [3, 4, 2, 1]);
    }

    #[test]
    fn window_opened_right_after_a_choice_is_remembered() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2, 3], ..Recency::default() };
        r.chose(2, CHROME, Some(OTHER), t);
        r.focused(9, CHROME, ms(t, 500));
        r.focused(1, CHROME, ms(t, 60_000));
        r.settle(ms(t, 61_000));
        assert_eq!(order(&mut r, &[1, 2, 3, 9]), [1, 9, 2, 3]);
    }

    #[test]
    fn choice_settles_only_while_the_switch_is_under_way() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2], ..Recency::default() };
        r.chose(2, CHROME, Some(OTHER), t);
        let chosen = Some((2, CHROME));
        assert_eq!(r.settling(Some(OTHER), ms(t, 100)), chosen);
        assert_eq!(r.settling(Some(CHROME), ms(t, 100)), chosen);
        assert_eq!(r.settling(Some(THIRD), ms(t, 100)), None);
        assert_eq!(r.settling(Some(CHROME), ms(t, 700)), None);
        // Hızlıca geri dönülürken ilk seçilen uygulama bir an öne gelebilir.
        r.chose(1, OTHER, Some(OTHER), ms(t, 200));
        assert_eq!(r.settling(Some(CHROME), ms(t, 300)), Some((1, OTHER)));
        // Seçilen pencere kapandı.
        r.retain_alive(&HashSet::from([2]));
        assert_eq!(r.settling(Some(OTHER), ms(t, 300)), None);
    }

    #[test]
    fn latest_is_where_the_focus_is_even_before_dwelling() {
        let t = Instant::now();
        let mut r = Recency { order: vec![1, 2], ..Recency::default() };
        assert_eq!(r.latest(), Some(1));
        r.focused(2, CHROME, t);
        assert_eq!(r.latest(), Some(2));
    }
}
