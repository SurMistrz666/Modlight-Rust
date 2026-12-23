//! The event loop the app runs on: eframe's own, with two things put right for an app whose
//! main window is not on screen most of the time, though all the app does is done in that
//! window's frames.
//!
//! **A window opened from a hidden one ended the app.** The frames of a hidden window that
//! were put off are drawn when the loop wakes up for them (`new_events`), and there eframe has
//! no loop at hand to open windows with. A window that first comes up in such a frame (the
//! region overlay, a notice, a dialog) then made egui panic: "the user callback was never
//! called". See [`MainLoop::new_events`].
//!
//! **A hidden window's frames came late.** eframe draws the frames of a window that is not on screen at most ten times a second,
//! whoever asks for them (`INVISIBLE_WINDOW_REPAINT_INTERVAL`), so that a program asking
//! for every next frame does not spin while nobody looks. A region capture by hotkey takes
//! four: the press is read in one, the picture arrives in another, and the overlay's window
//! needs two more before it may be seen. Each waited its tenth of a second, and so the
//! screen froze nearly half a second after the keys were pressed. Here a frame somebody is
//! waiting for is drawn when it was asked for ([`prompt`], [`hurry`]); every other one waits
//! its turn as before.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use eframe::UserEvent;
use egui::ViewportId;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand;
use winit::window::{Window, WindowId};

/// Whether somebody waits for the main window's next frame.
static WANTED: AtomicBool = AtomicBool::new(false);

/// How often a stream of news may have its frame at once ([`prompt_at_times`]).
const STREAM: Duration = Duration::from_millis(200);

/// The way into the running loop from any thread.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

/// Draw a frame of the main window at once, on screen or not: somebody pressed a hotkey or
/// chose a command, or work they wait for is done. From any thread.
pub fn prompt(ctx: &egui::Context) {
    hurry();
    if let Some(proxy) = PROXY.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        // Straight to the loop: the context passes a request on only when none waits yet,
        // and one that waits its tenth of a second would swallow this one.
        let _ = proxy.send_event(UserEvent::RequestRepaint {
            viewport_id: ViewportId::ROOT,
            when: Instant::now(),
            cumulative_pass_nr: 0,
        });
    }
    ctx.request_repaint();
}

/// As [`prompt`], for news that may come in a stream (an upload's progress): a few of them
/// a second have their frame at once, the others wait as eframe has them wait.
pub fn prompt_at_times(ctx: &egui::Context) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_none_or(|last| last.elapsed() >= STREAM) {
        *last = Some(Instant::now());
        drop(last);
        prompt(ctx);
    } else {
        ctx.request_repaint();
    }
}

/// Draw the next frame when it is asked for, not when a hidden window's turn comes: a
/// capture is under way, or a notice fades.
pub fn hurry() {
    WANTED.store(true, Ordering::SeqCst);
}

/// eframe's `is_invisible_or_minimized`: the windows whose frames it holds back.
fn unseen(window: &Window) -> bool {
    window.is_visible() == Some(false) || window.is_minimized() == Some(true)
}

/// When `event` asks for a frame of the main window, if it does.
fn asks_for_main(event: &UserEvent) -> Option<Instant> {
    match event {
        UserEvent::RequestRepaint {
            viewport_id, when, ..
        } if *viewport_id == ViewportId::ROOT => Some(*when),
        _ => None,
    }
}

/// When to draw the frame `event` asks for if this loop does it: somebody waits (`wanted`)
/// for one of the main window, and that is not on screen (`hidden`), where eframe would let
/// it wait. One on screen stays eframe's, which asks the system for it at once: held back
/// here, it waits for the loop's turn, and on Windows none comes while a title bar is held
/// or a menu is open.
fn drawn_here(event: &UserEvent, wanted: bool, hidden: bool) -> Option<Instant> {
    asks_for_main(event).filter(|_| wanted && hidden)
}

/// The control flow that wakes the loop at `at` or, as `flow` says, before it.
fn no_later_than(flow: ControlFlow, at: Instant) -> ControlFlow {
    match flow {
        ControlFlow::Poll => ControlFlow::Poll,
        ControlFlow::WaitUntil(sooner) if sooner <= at => flow,
        _ => ControlFlow::WaitUntil(at),
    }
}

struct MainLoop<'a> {
    eframe: eframe::EframeWinitApplication<'a>,
    /// The main window, once it is there. Not kept alive: eframe drops its windows while
    /// the loop still runs.
    main: Rc<OnceCell<Weak<Window>>>,
    /// When to draw the frame that was asked for. At the earliest when the events at hand
    /// are done with: a frame asks for the next one, and drawn on the spot, one after
    /// another, they would leave no turn to the pointer and the keys.
    due: Option<Instant>,
}

impl MainLoop<'_> {
    fn draw_main(&mut self, event_loop: &ActiveEventLoop) {
        // Before the frame: it may want the next one too.
        WANTED.store(false, Ordering::SeqCst);
        let Some(main) = self.main.get().and_then(Weak::upgrade) else {
            return;
        };
        if unseen(&main) {
            // The system asks no hidden window to draw itself, so say it did.
            let id = main.id();
            drop(main);
            self.eframe
                .window_event(event_loop, id, WindowEvent::RedrawRequested);
        } else {
            main.request_redraw();
        }
    }
}

impl ApplicationHandler<UserEvent> for MainLoop<'_> {
    /// eframe looks here which windows are due a frame, and it takes the same look after
    /// every event. Only the second one can open windows (see the module's notes), so give
    /// it an event that means nothing instead: a repaint of a window that does not exist.
    fn new_events(&mut self, event_loop: &ActiveEventLoop, _cause: StartCause) {
        let nobody = UserEvent::RequestRepaint {
            viewport_id: ViewportId::from_hash_of("modlight-nobody"),
            when: Instant::now(),
            cumulative_pass_nr: 0,
        };
        self.eframe.user_event(event_loop, nobody);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.resumed(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let main = self.main.get().and_then(Weak::upgrade);
        let hidden = main.is_some_and(|main| unseen(&main));
        match drawn_here(&event, WANTED.load(Ordering::SeqCst), hidden) {
            Some(when) => self.due = Some(self.due.map_or(when, |due| due.min(when))),
            None => self.eframe.user_event(event_loop, event),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.eframe.window_event(event_loop, id, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.eframe.device_event(event_loop, id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.due.is_some_and(|due| due <= Instant::now()) {
            self.due = None;
            self.draw_main(event_loop);
        }
        self.eframe.about_to_wait(event_loop);
        if let Some(due) = self.due {
            event_loop.set_control_flow(no_later_than(event_loop.control_flow(), due));
        }
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.eframe.memory_warning(event_loop);
    }
}

/// `eframe::run_native` on this loop. Returns when the app is closed.
pub fn run(
    name: &str,
    mut options: eframe::NativeOptions,
    create: eframe::AppCreator<'static>,
) -> eframe::Result {
    let mut builder = EventLoop::<UserEvent>::with_user_event();
    if let Some(hook) = options.event_loop_builder.take() {
        hook(&mut builder);
    }
    let mut event_loop = builder.build()?;
    #[cfg(not(windows))]
    crate::platform::open::install();
    let main = Rc::new(OnceCell::new());
    let started = Rc::new(Cell::new(false));
    let create: eframe::AppCreator<'static> = {
        let (main, started) = (main.clone(), started.clone());
        Box::new(move |cc| {
            if let Some(window) = cc.winit_window() {
                let _ = main.set(Arc::downgrade(window));
            }
            let app = create(cc)?;
            started.set(true);
            Ok(app)
        })
    };
    let mut app = MainLoop {
        eframe: eframe::create_native(name, options, create, &event_loop),
        main,
        due: None,
    };
    let proxy = |proxy| *PROXY.lock().unwrap_or_else(|e| e.into_inner()) = proxy;
    proxy(Some(event_loop.create_proxy()));
    let result = event_loop.run_app_on_demand(&mut app);
    proxy(None);
    result?;
    if started.get() {
        Ok(())
    } else {
        // eframe keeps the error of a start that failed to itself here (no graphics card
        // that will do, say) and only writes it to the log.
        Err(eframe::Error::AppCreation(why_not_started().into()))
    }
}

/// The error eframe logged when it gave up.
fn why_not_started() -> String {
    const GAVE_UP: &str = "Exiting because of error: ";
    let log = modlight_core::debug_log::text();
    log.lines()
        .rev()
        .find_map(|line| line.split_once(GAVE_UP))
        .map_or_else(
            || "the window could not be opened".to_string(),
            |(_, error)| error.trim().to_string(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(viewport_id: ViewportId, when: Instant) -> UserEvent {
        UserEvent::RequestRepaint {
            viewport_id,
            when,
            cumulative_pass_nr: 7,
        }
    }

    #[test]
    fn a_frame_of_the_main_window_keeps_the_time_it_was_asked_for() {
        let now = Instant::now();
        let later = now + Duration::from_millis(16);
        assert_eq!(asks_for_main(&request(ViewportId::ROOT, now)), Some(now));
        assert_eq!(
            asks_for_main(&request(ViewportId::ROOT, later)),
            Some(later)
        );
        // The other windows are on screen, or need no frames of their own.
        let overlay = ViewportId::from_hash_of("region-overlay");
        assert_eq!(asks_for_main(&request(overlay, now)), None);
    }

    /// A frame of the main window on screen is never held back, whoever waits for it. On
    /// Windows it was then drawn only once the title bar was let go or the menu closed: a
    /// notice, the next step of a capture, an upload's progress stood still until then.
    #[test]
    fn only_a_hidden_windows_frame_is_held_back() {
        let now = Instant::now();
        let main = request(ViewportId::ROOT, now);
        assert_eq!(drawn_here(&main, true, true), Some(now));
        assert_eq!(drawn_here(&main, true, false), None);
        assert_eq!(drawn_here(&main, false, true), None, "nobody waits");
        let overlay = request(ViewportId::from_hash_of("region-overlay"), now);
        assert_eq!(drawn_here(&overlay, true, true), None);
    }

    #[test]
    fn the_loop_wakes_for_whichever_frame_comes_first() {
        let now = Instant::now();
        let later = now + Duration::from_millis(100);
        let until = ControlFlow::WaitUntil;
        assert_eq!(no_later_than(ControlFlow::Wait, now), until(now));
        assert_eq!(no_later_than(until(later), now), until(now));
        // eframe has a frame of another window due before ours.
        assert_eq!(no_later_than(until(now), later), until(now));
        assert_eq!(no_later_than(ControlFlow::Poll, later), ControlFlow::Poll);
    }

    #[test]
    fn asking_without_the_loop_still_asks_the_context() {
        // Tests and headless pictures run without it.
        let ctx = egui::Context::default();
        let asked = Arc::new(AtomicBool::new(false));
        let heard = asked.clone();
        ctx.set_request_repaint_callback(move |_| heard.store(true, Ordering::SeqCst));
        prompt(&ctx);
        assert!(asked.load(Ordering::SeqCst));
        assert!(WANTED.load(Ordering::SeqCst));
    }
}
