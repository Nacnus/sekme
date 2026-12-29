//! Önizleme ızgarasının yerleşimi (saf hesap, AppKit'e bağlı değil).

pub const PADDING: f64 = 18.0;
pub const GAP: f64 = 8.0;
/// Seçim çerçevesi ile kutunun içeriği arasındaki boşluk.
pub const INSET: f64 = 10.0;
pub const HEADER: f64 = 26.0;

/// Kutunun köşesinden başlayan kapatma alanının kenarı.
const CLOSE_HIT: f64 = 32.0;

const THUMB_HEIGHT: f64 = 150.0;
/// Simge ile durum rozetinin yan yana sığdığı genişlik.
const MIN_CONTENT: f64 = 42.0;
const MIN_ASPECT: f64 = 0.85;
const MAX_ASPECT: f64 = 1.9;

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// Seçili kutunun sağ üst köşesindeki kapatma düğmesinin tıklama alanı.
    pub fn close_button(&self) -> Self {
        Self { x: self.x + self.w - CLOSE_HIT, y: self.y, w: CLOSE_HIT, h: CLOSE_HIT }
    }

    fn center_x(&self) -> f64 {
        self.x + self.w / 2.0
    }
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub tiles: Vec<Rect>,
    pub width: f64,
    pub height: f64,
}

/// Pencereleri satırlara dizer; sığmıyorsa sığana kadar önizlemeleri küçültür
/// (en küçük ekranda bile yaklaşık 200 pencereye yeter).
pub fn compute(windows: &[(f64, f64)], max_w: f64, max_h: f64) -> Layout {
    let mut scale = 1.0;
    loop {
        let layout = at_scale(windows, max_w, scale);
        if layout.height <= max_h || scale <= 0.1 {
            return layout;
        }
        scale -= 0.05;
    }
}

fn at_scale(windows: &[(f64, f64)], max_w: f64, scale: f64) -> Layout {
    let thumb_h = THUMB_HEIGHT * scale;
    let tile_h = (thumb_h + HEADER + 2.0 * INSET).round();
    let inner = max_w - 2.0 * PADDING;

    let mut rows: Vec<Vec<f64>> = Vec::new();
    let mut used = 0.0;
    for &(w, h) in windows {
        let aspect = if w > 0.0 && h > 0.0 { w / h } else { 1.6 };
        let tile_w = ((thumb_h * aspect.clamp(MIN_ASPECT, MAX_ASPECT)).max(MIN_CONTENT) + 2.0 * INSET).round();
        match rows.last_mut() {
            Some(row) if used + GAP + tile_w <= inner => {
                row.push(tile_w);
                used += GAP + tile_w;
            }
            _ => {
                rows.push(vec![tile_w]);
                used = tile_w;
            }
        }
    }

    let row_w = |row: &Vec<f64>| row.iter().sum::<f64>() + GAP * (row.len() - 1) as f64;
    let content = rows.iter().map(row_w).fold(0.0, f64::max);
    let mut tiles = Vec::with_capacity(windows.len());
    let mut y = PADDING;
    for row in &rows {
        let mut x = PADDING + ((content - row_w(row)) / 2.0).round();
        for &w in row {
            tiles.push(Rect { x, y, w, h: tile_h });
            x += w + GAP;
        }
        y += tile_h + GAP;
    }
    Layout { tiles, width: content + 2.0 * PADDING, height: y - GAP + PADDING }
}

impl Layout {
    pub fn hit(&self, x: f64, y: f64) -> Option<usize> {
        self.tiles.iter().position(|t| t.contains(x, y))
    }

    /// Yukarı/aşağı ok: komşu satırda yatayda en yakın kutu (uçlarda başa sarar).
    pub fn vertical(&self, from: usize, down: bool) -> usize {
        let Some(current) = self.tiles.get(from) else { return 0 };
        let mut rows: Vec<f64> = self.tiles.iter().map(|t| t.y).collect();
        rows.dedup();
        let row = rows.iter().position(|y| *y == current.y).unwrap_or(0);
        let step = if down { 1 } else { rows.len() - 1 };
        let target = rows[(row + step) % rows.len()];
        let distance = |i: &usize| (self.tiles[*i].center_x() - current.center_x()).abs();
        (0..self.tiles.len())
            .filter(|i| self.tiles[*i].y == target)
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .unwrap_or(from)
    }
}

/// Sekme/ok ile ilerleme. Tuş basılı tutuluyorsa uçta durur, tek basışta başa sarar.
pub fn step(from: usize, len: usize, reverse: bool, repeat: bool) -> usize {
    match (len, reverse) {
        (0, _) => 0,
        (_, false) if from + 1 < len => from + 1,
        (_, true) if from > 0 => from - 1,
        _ if repeat => from,
        (_, false) => 0,
        (_, true) => len - 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_stay_inside_and_do_not_overlap() {
        for n in 1..180 {
            let sizes: Vec<_> = (0..n).map(|i| (400.0 + 97.0 * (i % 13) as f64, 700.0)).collect();
            let l = compute(&sizes, 1300.0, 800.0);
            assert_eq!(l.tiles.len(), n);
            assert!(l.width <= 1300.0 && l.height <= 800.0, "{n}: {}x{}", l.width, l.height);
            for (i, a) in l.tiles.iter().enumerate() {
                assert!(a.x >= 0.0 && a.x + a.w <= l.width && a.y + a.h <= l.height);
                for b in &l.tiles[i + 1..] {
                    assert!(a.y != b.y || a.x + a.w <= b.x);
                }
            }
        }
    }

    #[test]
    fn extreme_window_shapes_are_clamped() {
        let l = compute(&[(5000.0, 40.0), (50.0, 3000.0), (0.0, 0.0)], 1300.0, 800.0);
        assert!(l.tiles.iter().all(|t| t.w > 100.0 && t.w < 320.0));
    }

    #[test]
    fn vertical_moves_between_rows_and_wraps() {
        let l = compute(&[(1000.0, 700.0); 8], 900.0, 2000.0);
        let first_of_second = l.tiles.iter().position(|t| t.y > l.tiles[0].y).unwrap();
        assert_eq!(l.vertical(0, true), first_of_second);
        assert_eq!(l.vertical(first_of_second, false), 0);
        assert!(l.tiles[l.vertical(0, false)].y > l.tiles[first_of_second].y);
        let single = compute(&[(1000.0, 700.0); 2], 900.0, 2000.0);
        assert_eq!(single.vertical(1, true), 1);
    }

    #[test]
    fn step_wraps_unless_key_is_held() {
        assert_eq!(step(0, 3, false, false), 1);
        assert_eq!(step(2, 3, false, false), 0);
        assert_eq!(step(2, 3, false, true), 2);
        assert_eq!(step(0, 3, true, false), 2);
        assert_eq!(step(0, 3, true, true), 0);
        assert_eq!(step(0, 0, false, false), 0);
    }

    #[test]
    fn hit_finds_tile() {
        let l = compute(&[(1000.0, 700.0); 3], 1300.0, 800.0);
        let t = l.tiles[1];
        assert_eq!(l.hit(t.x + 1.0, t.y + 1.0), Some(1));
        assert_eq!(l.hit(1.0, 1.0), None);
        let close = t.close_button();
        assert_eq!(l.hit(close.x, close.y), Some(1));
        assert_eq!(close.x + close.w, t.x + t.w);
        assert!(!close.contains(t.x + t.w / 2.0, t.y + t.h / 2.0));
    }
}
