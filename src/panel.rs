//! The quick-access panel: a search field over a list of results.
//!
//! It is a GPUI `PopUp` window (an NSPanel at popup level on every Space).
//! Opening it makes charlotte the active app, as Spotlight, Alfred and
//! Raycast do: macOS gives the input method (Caps Lock switching, Hangul
//! composition) only to the active app, and without it GPUI's field gets
//! bare jamo (ㄱㅖ instead of 계). Closing it with Esc or the hotkey hands
//! focus back to the app you were in; launching something or clicking into
//! another app leaves focus there.
//!
//! Keys: type to filter, ↑ ↓ (or ⌃P ⌃N) to choose, ↩ to run, Esc to close.
//! Clicking elsewhere closes it too.

use crate::log;
use crate::source::{self, Action, Item, Source};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Root};
use std::sync::Arc;
use std::time::Instant;

actions!(charlotte_panel, [SelectPrev, SelectNext, Dismiss]);

const CONTEXT: &str = "Panel";
const WIDTH: f32 = 680.;
const HEIGHT: f32 = 420.;
const ROW_HEIGHT: f32 = 44.;
const MAX_RESULTS: usize = 50;

pub fn bind_keys(cx: &mut App) {
    // The field keeps ↑ ↓ and Esc for itself; bindings for the field inside
    // the panel, registered after gpui-kit's, win (findings: gpui input
    // keeps arrow keys).
    let inner = Some("Panel > Input");
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, Some(CONTEXT)),
        KeyBinding::new("down", SelectNext, Some(CONTEXT)),
        KeyBinding::new("escape", Dismiss, Some(CONTEXT)),
        KeyBinding::new("up", SelectPrev, inner),
        KeyBinding::new("down", SelectNext, inner),
        KeyBinding::new("ctrl-p", SelectPrev, inner),
        KeyBinding::new("ctrl-n", SelectNext, inner),
        KeyBinding::new("escape", Dismiss, inner),
    ]);
}

/// What the hotkey saw before the panel opened.
#[derive(Clone, Debug)]
pub struct Opened {
    pub at: Instant,
    /// The app that was frontmost (name and pid): where a selection would be
    /// read from and where results get pasted back, later.
    pub frontmost: Option<(String, i32)>,
}

/// The open panel's window, if any, and the pid of the app that was
/// frontmost before it (focus goes back there on Esc).
struct PanelWindow(Option<(AnyWindowHandle, Option<i32>)>);
impl Global for PanelWindow {}

pub struct Sources(pub Arc<Vec<Box<dyn Source>>>);
impl Global for Sources {}

pub fn is_open(cx: &App) -> bool {
    cx.try_global::<PanelWindow>().is_some_and(|w| w.0.is_some())
}

/// The hotkey: open the panel, or close it when it is open.
pub fn toggle(opened: Opened, cx: &mut App) {
    if let Some((handle, _)) = cx.try_global::<PanelWindow>().and_then(|w| w.0) {
        log!("hotkey: close");
        close(handle, true, cx);
        return;
    }
    open(opened, cx);
}

/// Close the panel; with `restore`, give focus back to the app that was
/// frontmost before it.
fn close(handle: AnyWindowHandle, restore: bool, cx: &mut App) {
    let previous = cx.try_global::<PanelWindow>().and_then(|w| w.0).and_then(|(_, pid)| pid);
    cx.set_global(PanelWindow(None));
    // Closing from inside the window's own update would fail; do it fresh.
    cx.spawn(async move |cx| {
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
        if restore {
            if let Some(pid) = previous.filter(|&pid| pid != std::process::id() as i32) {
                log!("focus back to pid {pid}");
                crate::activate_pid(pid);
            }
        }
    })
    .detach();
}

fn open(opened: Opened, cx: &mut App) {
    log!("hotkey: open (frontmost before: {:?})", opened.frontmost);
    let display = cx.primary_display();
    let screen = display.as_ref().map(|d| d.bounds());
    let size = size(px(WIDTH), px(HEIGHT));
    let mut bounds = Bounds::centered(None, size, cx);
    if let Some(screen) = screen {
        // A little above the middle, like Spotlight.
        bounds.origin.y = screen.origin.y + (screen.size.height - size.height) * 0.3;
    }
    let sources = cx.global::<Sources>().0.clone();
    let previous = opened.frontmost.as_ref().map(|(_, pid)| *pid);
    let quiet = std::env::var_os("CHARLOTTE_QUIET").is_some();
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            // CHARLOTTE_QUIET: smoke tests open it without taking the keyboard.
            focus: !quiet,
            show: true,
            ..Default::default()
        },
        move |window, cx| {
            let panel = cx.new(|cx| Panel::new(sources, opened, window, cx));
            cx.new(|cx| Root::new(panel, window, cx))
        },
    );
    match result {
        Ok(handle) => {
            cx.set_global(PanelWindow(Some((handle.into(), previous))));
            if !quiet {
                // For the input method; see the module comment.
                cx.activate(true);
            }
            log_frontmost_later(cx);
        }
        Err(e) => log!("open window failed: {e:#}"),
    }
}

/// Which app macOS calls frontmost shortly after the panel is up (charlotte,
/// unless CHARLOTTE_QUIET).
fn log_frontmost_later(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
        let _ = cx.update(|_| log!("frontmost 300 ms after open: {:?}", crate::frontmost_app()));
    })
    .detach();
}

pub struct Panel {
    input: Entity<InputState>,
    sources: Arc<Vec<Box<dyn Source>>>,
    items: Vec<Item>,
    selected: usize,
    query: String,
    scroll: UniformListScrollHandle,
    opened: Opened,
    first_frame: bool,
    was_active: bool,
    rows_logged: bool,
    _subscriptions: Vec<Subscription>,
}

impl Panel {
    fn new(sources: Arc<Vec<Box<dyn Source>>>, opened: Opened, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search apps and commands"));
        let subscriptions = vec![
            // Enter (the field emits it; it also finishes a Hangul syllable
            // being composed first).
            cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.confirm(window, cx);
                }
            }),
            // Every change, including Hangul still being composed: the field
            // emits no Change for marked text, but its value already holds
            // it and it notifies.
            cx.observe(&input, |this: &mut Self, input, cx| {
                let value = input.read(cx).value().to_string();
                if value != this.query {
                    log!("input: {value:?}");
                    this.query = value;
                    this.refilter(cx);
                }
            }),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                let active = window.is_window_active();
                log!("panel window active: {active}");
                // Close only on active -> inactive, never while it is opening.
                // Focus went to another app (a click elsewhere): leave it there.
                if this.was_active && !active {
                    this.dismiss(false, window, cx);
                }
                this.was_active = active;
            }),
        ];
        input.update(cx, |input, cx| {
            // Smoke tests: start with a query (the observer above filters it).
            if let Ok(query) = std::env::var("CHARLOTTE_QUERY") {
                input.set_value(query, window, cx);
            }
            input.focus(window, cx);
        });
        Self {
            input,
            sources,
            items: vec![],
            selected: 0,
            query: String::new(),
            scroll: UniformListScrollHandle::new(),
            opened,
            first_frame: false,
            was_active: false,
            rows_logged: false,
            _subscriptions: subscriptions,
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let t = Instant::now();
        self.items = source::search(&self.sources, &self.query, MAX_RESULTS);
        self.selected = 0;
        self.rows_logged = false;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        log!("filter {:?}: {} items in {} us", self.query, self.items.len(), t.elapsed().as_micros());
        cx.notify();
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected > 0 {
            self.selected -= 1;
            log!("select {}", self.selected);
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
            log!("select {}", self.selected);
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        log!("escape");
        self.dismiss(true, window, cx);
    }

    /// Close this panel (if it is still the open one); `restore` gives focus
    /// back to the previous app.
    fn dismiss(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        if cx.try_global::<PanelWindow>().and_then(|w| w.0).map(|(h, _)| h) == Some(handle) {
            close(handle, restore, cx);
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(self.selected).cloned() else { return };
        log!("run {:?} ({:?})", item.title, item.action);
        // The launched app takes focus itself.
        self.dismiss(false, window, cx);
        match &item.action {
            Action::Quit => cx.quit(),
            action => {
                if let Err(e) = source::run(action) {
                    log!("run failed: {e}");
                }
            }
        }
    }

    fn render_row(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let item = &self.items[ix];
        let selected = ix == self.selected;
        div()
            .id(ix)
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_3()
            .flex()
            .flex_col()
            .justify_center()
            .rounded_md()
            .when(selected, |d| d.bg(theme.list_active))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = ix;
                this.confirm(window, cx);
            }))
            .child(div().text_size(px(14.)).text_color(theme.foreground).child(item.title.clone()))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(item.subtitle.clone()),
            )
            .into_any_element()
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame {
            self.first_frame = true;
            log!("first render {} ms after hotkey", self.opened.at.elapsed().as_millis());
        }
        let theme = cx.theme();
        let count = self.items.len();
        let status = if self.query.trim().is_empty() {
            None
        } else if count == 0 {
            Some("Nothing found")
        } else {
            None
        };
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::on_dismiss))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .px_3()
                    .py_3()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Input::new(&self.input).appearance(false).text_size(px(20.))),
            )
            .child(
                div()
                    .flex_1()
                    .p_2()
                    .when_some(status, |d, status| {
                        d.child(div().p_3().text_color(theme.muted_foreground).child(status))
                    })
                    .when(count > 0, |d| {
                        d.child(
                            uniform_list(
                                "results",
                                count,
                                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                    if !this.rows_logged {
                                        this.rows_logged = true;
                                        log!("list draws rows {range:?} of {}", this.items.len());
                                    }
                                    range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                                }),
                            )
                            .track_scroll(&self.scroll)
                            .size_full(),
                        )
                    }),
            )
    }
}
