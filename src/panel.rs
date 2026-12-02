//! The quick-access panel: a search field over a list of results, or one
//! mode's result view (src/command.rs).
//!
//! It is a GPUI `PopUp` window (an NSPanel at popup level on every Space).
//! Opening it makes charlotte the active app, as Spotlight, Alfred and
//! Raycast do: macOS gives the input method (Caps Lock switching, Hangul
//! composition) only to the active app, and without it GPUI's field gets
//! bare jamo (ㄱㅖ instead of 계). Closing it with Esc or a hotkey hands
//! focus back to the app you were in; launching something or clicking into
//! another app leaves focus there.
//!
//! Search keys: type to filter, ↑ ↓ (or ⌃P ⌃N) to choose, ↩ to run, Esc to
//! close. Clicking elsewhere closes it too. An empty search lists what you
//! use most.
//!
//! The selection actions hotkey opens the same list with what can be done
//! to the selected text (its modes, a web search, opening a link).

use crate::command::{CommandEvent, CommandView, ConfigStore};
use crate::log;
use crate::source::{self, Action, Icon, Item, Source};
use crate::usage::Usage;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Root};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

actions!(charlotte_panel, [SelectPrev, SelectNext, Dismiss, ShowSettings, ShowHistory, ToggleMenu]);

const CONTEXT: &str = "Panel";
const WIDTH: f32 = 680.;
const HEIGHT: f32 = 460.;
const ROW_HEIGHT: f32 = 44.;
const MAX_RESULTS: usize = 50;
/// How long the panel stays up without the focus while a provider unlocks.
const HOLD_OPEN: Duration = Duration::from_secs(60);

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
        KeyBinding::new("cmd-k", ToggleMenu, Some(CONTEXT)),
        KeyBinding::new("cmd-k", ToggleMenu, inner),
    ]);
    // ⌘, and ⌘Y from search or a mode.
    for ctx in ["Panel", "Panel > Input", "Command", "Command > Input"] {
        cx.bind_keys([
            KeyBinding::new("cmd-,", ShowSettings, Some(ctx)),
            KeyBinding::new("cmd-y", ShowHistory, Some(ctx)),
        ]);
    }
}

/// What a hotkey asks for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Intent {
    Search,
    /// A mode, by id, on the selected text.
    Mode(String),
    /// The list of what can be done with the selected text.
    Actions,
    /// Clipboard history.
    Clipboard,
}

impl Intent {
    /// Whether this hotkey works on the selection (read before opening).
    pub fn wants_selection(&self) -> bool {
        matches!(self, Intent::Mode(_) | Intent::Actions)
    }
}

pub struct UsageStore(pub Usage);
impl Global for UsageStore {}

/// What the hotkey saw before the panel opened.
#[derive(Clone, Debug)]
pub struct Opened {
    pub at: Instant,
    /// The app that was frontmost (name and pid): where the selection was
    /// read from and where a result is pasted back.
    pub frontmost: Option<(String, i32)>,
    pub intent: Intent,
    /// The selected text, read before charlotte activated.
    pub selection: Option<String>,
    /// Whether charlotte may read the selection (Accessibility).
    pub trusted: bool,
    /// The selection is still being read with ⌘C: the panel shows at once
    /// without taking the keyboard (⌘C must reach the app before it), and
    /// [`deliver_selection`] fills it in and takes the keyboard.
    pub pending: bool,
}

#[derive(Clone)]
struct OpenPanel {
    handle: AnyWindowHandle,
    /// The app to hand focus back to.
    previous: Option<i32>,
    panel: WeakEntity<Panel>,
}

/// The open panel, if any.
struct PanelWindow(Option<OpenPanel>);
impl Global for PanelWindow {}

pub struct Sources(pub Arc<Vec<Arc<dyn Source>>>);
impl Global for Sources {}

fn current(cx: &App) -> Option<OpenPanel> {
    cx.try_global::<PanelWindow>().and_then(|w| w.0.clone())
}

pub fn is_open(cx: &App) -> bool {
    current(cx).is_some()
}

/// A hotkey: open the panel; when it is open, close it, or switch to the
/// hotkey's mode if it shows something else.
pub fn toggle(opened: Opened, cx: &mut App) {
    if let Some(open) = current(cx) {
        let showing = open.panel.upgrade().map(|p| p.read(cx).intent(cx));
        if let Intent::Mode(id) = &opened.intent {
            if showing.as_ref() != Some(&opened.intent) {
                log!("hotkey: switch to {id}");
                let (id, panel) = (id.clone(), open.panel.clone());
                let _ = open.handle.update(cx, |_, window, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.show_mode(&id, None, false, window, cx));
                });
                return;
            }
        }
        log!("hotkey: close");
        close(true, cx);
        return;
    }
    open(opened, cx);
}

/// Close the panel; with `restore`, give focus back to the app that was
/// frontmost before it.
fn close(restore: bool, cx: &mut App) {
    let Some(open) = current(cx) else { return };
    crate::files::cancel();
    crate::providers::disconnect_all();
    cx.set_global(PanelWindow(None));
    // Closing from inside the window's own update would fail; do it fresh.
    cx.spawn(async move |cx| {
        let _ = cx.update_window(open.handle, |_, window, _| window.remove_window());
        if restore {
            if let Some(pid) = open.previous.filter(|&pid| pid != std::process::id() as i32) {
                log!("focus back to pid {pid}");
                crate::activate_pid(pid);
            }
        }
    })
    .detach();
}

/// Close, give focus back, and paste `text` over the selection there (⌘V),
/// putting the clipboard back afterwards. Without Accessibility, or with no
/// app to go back to, the text is left on the clipboard.
fn close_and_paste(text: String, cx: &mut App) {
    let previous = current(cx).and_then(|o| o.previous).filter(|&pid| pid != std::process::id() as i32);
    // Borrowing the clipboard to paste isn't clipboard history.
    let quiet = crate::clipboard::Quiet::start();
    let snapshot = crate::selection::Snapshot::take();
    crate::selection::set_clipboard_text(&text);
    close(false, cx);
    let Some(pid) = previous.filter(|_| crate::selection::is_trusted()) else {
        log!("replace: no app or no Accessibility; result left on the clipboard");
        crate::clipboard_seen(crate::clipboard::change_count());
        drop(quiet);
        return;
    };
    cx.spawn(async move |cx| {
        let timer = |ms| cx.background_executor().timer(Duration::from_millis(ms));
        timer(30).await;
        crate::activate_pid(pid);
        timer(150).await;
        crate::selection::send_paste();
        log!("replace: pasted into pid {pid}");
        timer(500).await;
        snapshot.restore();
        crate::clipboard_seen(crate::clipboard::change_count());
        drop(quiet);
    })
    .detach();
}

/// The selection read after the panel opened (see [`Opened::pending`]): put
/// it in the mode or the selection actions, then take the keyboard.
pub fn deliver_selection(text: Option<String>, cx: &mut App) {
    let Some(open) = current(cx) else { return };
    let quiet = std::env::var_os("CHARLOTTE_QUIET").is_some();
    let panel = open.panel.clone();
    let _ = open.handle.update(cx, |_, window, cx| {
        let _ = panel.update(cx, |panel, cx| panel.set_selection(text, window, cx));
        if !quiet {
            window.activate_window();
        }
    });
    if !quiet {
        cx.activate(true);
    }
}

fn open(opened: Opened, cx: &mut App) {
    log!("hotkey: open {:?} (frontmost before: {:?})", opened.intent, opened.frontmost);
    // On the display under the mouse (else the main one), a little above the
    // middle, like Spotlight.
    let display = crate::mouse_display(cx).or_else(|| cx.primary_display());
    let screen = display.as_ref().map(|d| d.bounds());
    let size = size(px(WIDTH), px(HEIGHT));
    let mut bounds = Bounds::centered(display.as_ref().map(|d| d.id()), size, cx);
    if let Some(screen) = screen {
        bounds.origin.x = screen.origin.x + (screen.size.width - size.width) / 2.;
        bounds.origin.y = screen.origin.y + (screen.size.height - size.height) * 0.3;
    }
    let display_id = display.as_ref().map(|d| d.id());
    let sources = cx.global::<Sources>().0.clone();
    let previous = opened.frontmost.as_ref().map(|(_, pid)| *pid);
    let pending = opened.pending;
    let quiet = std::env::var_os("CHARLOTTE_QUIET").is_some();
    let config = cx.global::<ConfigStore>().0.clone();
    crate::providers::refresh(&config);
    // Never opaque: the corners outside the rounded panel are see-through.
    let background = if config.blur && config.panel_opacity() < 1.0 {
        WindowBackgroundAppearance::Blurred
    } else {
        WindowBackgroundAppearance::Transparent
    };
    let created: Rc<RefCell<Option<WeakEntity<Panel>>>> = Rc::default();
    let slot = created.clone();
    let result = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            // CHARLOTTE_QUIET: smoke tests open it without taking the keyboard.
            focus: !quiet && !pending,
            show: true,
            window_background: background,
            display_id,
            ..Default::default()
        },
        move |window, cx| {
            round_corners(window);
            apply_appearance(window, cx);
            crate::shoot_later(window, cx);
            let panel = cx.new(|cx| Panel::new(sources, opened, window, cx));
            *slot.borrow_mut() = Some(panel.downgrade());
            // gpui-component's root paints the theme's opaque background under
            // everything; styles set on Root itself win, so clear it and let the
            // panel paint its own (translucent) background.
            cx.new(|cx| Root::new(panel, window, cx).bg(gpui::transparent_black()))
        },
    );
    let panel = created.borrow_mut().take();
    match (result, panel) {
        (Ok(handle), Some(panel)) => {
            cx.set_global(PanelWindow(Some(OpenPanel { handle: handle.into(), previous, panel })));
            if !quiet && !pending {
                // For the input method; see the module comment.
                cx.activate(true);
            }
            log_frontmost_later(cx);
        }
        (Err(e), _) => log!("open window failed: {e:#}"),
        (Ok(_), None) => log!("open window: no panel"),
    }
}

const CORNER_RADIUS: f32 = 12.;
const ICON_SIZE: f32 = 28.;

fn row_icon(icon: Option<&Icon>, muted: Hsla) -> AnyElement {
    let slot = div().size(px(ICON_SIZE)).flex_none().flex().items_center().justify_center();
    match icon {
        Some(Icon::App(path)) => match crate::icons::get(path) {
            Some(image) => slot.child(img(image).size(px(ICON_SIZE))).into_any_element(),
            None => slot.into_any_element(),
        },
        Some(Icon::Thumbnail(id)) => slot
            .child(img(crate::clipboard::thumbnail_path(id)).size(px(ICON_SIZE)).object_fit(ObjectFit::Contain))
            .into_any_element(),
        Some(Icon::FileType(key)) => match crate::icons::get_type(key) {
            Some(image) => slot.child(img(image).size(px(ICON_SIZE))).into_any_element(),
            None => slot.into_any_element(),
        },
        Some(Icon::Symbol(name)) => slot
            .child(
                gpui_kit::component::Icon::default()
                    .path(format!("icons/{name}.svg"))
                    .w(px(18.))
                    .h(px(18.))
                    .text_color(muted),
            )
            .into_any_element(),
        None => slot.into_any_element(),
    }
}

/// What can be done with the selected text.
fn selection_actions(config: &crate::config::Config, text: Option<&str>) -> Vec<Item> {
    let item = |title: String, subtitle: String, icon: &str, action: Action| Item {
        tier: source::Tier::Main,
        title,
        subtitle,
        score: 0,
        action,
        icon: Some(Icon::Symbol(icon.into())),
    };
    let mut items: Vec<Item> = config
        .modes
        .iter()
        .map(|m| {
            let subtitle = m.hotkey.as_ref().map(|k| format!("Charlotte · {k}")).unwrap_or_else(|| "Charlotte".into());
            item(m.title.clone(), subtitle, m.icon_name(), Action::ModeOnSelection(m.id.clone()))
        })
        .collect();
    if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
        if let Some(url) = source::as_url(text) {
            items.insert(0, item("Open Link".into(), url.clone(), "link", Action::OpenUrl(url)));
        }
        let query = source::url_encode(text.trim());
        items.push(item(
            "Search the Web".into(),
            "Google".into(),
            "globe",
            Action::OpenUrl(format!("https://www.google.com/search?q={query}")),
        ));
    }
    items
}

/// Clip the native window to rounded corners, blur included.
fn round_corners(window: &Window) {
    #[cfg(target_os = "macos")]
    {
        use objc2::msg_send;
        use objc2::runtime::AnyObject;
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else { return };
        // SAFETY: GPUI's live content NSView, borrowed on the main thread while
        // the window exists; plain AppKit/CoreAnimation setters.
        unsafe {
            let view = handle.ns_view.as_ptr() as *mut AnyObject;
            let ns_window: *mut AnyObject = msg_send![view, window];
            if ns_window.is_null() {
                return;
            }
            let content: *mut AnyObject = msg_send![ns_window, contentView];
            for v in [content, view] {
                if v.is_null() {
                    continue;
                }
                let _: () = msg_send![v, setWantsLayer: true];
                let layer: *mut AnyObject = msg_send![v, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setCornerRadius: CORNER_RADIUS as f64];
                    let _: () = msg_send![layer, setMasksToBounds: true];
                }
            }
            let _: () = msg_send![ns_window, setHasShadow: true];
        }
    }
}

/// Light or dark, as configured ("system" follows macOS).
fn apply_appearance(window: &mut Window, cx: &mut App) {
    use gpui_kit::component::{Theme, ThemeMode};
    match cx.global::<ConfigStore>().0.appearance.as_str() {
        "light" => Theme::change(ThemeMode::Light, Some(window), cx),
        "dark" => Theme::change(ThemeMode::Dark, Some(window), cx),
        _ => Theme::sync_system_appearance(Some(window), cx),
    }
}

/// Which app macOS calls frontmost shortly after the panel is up (charlotte,
/// unless CHARLOTTE_QUIET).
fn log_frontmost_later(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_millis(300)).await;
        let _ = cx.update(|_| log!("frontmost 300 ms after open: {:?}", crate::frontmost_app()));
    })
    .detach();
}

enum Screen {
    Search,
    /// The view, and the subscription to its events (kept alive here).
    Command(Entity<CommandView>, #[allow(dead_code)] Subscription),
}

pub struct Panel {
    input: Entity<InputState>,
    sources: Arc<Vec<Arc<dyn Source>>>,
    /// Selection actions: the selected text and what can be done with it.
    actions: Option<(Option<String>, Vec<Item>)>,
    /// Showing clipboard history instead of search.
    clipboard: bool,
    items: Vec<Item>,
    selected: usize,
    query: String,
    scroll: UniformListScrollHandle,
    screen: Screen,
    opened: Opened,
    first_frame: bool,
    was_active: bool,
    /// The rows the list last drew (logged when it changes).
    rows_logged: Option<std::ops::Range<usize>>,
    /// Files and the dictionary answer a moment later: the current request.
    late_generation: u64,
    late_pending: bool,
    /// ↩ pressed on "Search the web" while those were still coming.
    confirm_after_late: bool,
    /// The ⌘K menu: what can be done with the chosen row.
    menu: Option<Menu>,
    /// A command that needs a second ↩ (Empty Trash) was pressed once.
    armed: Option<Action>,
    /// Moved with ↑ ↓ since the last keystroke (late results then keep it).
    selection_moved: bool,
    /// The provider whose rows are shown ("pw …"), by name.
    provider: Option<String>,
    /// A provider is unlocking (its Touch ID sheet takes the focus): don't
    /// close on losing it, until then.
    /// When it began, the provider, and the pushes seen by its reply.
    hold_open: Option<(Instant, String, u64)>,
    _subscriptions: Vec<Subscription>,
}

impl Panel {
    fn new(sources: Arc<Vec<Arc<dyn Source>>>, opened: Opened, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = match opened.intent {
            Intent::Actions => "Do what with the selection?",
            Intent::Clipboard => "Search clipboard history",
            _ => "Search apps, commands and saved results",
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscriptions = vec![
            // Enter (the field emits it; it also finishes a Hangul syllable
            // being composed first).
            cx.subscribe_in(&input, window, |this: &mut Self, _, event: &InputEvent, window, cx| {
                match event {
                    // ⌘↩: show the file or app in Finder.
                    InputEvent::PressEnter { secondary: true, .. } => this.reveal(window, cx),
                    InputEvent::PressEnter { .. } => {
                        if this.menu.is_some() {
                            this.run_menu(window, cx);
                        } else {
                            this.confirm(window, cx);
                        }
                    }
                    _ => {}
                }
            }),
            // Every change, including Hangul still being composed: the field
            // emits no Change for marked text, but its value already holds
            // it and it notifies.
            cx.observe(&input, |this: &mut Self, input, cx| {
                let value = input.read(cx).value().to_string();
                if value != this.query {
                    this.query = value;
                    this.refilter(cx);
                }
            }),
            // macOS switched light/dark while the panel is open.
            cx.observe_window_appearance(window, |_, window, cx| apply_appearance(window, cx)),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                let active = window.is_window_active();
                log!("panel window active: {active}");
                // Close only on active -> inactive, never while it is opening.
                // Focus went to another app (a click elsewhere): leave it there.
                let holding = this.hold_open.as_ref().is_some_and(|(t, _, _)| t.elapsed() < HOLD_OPEN);
                if this.was_active && !active && !holding {
                    match crate::providers::starting() {
                        Some(app) => this.refocus_if_taken_by(app, window, cx),
                        None => this.dismiss(false, window, cx),
                    }
                }
                this.was_active = active;
            }),
        ];
        let mut this = Self {
            input,
            sources,
            actions: (opened.intent == Intent::Actions).then(|| {
                let config = cx.global::<ConfigStore>().0.clone();
                (opened.selection.clone(), selection_actions(&config, opened.selection.as_deref()))
            }),
            clipboard: opened.intent == Intent::Clipboard,
            items: vec![],
            selected: 0,
            query: String::new(),
            scroll: UniformListScrollHandle::new(),
            screen: Screen::Search,
            opened: opened.clone(),
            first_frame: false,
            was_active: false,
            rows_logged: None,
            late_generation: 0,
            late_pending: false,
            confirm_after_late: false,
            menu: None,
            armed: None,
            selection_moved: false,
            provider: None,
            hold_open: None,
            _subscriptions: subscriptions,
        };
        this.listen_providers(window, cx);
        match &opened.intent {
            Intent::Mode(id) => this.show_mode(id, opened.selection.clone(), true, window, cx),
            Intent::Search | Intent::Actions | Intent::Clipboard => {
                this.refilter(cx);

                this.input.update(cx, |input, cx| {
                    // Smoke tests: start with a query (the observer above filters it).
                    if let Ok(query) = std::env::var("CHARLOTTE_QUERY") {
                        input.set_value(query, window, cx);
                    }
                    input.focus(window, cx);
                });
            }
        }
        this
    }

    fn set_selection(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.opened.selection = text.clone();
        self.opened.pending = false;
        match &self.screen {
            Screen::Command(view, _) => {
                let view = view.clone();
                view.update(cx, |view, cx| view.set_text(text, window, cx));
            }
            Screen::Search if self.actions.is_some() => {
                let config = cx.global::<ConfigStore>().0.clone();
                self.actions = Some((text.clone(), selection_actions(&config, text.as_deref())));
                self.refilter(cx);
                self.input.update(cx, |input, cx| input.focus(window, cx));
            }
            Screen::Search => {}
        }
        cx.notify();
    }

    fn intent(&self, cx: &App) -> Intent {
        match &self.screen {
            Screen::Search if self.actions.is_some() => Intent::Actions,
            Screen::Search if self.clipboard => Intent::Clipboard,
            Screen::Search => Intent::Search,
            Screen::Command(view, _) => Intent::Mode(view.read(cx).mode_id().to_string()),
        }
    }

    /// Show a mode. From a hotkey, `text` is the selection and Esc closes;
    /// already showing a mode, it switches mode on the same text.
    fn show_mode(
        &mut self,
        id: &str,
        text: Option<String>,
        from_hotkey: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // From the selection actions list (a click or a mode's hotkey): the mode
        // works on that selection, and Esc closes.
        let text = text.or_else(|| self.actions.as_ref().and_then(|(subject, _)| subject.clone()));
        let from_hotkey = from_hotkey || self.actions.is_some();
        let config = cx.global::<ConfigStore>().0.clone();
        let Some(index) = config.modes.iter().position(|m| m.id == id) else {
            log!("no mode {id}");
            return;
        };
        if let Screen::Command(view, _) = &self.screen {
            view.update(cx, |view, cx| view.set_mode(index, cx));
            return;
        }
        let target = self
            .opened
            .frontmost
            .as_ref()
            .filter(|(_, pid)| *pid != std::process::id() as i32)
            .map(|(name, _)| name.clone());
        let view = cx.new(|cx| {
            let mut view = CommandView::new(index, text, target, window, cx);
            view.esc_closes = from_hotkey;
            view
        });
        let sub =
            cx.subscribe_in(&view, window, |this: &mut Self, view, event: &CommandEvent, window, cx| match event {
                CommandEvent::Back => {
                    if view.read(cx).esc_closes {
                        this.dismiss(true, window, cx);
                    } else {
                        this.screen = Screen::Search;
                        this.input.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                }
                CommandEvent::Copied => this.dismiss(true, window, cx),
                CommandEvent::Replace(text) => {
                    let text = text.clone();
                    close_and_paste(text, cx);
                }
            });
        self.screen = Screen::Command(view, sub);
        cx.notify();
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        let t = Instant::now();
        self.items = match &self.actions {
            Some((_, actions)) => {
                let mut q = crate::matcher::Query::new(&self.query);
                if q.is_empty() {
                    actions.clone()
                } else {
                    actions.iter().filter(|item| q.score(&item.title).is_some()).cloned().collect()
                }
            }
            None if self.clipboard => match cx.try_global::<crate::ClipboardStore>() {
                Some(store) => {
                    let mut items = crate::clipboard::items(&store.0.entries(), &self.query);
                    items.truncate(200);
                    items
                }
                None => vec![],
            },
            None => match crate::providers::route(&self.query) {
                // "pw github": only that app's rows. The last ones stay until
                // the new ones come, so typing doesn't flicker.
                Some((provider, query)) => {
                    let name = provider.manifest.name.clone();
                    let keep = self.provider.as_ref() == Some(&name);
                    self.provider = Some(name);
                    let items = if keep { std::mem::take(&mut self.items) } else { vec![] };
                    self.start_provider(provider, query, cx);
                    items
                }
                None => {
                    self.provider = None;
                    source::search(&self.sources, &self.query, MAX_RESULTS, &cx.global::<UsageStore>().0)
                }
            },
        };
        self.selected = 0;
        self.selection_moved = false;
        self.confirm_after_late = false;
        self.menu = None;
        self.armed = None;
        self.rows_logged = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        log!(
            "filter: {} chars, {} items in {} us",
            self.query.chars().count(),
            self.items.len(),
            t.elapsed().as_micros()
        );
        if self.actions.is_none() && !self.clipboard && self.provider.is_none() {
            self.start_late(cx);
        }
        // Screenshots: open the ⌘K menu on the first row of the test query.
        if std::env::var_os("CHARLOTTE_MENU").is_some() && !self.query.is_empty() {
            if let Some(item) = self.items.first() {
                self.menu = Some(Menu { title: item.title.clone(), entries: menu_entries(item), selected: 0 });
            }
        }
        cx.notify();
    }

    /// Files and the dictionary, off the main thread after a short pause in
    /// typing; their rows go below what is shown (by tier).
    fn start_late(&mut self, cx: &mut Context<Self>) {
        const PAUSE: Duration = Duration::from_millis(120);
        self.late_generation += 1;
        let generation = self.late_generation;
        let query = self.query.clone();
        let content_query = query.clone();
        let wants_files = crate::files::spotlight_query(&query).is_some();
        let wants_dictionary = crate::dictionary::wants(&query);
        let wants_currency = crate::currency::parse(&query).is_some();
        self.late_pending = wants_files || wants_dictionary || wants_currency;
        if !self.late_pending {
            crate::files::cancel();
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            if this.read_with(cx, |this, _| this.late_generation != generation).unwrap_or(true) {
                return;
            }
            let late = cx
                .background_spawn(async move {
                    let mut items = if wants_files { crate::files::search(&query) } else { vec![] };
                    if wants_currency {
                        items.extend(crate::currency::lookup(&query));
                    }
                    if wants_dictionary {
                        items.extend(crate::dictionary::lookup(&query));
                    }
                    items
                })
                .await;
            let shown = late.iter().filter(|i| i.tier == source::Tier::Files).cloned().collect::<Vec<_>>();
            let current = this
                .update(cx, |this, cx| {
                    let current = this.late_generation == generation;
                    if current {
                        this.merge_late(late, cx);
                    }
                    current
                })
                .unwrap_or(false);
            // Then files whose contents match: slower, so they come second
            // and never hold up the name matches.
            if current && wants_files {
                let contents =
                    cx.background_spawn(async move { crate::files::search_contents(&content_query, &shown) }).await;
                if !contents.is_empty() {
                    let _ = this.update(cx, |this, cx| {
                        if this.late_generation == generation {
                            this.merge_late(contents, cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    fn merge_late(&mut self, late: Vec<Item>, cx: &mut Context<Self>) {
        let selected = self.items.get(self.selected).map(|i| i.action.clone());
        self.items.extend(late);
        source::sort(&mut self.items);
        self.items.truncate(MAX_RESULTS);
        // A row chosen with ↑ ↓ stays chosen; otherwise the best row is.
        self.selected = match selected.filter(|_| self.selection_moved) {
            Some(action) => self.items.iter().position(|i| i.action == action).unwrap_or(0),
            None => 0,
        };
        self.late_pending = false;
        self.rows_logged = None;
        if std::mem::take(&mut self.confirm_after_late) {
            self.confirm_later(cx);
        }
        cx.notify();
    }

    /// Run the chosen row from a fresh task (confirm needs the window).
    fn confirm_later(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = current(cx).map(|o| o.handle) else { return };
        cx.spawn(async move |this, cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.confirm(window, cx));
            });
        })
        .detach();
    }

    fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu {
            menu.selected = menu.selected.saturating_sub(1);
            cx.notify();
            return;
        }
        if self.selected > 0 {
            self.selected -= 1;
            self.selection_moved = true;
            log!("select {}", self.selected);
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu {
            menu.selected = (menu.selected + 1).min(menu.entries.len().saturating_sub(1));
            cx.notify();
            return;
        }
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
            self.selection_moved = true;
            log!("select {}", self.selected);
            self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        // Esc closes the ⌘K menu first.
        if self.menu.take().is_some() {
            cx.notify();
            return;
        }
        log!("escape");
        self.dismiss(true, window, cx);
    }

    fn toggle_menu(&mut self, _: &ToggleMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_none() {
            if let Some(item) = self.items.get(self.selected) {
                self.menu = Some(Menu { title: item.title.clone(), entries: menu_entries(item), selected: 0 });
            }
        }
        cx.notify();
    }

    fn run_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        let Some(entry) = menu.entries.get(menu.selected) else { return };
        log!("menu: {}", entry.title);
        // The first entry is the row's own action: exactly as ↩ on the row,
        // with its confirmation (Empty Trash asks twice) and usage counting.
        if menu.selected == 0 {
            self.confirm(window, cx);
        } else {
            self.run_action(entry.action.clone(), window, cx);
        }
    }

    /// ⌘↩: Show in Finder, for files and apps; copy, for clipboard entries.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.items.get(self.selected).map(|i| i.action.clone()) {
            Some(Action::Open(path)) => self.run_action(Action::Reveal(path), window, cx),
            Some(Action::Clip(id)) => {
                self.put_clip(&id, cx);
                self.dismiss(true, window, cx);
            }
            _ => {}
        }
    }

    /// Put a clipboard entry back on the clipboard; true when it was found.
    fn put_clip(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        use crate::clipboard::Kind;
        let Some(store) = cx.try_global::<crate::ClipboardStore>().map(|s| s.0.clone()) else { return false };
        let Some(entry) = store.entries().into_iter().find(|e| e.id == id) else { return false };
        let _quiet = crate::clipboard::Quiet::start();
        let ok = match entry.kind {
            Kind::Text => store.text(id).map(|t| crate::selection::set_clipboard_text(&t)).is_some(),
            Kind::Files => store
                .text(id)
                .map(|t| crate::clipboard::write_pasteboard_files(&t.lines().map(str::to_string).collect::<Vec<_>>()))
                .is_some(),
            Kind::Image => store.image(id).map(|png| crate::clipboard::write_pasteboard_png(&png)).is_some(),
        };
        if ok {
            store.touch(id);
        }
        // The watcher sees the new change count only after this guard is gone:
        // remember it as seen.
        crate::clipboard_seen(crate::clipboard::change_count());
        ok
    }

    /// ↩ on a clipboard entry: put it on the clipboard and paste it into the
    /// app you were in.
    fn paste_clip(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.put_clip(id, cx) {
            return;
        }
        self.paste_into_previous(window, cx);
    }

    /// Close, give focus back and paste (⌘V) what is on the clipboard.
    fn paste_into_previous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = current(cx).and_then(|o| o.previous).filter(|&pid| pid != std::process::id() as i32);
        self.dismiss(false, window, cx);
        let Some(pid) = previous.filter(|_| crate::selection::is_trusted()) else {
            log!("paste: copied (no app to paste into, or no Accessibility)");
            return;
        };
        cx.spawn(async move |_, cx| {
            let timer = |ms| cx.background_executor().timer(Duration::from_millis(ms));
            timer(30).await;
            crate::activate_pid(pid);
            timer(150).await;
            crate::selection::send_paste();
            log!("paste: pasted into pid {pid}");
        })
        .detach();
    }

    /// The panel lost focus while a provider app was starting. If that app
    /// took it (some come to the front as they launch), take it back and
    /// keep the panel; if the user went to another app, close as usual.
    fn refocus_if_taken_by(&mut self, app: String, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            // The frontmost app changes just after the panel resigns.
            cx.background_executor().timer(Duration::from_millis(120)).await;
            let taken = crate::frontmost_bundle_id().as_deref() == Some(app.as_str());
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    if window.is_window_active() {
                        return;
                    }
                    if taken {
                        log!("panel: the provider app took focus as it started; taking it back");
                        cx.activate(true);
                        window.activate_window();
                    } else {
                        log!(
                            "panel: focus went to another app while a provider started ({:?})",
                            crate::frontmost_app().map(|a| a.0)
                        );
                        this.dismiss(false, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    /// Search a provider off the main thread; its rows replace the list.
    fn start_provider(&mut self, provider: crate::providers::Provider, query: String, cx: &mut Context<Self>) {
        const PAUSE: Duration = Duration::from_millis(30);
        self.late_generation += 1;
        let generation = self.late_generation;
        self.late_pending = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            if this.read_with(cx, |this, _| this.late_generation != generation).unwrap_or(true) {
                return;
            }
            let items = cx.background_spawn(async move { crate::providers::search(&provider, &query) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.late_generation != generation {
                    return;
                }
                let selected = this.items.get(this.selected).map(|i| i.action.clone()).filter(|_| this.selection_moved);
                let same_row = |a: &Action, b: &Action| match (a, b) {
                    (Action::Provider(a), Action::Provider(b)) => a.row == b.row,
                    _ => false,
                };
                this.items = items;
                this.selected =
                    selected.and_then(|s| this.items.iter().position(|i| same_row(&i.action, &s))).unwrap_or(0);
                this.late_pending = false;
                this.rows_logged = None;
                // ↩ typed before the rows came: run the fresh first row, never
                // a row left from the query before.
                if std::mem::take(&mut this.confirm_after_late)
                    && matches!(this.items.get(this.selected).map(|i| &i.action), Some(Action::Provider(_)))
                {
                    this.confirm_later(cx);
                }
                // Screenshots: the ⌘K menu on the first row.
                if std::env::var_os("CHARLOTTE_MENU").is_some() {
                    if let Some(item) = this.items.first() {
                        this.menu = Some(Menu { title: item.title.clone(), entries: menu_entries(item), selected: 0 });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A provider's status changed (its vault locked, or an unlock ended):
    /// drop its rows and search again.
    fn listen_providers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut rx = crate::providers::listen();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some((name, n)) = rx.next().await {
                let alive = handle.update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        // Only a push sent after the action's reply ends the
                        // hold (one sent as the unlock started doesn't).
                        let ends_hold = this.hold_open.as_ref().is_some_and(|(_, p, seen)| *p == name && n > *seen);
                        let held = ends_hold && this.hold_open.take().is_some();
                        if this.provider.as_deref() == Some(name.as_str()) {
                            this.items.clear();
                            this.refilter(cx);
                        }
                        if held {
                            // Back from the unlock sheet.
                            cx.activate(true);
                            window.activate_window();
                        }
                    })
                });
                if !matches!(alive, Ok(Ok(()))) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Ask the provider to carry out an action, then do what it says.
    fn run_provider(&mut self, a: crate::providers::ProviderAction, window: &mut Window, cx: &mut Context<Self>) {
        log!("run {}", Action::Provider(a.clone()).log_label());
        let provider = a.provider.clone();
        // A static row: the app starts first, which takes a moment.
        if !crate::providers::is_connected(&provider) {
            let title = crate::providers::title(&provider).unwrap_or_else(|| provider.clone());
            if let Some(row) = self.items.get_mut(self.selected) {
                row.subtitle = format!("Starting {title}…");
                cx.notify();
            }
        }
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    // What the provider copies isn't clipboard history (it
                    // writes the clipboard before it answers).
                    let quiet = crate::clipboard::Quiet::start();
                    let result = crate::providers::run(&a);
                    crate::clipboard_seen(crate::clipboard::change_count());
                    drop(quiet);
                    result
                })
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.after_provider(provider, result, window, cx));
            });
        })
        .detach();
    }

    fn after_provider(
        &mut self,
        provider: String,
        result: Result<(charlotte_provider::Then, u64), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use charlotte_provider::Then;
        match result {
            Ok((Then::Close, _)) => self.dismiss(true, window, cx),
            Ok((Then::Paste, _)) => self.paste_into_previous(window, cx),
            Ok((Then::Hide, _)) => self.dismiss(false, window, cx),
            Ok((Then::Refresh, seen)) => {
                self.hold_open = Some((Instant::now(), provider, seen));
                self.items.clear();
                self.refilter(cx);
            }
            Ok((Then::Stay, _)) => {}
            Err(message) => {
                log!("provider action failed: {message}");
                if let Some(row) = self.items.get_mut(self.selected) {
                    row.subtitle = format!("Couldn't: {message}");
                }
                cx.notify();
            }
        }
    }

    /// A provider row's own shortcut (⌘U: Copy Username).
    fn provider_shortcut(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            return;
        }
        let Some(Action::Provider(a)) = self.items.get(self.selected).map(|i| &i.action) else { return };
        let Some(x) =
            a.actions.iter().find(|x| x.shortcut.as_deref().is_some_and(|s| shortcut_matches(s, &event.keystroke)))
        else {
            return;
        };
        let action = a.with_action(&x.id);
        cx.stop_propagation();
        self.run_provider(action, window, cx);
    }

    /// Run an action from the ⌘K menu (no usage counted, no confirmation).
    fn run_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        match &action {
            Action::Copy(text) => {
                crate::selection::set_clipboard_text(text);
                self.dismiss(true, window, cx);
            }
            // These keep focus where it was.
            Action::AppOp(..) | Action::System(_) => {
                self.dismiss(true, window, cx);
                if let Err(e) = source::run(&action) {
                    log!("run failed: {e}");
                }
            }
            Action::ClipCopy(id) => {
                self.put_clip(id, cx);
                self.dismiss(true, window, cx);
            }
            Action::Provider(a) => self.run_provider(a.clone(), window, cx),
            Action::ClipDelete(id) => {
                if let Some(store) = cx.try_global::<crate::ClipboardStore>().map(|s| s.0.clone()) {
                    store.delete(id);
                }
                self.refilter(cx);
            }
            Action::ClipClear => {
                // Asked twice: the first time only arms it.
                if self.armed.as_ref() == Some(&Action::ClipClear) {
                    if let Some(store) = cx.try_global::<crate::ClipboardStore>().map(|s| s.0.clone()) {
                        store.clear();
                    }
                    self.armed = None;
                    self.refilter(cx);
                } else {
                    self.armed = Some(Action::ClipClear);
                    if let Some(row) = self.items.get_mut(self.selected) {
                        row.subtitle = "⌘K › Clear All History… again to delete every entry".into();
                    }
                    cx.notify();
                }
            }
            Action::Open(_) | Action::OpenUrl(_) | Action::Reveal(_) | Action::QuickLook(_) => {
                self.dismiss(false, window, cx);
                if let Err(e) = source::run(&action) {
                    log!("run failed: {e}");
                }
            }
            _ => {
                // The row's own action (Open, a mode, …): as if ↩ on it.
                self.confirm(window, cx);
            }
        }
    }

    /// Close this panel (if it is still the open one); `restore` gives focus
    /// back to the previous app.
    fn dismiss(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if current(cx).map(|o| o.handle) == Some(window.window_handle()) {
            close(restore, cx);
        }
    }

    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(self.selected).cloned() else { return };
        // ↩ typed right after the query, with only "Search the web" so far:
        // wait for files (at most 700 ms) rather than search the web.
        if self.late_pending && item.tier == source::Tier::Fallback && !self.selection_moved {
            self.confirm_after_late = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(700)).await;
                let _ = this.update(cx, |this, cx| {
                    if std::mem::take(&mut this.confirm_after_late) {
                        this.late_pending = false;
                        this.confirm_later(cx);
                    }
                });
            })
            .detach();
            return;
        }
        if self.provider.is_some() && self.late_pending {
            self.confirm_after_late = true;
            return;
        }
        // Provider rows log in run_provider (also reached by ⌘K and shortcuts).
        if !matches!(item.action, Action::Provider(_)) {
            log!("run {}", item.action.log_label());
        }
        // Empty Trash: the first ↩ asks, the second runs.
        if let Action::System(command) = &item.action {
            if command.confirms() && self.armed.as_ref() != Some(&item.action) {
                self.armed = Some(item.action.clone());
                if let Some(row) = self.items.get_mut(self.selected) {
                    row.subtitle = format!("Press ↩ again to {}", command.title().to_lowercase());
                }
                cx.notify();
                return;
            }
        }
        if let Some(key) = item.action.usage_key() {
            cx.global_mut::<UsageStore>().0.record(&key);
        }
        match &item.action {
            Action::Mode(id) => self.show_mode(id, None, false, window, cx),
            Action::ModeOnSelection(id) => {
                let subject = self.actions.as_ref().and_then(|(s, _)| s.clone());
                self.show_mode(id, subject, true, window, cx);
            }
            Action::Saved { mode, input } => self.show_mode(mode, Some(input.clone()), false, window, cx),
            Action::Quit => cx.quit(),
            Action::Copy(text) => {
                crate::selection::set_clipboard_text(text);
                self.dismiss(true, window, cx);
            }
            Action::SetAppearance(value) => {
                let value = value.clone();
                crate::live::update(cx, |c| c.appearance = value);
                apply_appearance(window, cx);
                cx.notify();
            }
            Action::Clip(id) => self.paste_clip(id, window, cx),
            Action::Provider(a) => self.run_provider(a.clone(), window, cx),
            Action::TypeKeyword(keyword) => {
                let value = format!("{keyword} ");
                self.input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
            Action::OpenClipboard => {
                self.clipboard = true;
                self.actions = None;
                self.input.update(cx, |input, cx| input.set_value("", window, cx));
                self.query.clear();
                self.refilter(cx);
            }
            Action::OpenSettings => self.open_window(true, window, cx),
            Action::OpenHistory => self.open_window(false, window, cx),
            Action::SetLogin(_) => {
                if let Err(e) = source::run(&item.action) {
                    log!("open at login: {e}");
                }
                // The command's title flips.
                self.refilter(cx);
            }
            Action::System(_) | Action::AppOp(..) => {
                self.dismiss(true, window, cx);
                if let Err(e) = source::run(&item.action) {
                    log!("run failed: {e}");
                }
            }
            action => {
                // The launched app takes focus itself.
                self.dismiss(false, window, cx);
                if let Err(e) = source::run(action) {
                    log!("run failed: {e}");
                }
            }
        }
    }

    /// Close the panel and open Settings (or History) in its own window.
    fn open_window(&mut self, settings: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(false, window, cx);
        cx.spawn(async move |_, cx| {
            let _ =
                cx.update(
                    |cx| {
                        if settings {
                            crate::settings_window::open(0, cx)
                        } else {
                            crate::history_window::open(cx)
                        }
                    },
                );
        })
        .detach();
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
            .rounded_md()
            .when(selected, |d| d.bg(theme.list_active))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = ix;
                // A click chooses this row, whatever arrives later.
                this.selection_moved = true;
                this.confirm(window, cx);
            }))
            .flex_row()
            .items_center()
            .gap_3()
            .child(row_icon(item.icon.as_ref(), theme.muted_foreground))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(14.)).text_color(theme.foreground).truncate().child(item.title.clone()))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(item.subtitle.clone()),
                    ),
            )
            .into_any_element()
    }

    fn render_search(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.items.len();
        let waiting = self.provider.is_some() && self.late_pending;
        let status = (!self.query.trim().is_empty() && count == 0).then_some(if waiting {
            "Searching…"
        } else {
            "Nothing found"
        });
        // Selection actions: what they work on.
        let subject = self.actions.as_ref().map(|(text, _)| match text {
            Some(text) => format!("“{}”", text.trim().chars().take(120).collect::<String>().replace('\n', " ")),
            None => "No text selected".into(),
        });
        // Searching one app ("pw …"): which.
        let subject = subject
            .or_else(|| self.provider.as_deref().and_then(crate::providers::title).map(|t| format!("Searching {t}")));
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::toggle_menu))
            .capture_key_down(cx.listener(Self::provider_shortcut))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .when_some(subject, |d, subject| {
                d.child(
                    div().px_4().pt_3().text_size(px(12.)).text_color(theme.muted_foreground).truncate().child(subject),
                )
            })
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
                                    // Once per filter, after GPUI's one-row measuring pass.
                                    if this.rows_logged.is_none() && (range.len() > 1 || this.items.len() == 1) {
                                        this.rows_logged = Some(range.clone());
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
            .child(self.render_footer(cx))
            .when_some(self.menu.as_ref().map(|m| self.render_menu(m, cx)), |d, menu| d.child(menu))
            .into_any_element()
    }

    /// The keys for the chosen row.
    fn render_footer(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let item = self.items.get(self.selected);
        let primary = match item.map(|i| &i.action) {
            Some(Action::Copy(_)) => "Copy",
            Some(Action::Open(p)) if p.extension().is_some_and(|e| e == "app") => "Open",
            Some(Action::Open(_)) => "Open",
            Some(Action::OpenUrl(_)) | Some(Action::OpenBundle(_)) | Some(Action::SettingsPane(_)) => "Open",
            Some(_) => "Run",
            None => "",
        };
        let reveal = matches!(item.map(|i| &i.action), Some(Action::Open(_)));
        let shortcuts: Vec<(String, String)> = match item.map(|i| &i.action) {
            Some(Action::Provider(a)) => a
                .actions
                .iter()
                .filter_map(|x| x.shortcut.as_ref().map(|s| (shortcut_label(s), x.title.clone())))
                .take(2)
                .collect(),
            _ => vec![],
        };
        let clip = matches!(item.map(|i| &i.action), Some(Action::Clip(_)));
        let primary = if clip { "Paste" } else { primary };
        let provider = match item.map(|i| &i.action) {
            Some(Action::Provider(a)) => Some(a.title().to_string()),
            _ => None,
        };
        let primary = provider.as_deref().unwrap_or(primary);
        let hint = |keys: &str, what: &str| {
            div()
                .flex()
                .gap_1()
                .child(div().text_color(theme.foreground).child(keys.to_string()))
                .child(what.to_string())
        };
        div()
            .flex()
            .gap_4()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(11.))
            .text_color(theme.muted_foreground)
            .when(item.is_some(), |d| d.child(hint("↩", primary)))
            .when(reveal, |d| d.child(hint("⌘↩", "Show in Finder")))
            .when(clip, |d| d.child(hint("⌘↩", "Copy")))
            .children(shortcuts.iter().map(|(keys, what)| hint(keys, what)))
            .when(item.is_some(), |d| d.child(hint("⌘K", "Actions")))
            .into_any_element()
    }

    fn render_menu(&self, menu: &Menu, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        div()
            .absolute()
            .right(px(12.))
            .bottom(px(40.))
            .w(px(300.))
            .p_1()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_lg()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(menu.title.clone()),
            )
            .children(menu.entries.iter().enumerate().map(|(i, entry)| {
                div()
                    .id(("menu", i))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_size(px(13.))
                    .text_color(theme.popover_foreground)
                    .when(i == menu.selected, |d| d.bg(theme.list_active))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(menu) = &mut this.menu {
                            menu.selected = i;
                        }
                        this.run_menu(window, cx);
                    }))
                    .child(entry.title.clone())
            }))
            .into_any_element()
    }
}

struct MenuEntry {
    title: String,
    action: Action,
}

struct Menu {
    /// The row it is for.
    title: String,
    entries: Vec<MenuEntry>,
    selected: usize,
}

/// What the ⌘K menu offers for a row; the first is its own action.
fn menu_entries(item: &Item) -> Vec<MenuEntry> {
    use crate::system::AppOp;
    let entry = |title: &str, action: Action| MenuEntry { title: title.into(), action };
    let mut entries = vec![entry(
        match &item.action {
            Action::Copy(_) => "Copy",
            Action::Open(_) | Action::OpenUrl(_) | Action::SettingsPane(_) | Action::OpenBundle(_) => "Open",
            _ => "Run",
        },
        item.action.clone(),
    )];
    match &item.action {
        Action::Open(path) => {
            let is_app = path.extension().is_some_and(|e| e == "app");
            if !is_app {
                entries.push(entry("Quick Look", Action::QuickLook(path.clone())));
            }
            entries.push(entry("Show in Finder", Action::Reveal(path.clone())));
            entries.push(entry("Copy Path", Action::Copy(path.to_string_lossy().into_owned())));
            if is_app {
                if let Some(running) = crate::system::running_at(path) {
                    entries.push(entry("Hide", Action::AppOp(running.pid, AppOp::Hide)));
                    entries.push(entry("Quit", Action::AppOp(running.pid, AppOp::Quit)));
                    entries.push(entry("Force Quit", Action::AppOp(running.pid, AppOp::ForceQuit)));
                }
            }
        }
        Action::OpenUrl(url) => entries.push(entry("Copy Link", Action::Copy(url.clone()))),
        Action::Provider(a) => {
            entries = a
                .actions
                .iter()
                .map(|x| {
                    let title = match &x.shortcut {
                        Some(keys) => format!("{}    {}", x.title, shortcut_label(keys)),
                        None => x.title.clone(),
                    };
                    entry(&title, Action::Provider(a.with_action(&x.id)))
                })
                .collect();
        }
        Action::AppOp(pid, AppOp::Quit) => {
            entries.push(entry("Force Quit", Action::AppOp(*pid, AppOp::ForceQuit)));
            entries.push(entry("Hide", Action::AppOp(*pid, AppOp::Hide)));
        }
        Action::Saved { input, .. } => entries.push(entry("Copy Text", Action::Copy(input.clone()))),
        Action::Clip(id) => {
            entries[0].title = "Paste".into();
            entries.push(entry("Copy", Action::ClipCopy(id.clone())));
            if let Some(url) = source::as_url(&item.title) {
                entries.push(entry("Open Link", Action::OpenUrl(url)));
            }
            entries.push(entry("Delete", Action::ClipDelete(id.clone())));
            entries.push(entry("Clear All History…", Action::ClipClear));
        }
        _ => {}
    }
    entries
}

/// "cmd+u" against a key press. A shortcut needs ⌘, ⌃ or ⌥, so plain keys
/// still type.
fn shortcut_matches(shortcut: &str, keystroke: &Keystroke) -> bool {
    let parts: Vec<String> = shortcut.split('+').map(|p| p.trim().to_lowercase()).collect();
    let Some((key, mods)) = parts.split_last() else { return false };
    let has = |names: &[&str]| mods.iter().any(|m| names.contains(&m.as_str()));
    let (cmd, ctrl, alt, shift) =
        (has(&["cmd", "command"]), has(&["ctrl", "control"]), has(&["alt", "opt", "option"]), has(&["shift"]));
    let m = &keystroke.modifiers;
    (cmd || ctrl || alt)
        && m.platform == cmd
        && m.control == ctrl
        && m.alt == alt
        && m.shift == shift
        && keystroke.key.eq_ignore_ascii_case(key)
}

/// "cmd+shift+u" → "⌘⇧U".
fn shortcut_label(shortcut: &str) -> String {
    shortcut
        .split('+')
        .map(|p| match p.trim().to_lowercase().as_str() {
            "cmd" | "command" => "⌘".to_string(),
            "ctrl" | "control" => "⌃".to_string(),
            "alt" | "opt" | "option" => "⌥".to_string(),
            "shift" => "⇧".to_string(),
            key => key.to_uppercase(),
        })
        .collect()
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.first_frame {
            self.first_frame = true;
            log!(
                "first render {} ms after hotkey (opacity {}, blur {})",
                self.opened.at.elapsed().as_millis(),
                cx.global::<ConfigStore>().0.panel_opacity(),
                cx.global::<ConfigStore>().0.blur
            );
        }
        let opacity = cx.global::<ConfigStore>().0.panel_opacity();
        let theme = cx.theme();
        let (bg, border, muted) = (theme.background.opacity(opacity), theme.border, theme.muted_foreground);
        // A mode opened by its hotkey without Accessibility can't see the selection.
        // CHARLOTTE_TEXT (tests, screenshots) stands in for the selection.
        let needs_access = self.opened.intent.wants_selection()
            && !self.opened.trusted
            && std::env::var_os("CHARLOTTE_TEXT").is_none();
        let content = match &self.screen {
            Screen::Search => self.render_search(cx),
            Screen::Command(view, _) => view.clone().into_any_element(),
        };
        div()
            .on_action(cx.listener(|this, _: &ShowSettings, window, cx| this.open_window(true, window, cx)))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| this.open_window(false, window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .rounded(px(CORNER_RADIUS))
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .when(needs_access, |d| {
                d.child(
                    div()
                        .id("access")
                        .px_3()
                        .py_2()
                        .border_b_1()
                        .border_color(border)
                        .text_size(px(12.))
                        .text_color(muted)
                        .cursor_pointer()
                        .on_click(|_, _, _| crate::selection::request_access())
                        .child(if crate::is_bundled() {
                            "Allow Charlotte under Privacy & Security › Accessibility to read the selection (click here)."
                        } else {
                            "Run Charlotte.app (scripts/bundle.sh --install) to read the selection: macOS gives a binary started from a terminal the terminal's Accessibility permission, not its own."
                        }),
                )
            })
            .child(div().flex_1().min_h_0().child(content))
    }
}
