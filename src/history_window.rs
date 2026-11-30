//! The History window: saved results, newest first, filtered by text and
//! mode; the selected one in full, with Copy and Delete. It follows the
//! history as results are added or deleted while it is open.
//!
//! Keys: type to filter, ↑ ↓ to choose, ⌘C copies the result (outside a text
//! field), ⌘⌫ deletes, ⌘W or Esc closes.

use crate::command::HistoryStore;
use crate::history::{self, Entry};
use crate::live;
use crate::matcher::nfc;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Root};

actions!(charlotte_history, [CloseHistoryWindow, HistoryPrev, HistoryNext, DeleteSelected]);

const CONTEXT: &str = "HistoryWindow";
const ROW_HEIGHT: f32 = 52.;

pub fn bind_keys(cx: &mut App) {
    let inner = Some("HistoryWindow > Input");
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseHistoryWindow, Some(CONTEXT)),
        KeyBinding::new("escape", CloseHistoryWindow, Some(CONTEXT)),
        KeyBinding::new("up", HistoryPrev, Some(CONTEXT)),
        KeyBinding::new("down", HistoryNext, Some(CONTEXT)),
        KeyBinding::new("cmd-backspace", DeleteSelected, Some(CONTEXT)),
        KeyBinding::new("escape", CloseHistoryWindow, inner),
        KeyBinding::new("up", HistoryPrev, inner),
        KeyBinding::new("down", HistoryNext, inner),
        KeyBinding::new("cmd-backspace", DeleteSelected, inner),
    ]);
}

#[derive(Default)]
struct OpenHistory(Option<WindowHandle<Root>>);
impl Global for OpenHistory {}

pub fn open(cx: &mut App) {
    if let Some(handle) = cx.default_global::<OpenHistory>().0 {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            cx.activate(true);
            return;
        }
    }
    let quiet = std::env::var_os("CHARLOTTE_QUIET").is_some();
    let bounds = Bounds::centered(None, size(px(960.), px(620.)), cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Charlotte History".into()), ..Default::default() }),
            window_min_size: Some(size(px(640.), px(400.))),
            focus: !quiet,
            ..Default::default()
        },
        |window, cx| {
            crate::front_for_screenshot(window);
            window.on_window_should_close(cx, |_, cx| {
                cx.set_global(OpenHistory(None));
                crate::hand_back_focus(cx);
                true
            });
            let view = cx.new(|cx| HistoryView::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    if let Ok(handle) = handle {
        cx.set_global(OpenHistory(Some(handle)));
        if !quiet {
            cx.activate(true);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    }
}

pub struct HistoryView {
    query: Entity<InputState>,
    /// A mode id to show only, or all.
    mode: Option<String>,
    selected: Option<String>,
    /// Clear All was pressed once; the second press clears.
    confirm_clear: bool,
    /// Copied/Deleted feedback.
    note: Option<String>,
    scroll: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl HistoryView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search text and results"));
        let subs = vec![
            cx.observe(&query, |_, _, cx| cx.notify()),
            // New results and deletes while open.
            cx.observe_global::<HistoryStore>(|_, cx| cx.notify()),
        ];
        query.update(cx, |q, cx| q.focus(window, cx));
        Self {
            query,
            mode: None,
            selected: None,
            confirm_clear: false,
            note: None,
            scroll: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }

    fn entries(&self, cx: &App) -> Vec<Entry> {
        let needle = nfc(self.query.read(cx).value().trim()).to_lowercase();
        cx.global::<HistoryStore>()
            .0
            .entries()
            .into_iter()
            .filter(|e| self.mode.as_ref().is_none_or(|m| &e.mode == m))
            .filter(|e| {
                needle.is_empty()
                    || nfc(&e.input).to_lowercase().contains(&needle)
                    || nfc(&e.output).to_lowercase().contains(&needle)
            })
            .collect()
    }

    fn selected_index(&self, entries: &[Entry]) -> Option<usize> {
        let id = self.selected.as_ref()?;
        entries.iter().position(|e| &e.id == id)
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        if entries.is_empty() {
            return;
        }
        let at = self
            .selected_index(&entries)
            .map_or(0, |i| (i as isize + by).clamp(0, entries.len() as isize - 1) as usize);
        self.selected = Some(entries[at].id.clone());
        self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
        self.note = None;
        cx.notify();
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        let entries = self.entries(cx);
        let Some(at) = self.selected_index(&entries) else { return };
        let id = entries[at].id.clone();
        cx.global_mut::<HistoryStore>().0.delete(&id);
        // Select the next one (or the previous, at the end).
        self.selected =
            entries.get(at + 1).or_else(|| at.checked_sub(1).and_then(|i| entries.get(i))).map(|e| e.id.clone());
        self.note = Some("Deleted.".into());
        cx.notify();
    }

    fn close(&mut self, _: &CloseHistoryWindow, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(OpenHistory(None));
        window.remove_window();
        crate::hand_back_focus(cx);
    }

    fn mode_title(&self, id: &str, cx: &App) -> String {
        live::current(cx).modes.iter().find(|m| m.id == id).map(|m| m.title.clone()).unwrap_or_else(|| id.to_string())
    }

    fn render_row(&self, entry: &Entry, selected: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let id = entry.id.clone();
        let first = |s: &str| s.trim().lines().next().unwrap_or("").to_string();
        div()
            .id(SharedString::from(entry.id.clone()))
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_3()
            .flex()
            .flex_col()
            .justify_center()
            .rounded_md()
            .when(selected, |d| d.bg(theme.list_active))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id.clone());
                this.note = None;
                cx.notify();
            }))
            .child(div().text_size(px(13.)).truncate().child(first(&entry.output)))
            .child(div().text_size(px(11.)).text_color(theme.muted_foreground).truncate().child(format!(
                "{} · {} · {}",
                self.mode_title(&entry.mode, cx),
                history::label(&entry.date),
                first(&entry.input)
            )))
            .into_any_element()
    }

    fn render_detail(&self, entry: Option<&Entry>, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(entry) = entry else {
            return div()
                .p_6()
                .text_color(theme.muted_foreground)
                .child("Choose a result on the left.")
                .into_any_element();
        };
        let label = |s: &str| div().text_size(px(11.)).text_color(theme.muted_foreground).child(s.to_string());
        let (output, input, id) = (entry.output.clone(), entry.input.clone(), entry.id.clone());
        div()
            .id("detail")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(label(&format!(
                "{} · {} · {}",
                self.mode_title(&entry.mode, cx),
                entry.model,
                history::label(&entry.date)
            )))
            .child(label("Text"))
            .child(div().text_size(px(14.)).child(entry.input.clone()))
            .child(label("Result"))
            .child(div().text_size(px(15.)).child(entry.output.clone()))
            .when_some(entry.notes.clone(), |d, notes| {
                d.child(label("Note")).child(div().text_size(px(13.)).child(notes))
            })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(Button::new("copy-result").primary().label("Copy Result").on_click(cx.listener(
                        move |this, _, _, cx| {
                            crate::selection::set_clipboard_text(&output);
                            this.note = Some("Result copied.".into());
                            cx.notify();
                        },
                    )))
                    .child(Button::new("copy-text").outline().label("Copy Text").on_click(cx.listener(
                        move |this, _, _, cx| {
                            crate::selection::set_clipboard_text(&input);
                            this.note = Some("Text copied.".into());
                            cx.notify();
                        },
                    )))
                    .child(Button::new("delete").ghost().label("Delete").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.selected = Some(id.clone());
                            this.delete_selected(cx);
                        },
                    )))
                    .when_some(self.note.clone(), |d, note| {
                        d.child(div().text_size(px(12.)).text_color(theme.muted_foreground).child(note))
                    }),
            )
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::sync_window_appearance(window, cx);
        let entries = self.entries(cx);
        if self.selected_index(&entries).is_none() {
            self.selected = entries.first().map(|e| e.id.clone());
        }
        let selected = self.selected_index(&entries);
        let total = cx.global::<HistoryStore>().0.entries().len();
        let modes: Vec<(Option<String>, String)> = std::iter::once((None, "All".to_string()))
            .chain(live::current(cx).modes.iter().map(|m| (Some(m.id.clone()), m.title.clone())))
            .collect();
        let theme = cx.theme();
        let (border, muted, active, bg) = (theme.border, theme.muted_foreground, theme.list_active, theme.background);
        let count = entries.len();
        let detail = self.render_detail(selected.map(|i| &entries[i]), cx);
        let confirm = self.confirm_clear;
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(|this, _: &HistoryPrev, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &HistoryNext, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &DeleteSelected, _, cx| this.delete_selected(cx)))
            .size_full()
            .flex()
            .bg(bg)
            .text_color(theme.foreground)
            .child(
                div()
                    .w(px(340.))
                    .flex_none()
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(border)
                    .child(div().p_3().child(Input::new(&self.query)))
                    .child(div().px_3().pb_2().flex().flex_wrap().gap_1().children(modes.into_iter().enumerate().map(
                        |(i, (id, title))| {
                            let on = self.mode == id;
                            div()
                                .id(("mode-filter", i))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_size(px(12.))
                                .when(on, |d| d.bg(active))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mode = id.clone();
                                    cx.notify();
                                }))
                                .child(title)
                        },
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .px_2()
                            .when(count == 0, |d| {
                                d.child(div().p_3().text_size(px(12.)).text_color(muted).child(if total == 0 {
                                    "No saved results yet."
                                } else {
                                    "Nothing matches."
                                }))
                            })
                            .when(count > 0, |d| {
                                d.child(
                                    uniform_list(
                                        "history",
                                        count,
                                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                            let entries = this.entries(cx);
                                            let selected = this.selected_index(&entries);
                                            range
                                                .filter_map(|i| {
                                                    entries.get(i).map(|e| this.render_row(e, Some(i) == selected, cx))
                                                })
                                                .collect::<Vec<_>>()
                                        }),
                                    )
                                    .track_scroll(&self.scroll)
                                    .size_full(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .p_3()
                            .border_t_1()
                            .border_color(border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(11.)).text_color(muted).child(format!("{count} of {total}")))
                            .child(
                                Button::new("clear-all")
                                    .ghost()
                                    .label(if confirm {
                                        format!("Clear all {total}? Click again")
                                    } else {
                                        "Clear All".into()
                                    })
                                    .disabled(total == 0)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.confirm_clear {
                                            cx.global_mut::<HistoryStore>().0.clear();
                                            this.confirm_clear = false;
                                            this.selected = None;
                                        } else {
                                            this.confirm_clear = true;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(div().flex_1().min_w_0().h_full().child(detail))
    }
}
