//! P4 step 6: every editor of the C++ device bundle opens in a window of a Rust host (a
//! `baseview` window as the parent, the way the app will hold it) and runs: it is shown, the
//! plugin's timers are served from the host's own timer, and it closes cleanly.
//!
//! It opens windows on the screen, so it runs only when asked:
//! `ZONUS_EDITOR_TOUR=1 ZONUS_DEVICES_CLAP=<ZonusDevices.clap> cargo test --test clap_editors`.
//! `ZONUS_EDITOR_SECONDS=<s>` keeps each editor up longer, for a person to look (tooltips, meters).
//! What a test cannot judge (does it look right, do tooltips show) stays the person's checkpoint.

use baseview::dpi::LogicalSize;
use baseview::{
    Event, EventStatus, HandlerError, TimerHandle, WindowContext, WindowHandler, WindowSettings,
    WindowSize,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zonus_plugin_api::*;
use zonus_plugin_host::clap::*;

#[derive(Debug, Default)]
struct Outcome {
    opened: Vec<(String, u32, u32)>,
    failed: Vec<(String, String)>,
    log_errors: u32,
}

struct Tour {
    ctx: WindowContext,
    parent: ParentWindow,
    queue: RefCell<Vec<PluginDescriptor>>,
    current: RefCell<Option<(ClapInstance, String, Instant)>>,
    dwell: Duration,
    outcome: Arc<Mutex<Outcome>>,
    format: ClapFormat,
}

impl Tour {
    fn close_current(&self) {
        if let Some((mut i, _, _)) = self.current.borrow_mut().take() {
            if let Some(e) = i.editor() {
                e.close();
            }
            self.outcome.lock().unwrap().log_errors += i.log_errors();
        }
    }

    fn open_next(&self) -> bool {
        let Some(desc) = self.queue.borrow_mut().pop() else {
            return false;
        };
        let name = desc.id.clone();
        let mut i = match self.format.instantiate_clap(&desc) {
            Ok(i) => i,
            Err(e) => {
                self.outcome
                    .lock()
                    .unwrap()
                    .failed
                    .push((name, e.to_string()));
                return true;
            }
        };
        let opened = match i.editor() {
            None => Err("no embeddable editor".to_string()),
            Some(e) => e
                .open(self.parent, self.ctx.scale_factor())
                .map(|_| e.preferred_size())
                .map_err(|e| e.to_string()),
        };
        match opened {
            Ok((w, h)) => {
                let _ = self
                    .ctx
                    .resize(LogicalSize::new(f64::from(w), f64::from(h)));
                if let Some(e) = i.editor() {
                    e.set_size(w, h);
                }
                self.outcome
                    .lock()
                    .unwrap()
                    .opened
                    .push((name.clone(), w, h));
                *self.current.borrow_mut() = Some((i, name, Instant::now()));
            }
            Err(why) => self.outcome.lock().unwrap().failed.push((name, why)),
        }
        true
    }
}

impl WindowHandler for Tour {
    fn draw(&self) -> Result<(), HandlerError> {
        Ok(())
    }

    fn resized(&self, _: WindowSize) -> Result<(), HandlerError> {
        Ok(())
    }

    fn on_event(&self, _: Event) -> EventStatus {
        EventStatus::Ignored
    }

    fn on_timer(&self, _: &TimerHandle) {
        let due = match self.current.borrow_mut().as_mut() {
            Some((i, _, since)) => {
                // The plugin's own timers and callbacks, from the host's loop.
                i.on_main_thread();
                since.elapsed() >= self.dwell
            }
            None => true,
        };
        if due {
            self.close_current();
            if !self.open_next() {
                self.ctx.request_close();
            }
        }
    }
}

pub fn main() {
    if std::env::var_os("ZONUS_EDITOR_TOUR").is_none() {
        println!(
            "(ZONUS_EDITOR_TOUR is not set: the editors are not opened; this opens windows on the screen)"
        );
        return;
    }
    let Some(bundle) = std::env::var_os("ZONUS_DEVICES_CLAP") else {
        println!("(ZONUS_DEVICES_CLAP is not set)");
        return;
    };
    let mut found = ClapFormat::scan_file(std::path::Path::new(&bundle)).expect("the bundle opens");
    found.reverse(); // popped from the back: registry order on screen
    let total = found.len();
    let dwell = Duration::from_secs_f64(
        std::env::var("ZONUS_EDITOR_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0.4),
    );
    let outcome = Arc::new(Mutex::new(Outcome::default()));
    let shared = outcome.clone();
    let settings = WindowSettings::new()
        .with_title("Zonus device editors")
        .with_size(LogicalSize::new(800.0, 500.0));
    let window = baseview::Window::create(settings, move |ctx: WindowContext| {
        let parent = match ctx.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::AppKit(h)) => ParentWindow::AppKit(h.ns_view.as_ptr() as usize),
            Ok(RawWindowHandle::Win32(h)) => ParentWindow::Win32(h.hwnd.get() as usize),
            // c_ulong: 64 bits on macOS and Linux, 32 on Windows.
            #[allow(clippy::unnecessary_cast)]
            Ok(RawWindowHandle::Xlib(h)) => ParentWindow::X11(h.window as u64),
            Ok(RawWindowHandle::Xcb(h)) => ParentWindow::X11(u64::from(h.window.get())),
            _ => return Err(HandlerError::from_boxed("no native parent view".into())),
        };
        ctx.create_timer(Duration::from_millis(16))
            .map_err(|e| HandlerError::from_boxed(Box::new(e)))?;
        Ok(Tour {
            ctx,
            parent,
            queue: RefCell::new(found),
            current: RefCell::new(None),
            dwell,
            outcome: shared,
            format: ClapFormat::new(),
        })
    })
    .expect("a window");
    let started = Instant::now();
    window.run_until_closed().expect("the window runs");
    let o = outcome.lock().unwrap();
    for (name, w, h) in &o.opened {
        println!("  ok   : {name} {w}x{h}");
    }
    for (name, why) in &o.failed {
        println!("  FAIL : {name}: {why}");
    }
    println!(
        "{} of {total} editors opened, ran and closed in {:.1} s; {} plugin log errors",
        o.opened.len(),
        started.elapsed().as_secs_f64(),
        o.log_errors
    );
    if o.opened.len() != total || !o.failed.is_empty() || o.log_errors != 0 {
        return crate::fail();
    }
    println!("ALL EDITORS OPENED");
}
