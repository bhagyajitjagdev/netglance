//! `--dump-ui SURFACE OUT.png`: renders one surface with fixture data to a PNG.
//!
//! Meant to run inside `tools/headless.sh`, which provides a private headless
//! compositor, so nothing appears on the desktop. It also works on a real
//! display, where the window shows briefly. Phase 0 has one surface, `test`;
//! the real screens arrive in Phase 4.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib, graphene};

/// Every surface that can be dumped.
pub const SURFACES: &[&str] = &["test"];

pub fn run(surface: &str, out: &Path) -> glib::ExitCode {
    if let Err(err) = gtk::init() {
        eprintln!("netglance: cannot open a display: {err}");
        return glib::ExitCode::FAILURE;
    }
    if let Err(err) = adw::init() {
        eprintln!("netglance: cannot start libadwaita: {err}");
        return glib::ExitCode::FAILURE;
    }
    let Some(window) = build(surface) else {
        eprintln!(
            "netglance: no surface called {surface:?}; known: {}",
            SURFACES.join(", ")
        );
        return glib::ExitCode::from(2);
    };
    match dump(&window, out) {
        Ok((w, h)) => {
            println!("{surface}: {w}x{h} -> {}", out.display());
            glib::ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("netglance: {surface}: {err}");
            glib::ExitCode::FAILURE
        }
    }
}

fn build(surface: &str) -> Option<gtk::Window> {
    match surface {
        "test" => Some(test_window()),
        _ => None,
    }
}

/// A plain libadwaita window, to prove the dump method itself.
fn test_window() -> gtk::Window {
    let page = adw::StatusPage::builder()
        .icon_name("network-transmit-receive-symbolic")
        .title("Netglance")
        .description("Window dump test")
        .build();
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&page));
    adw::Window::builder()
        .default_width(640)
        .default_height(400)
        .content(&view)
        .build()
        .upcast()
}

type DumpResult = Result<(i32, i32), String>;

/// Shows the window, waits for its second painted frame (so anything placed
/// on map has been laid out), renders it and saves a PNG.
fn dump(window: &gtk::Window, out: &Path) -> DumpResult {
    let main_loop = glib::MainLoop::new(None, false);
    let result: Rc<RefCell<Option<DumpResult>>> = Rc::default();

    window.connect_map({
        let main_loop = main_loop.clone();
        let result = result.clone();
        let out = out.to_path_buf();
        move |window| {
            let Some(clock) = window.frame_clock() else {
                result.replace(Some(Err("the window has no frame clock".into())));
                main_loop.quit();
                return;
            };
            let frames = Rc::new(Cell::new(0u32));
            let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
            let id = clock.connect_after_paint({
                let window = window.clone();
                let main_loop = main_loop.clone();
                let result = result.clone();
                let out = out.clone();
                let handler = handler.clone();
                move |clock| {
                    frames.set(frames.get() + 1);
                    if frames.get() < 2 {
                        clock.request_phase(gdk::FrameClockPhase::PAINT);
                        return;
                    }
                    if let Some(id) = handler.take() {
                        clock.disconnect(id);
                    }
                    let window = window.clone();
                    let main_loop = main_loop.clone();
                    let result = result.clone();
                    let out = out.clone();
                    glib::idle_add_local_once(move || {
                        result.replace(Some(render(&window, &out)));
                        main_loop.quit();
                    });
                }
            });
            handler.replace(Some(id));
        }
    });

    window.present();
    // The timeout clears its own id when it fires, so only a pending one is removed.
    let timeout: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let id = glib::timeout_add_local_once(std::time::Duration::from_secs(10), {
        let main_loop = main_loop.clone();
        let result = result.clone();
        let timeout = timeout.clone();
        move || {
            timeout.take();
            result.replace(Some(Err("timed out waiting for the first frame".into())));
            main_loop.quit();
        }
    });
    timeout.replace(Some(id));
    main_loop.run();
    if let Some(id) = timeout.take() {
        id.remove();
    }
    window.destroy();
    result.take().unwrap_or_else(|| Err("no result".into()))
}

fn render(window: &gtk::Window, out: &Path) -> DumpResult {
    let (w, h) = (window.width(), window.height());
    if w <= 0 || h <= 0 {
        return Err(format!("the window has no size ({w}x{h})"));
    }
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snapshot = gtk::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(w), f64::from(h));
    let node = snapshot.to_node().ok_or("nothing was drawn")?;
    let renderer = window.renderer().ok_or("the window has no renderer")?;
    let viewport = graphene::Rect::new(0.0, 0.0, w as f32, h as f32);
    let texture = renderer.render_texture(&node, Some(&viewport));
    if let Some(dir) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    texture
        .save_to_png(out)
        .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok((w, h))
}
