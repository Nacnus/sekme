//! Pencere önizlemeleri: arka planda yakalanır, gösterileceği boyuta küçültülür.

use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use dispatch2::DispatchQueue;
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGInterpolationQuality, CGPreflightScreenCaptureAccess,
};

use crate::{app, sys};

const WORKERS: usize = 4;

/// Verilen pencereleri yakalar; her görüntü hazır oldukça ana thread'e bildirilir.
/// `max` piksel cinsinden en büyük genişlik ve yüksekliktir.
pub fn capture(ids: Vec<u32>, max: (f64, f64)) {
    if !CGPreflightScreenCaptureAccess() {
        return;
    }
    let ids = Arc::new(ids);
    let next = Arc::new(AtomicUsize::new(0));
    for _ in 0..WORKERS.min(ids.len()) {
        let (ids, next) = (ids.clone(), next.clone());
        std::thread::spawn(move || {
            while let Some(&id) = ids.get(next.fetch_add(1, Relaxed)) {
                if let Some(image) = capture_one(id, max) {
                    DispatchQueue::main().exec_async(move || app::thumbnail_ready(id, image));
                }
            }
        });
    }
}

pub fn capture_one(id: u32, max: (f64, f64)) -> Option<CFRetained<CGImage>> {
    let image = sys::capture_window(id)?;
    let (w, h) = (CGImage::width(Some(&image)) as f64, CGImage::height(Some(&image)) as f64);
    if w < 2.0 || h < 2.0 {
        return None;
    }
    // Tam boyutlu görüntüyü her çizimde ölçeklemek paneli yavaşlatır.
    let scale = (max.0 / w).min(max.1 / h).min(1.0);
    let (w, h) = ((w * scale).ceil(), (h * scale).ceil());
    let space = CGColorSpace::new_device_rgb()?;
    let ctx = unsafe {
        CGBitmapContextCreate(
            ptr::null_mut(),
            w as usize,
            h as usize,
            8,
            0,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    let rect = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w, h));
    CGContext::draw_image(Some(&ctx), rect, Some(&image));
    CGBitmapContextCreateImage(Some(&ctx))
}
