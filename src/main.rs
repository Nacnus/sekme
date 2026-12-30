//! Sekme: macOS için önizlemeli, kısayolu seçilebilen pencere değiştirici.

mod app;
mod hotkey;
mod layout;
mod recency;
mod sys;
mod thumbs;
mod view;
mod windows;

use objc2::MainThreadMarker;

fn main() {
    let mtm = MainThreadMarker::new().expect("main thread");
    sys::Ax::limit_timeout();
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--list"] => {
            windows::scan_blocking();
            for w in windows::list(&mut recency::Recency::default(), None).0 {
                println!("{:>7}  {:<11} {} | {}", w.id, format!("{:?}", w.state), w.app_name, w.title);
            }
        }
        ["--render", path] => {
            if let Err(e) = app::render_png(mtm, path) {
                eprintln!("sekme: {e}");
                std::process::exit(1);
            }
        }
        [] => app::run(mtm),
        _ => {
            eprintln!("Kullanım: sekme [--list | --render <dosya.png>]");
            std::process::exit(2);
        }
    }
}
