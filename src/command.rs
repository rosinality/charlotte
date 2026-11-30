//! The result view: one mode (Translate, Grammar, …) working on a text.
//!
//! The text comes from the selection (a mode's hotkey) or is typed/pasted
//! into the field (the mode chosen from search). The model's answer streams
//! in below; a `diff` mode shows it as a word diff against the text once it
//! is complete. A text that already has a saved result in this mode shows
//! that instead of asking again.
//!
//! Keys: ⌘↩ run (again), ⌘1…⌘9 switch mode on the same text, ⌘⇧C copy the
//! result and close, ⌘⇧↩ replace the selection in the app it came from,
//! Esc back to search (or close, when opened by a mode's hotkey).

use crate::config::{self, Config, Mode};
use crate::diff::{self, Kind};
use crate::history::{self, History};
use crate::llm;
use crate::log;
use futures::StreamExt as _;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::ActiveTheme as _;
use std::sync::Arc;

actions!(
    charlotte_command,
    [
        Run,
        CopyResult,
        ReplaceSelection,
        Back,
        Mode1,
        Mode2,
        Mode3,
        Mode4,
        Mode5,
        PickModel,
        ModelPrev,
        ModelNext,
        ModelChoose,
        ModelClose
    ]
);

const CONTEXT: &str = "Command";

pub fn bind_keys(cx: &mut App) {
    // The model menu has the keyboard while it is open.
    let menu = Some("ModelMenu");
    cx.bind_keys([
        KeyBinding::new("up", ModelPrev, menu),
        KeyBinding::new("down", ModelNext, menu),
        KeyBinding::new("enter", ModelChoose, menu),
        KeyBinding::new("escape", ModelClose, menu),
        KeyBinding::new("cmd-m", ModelClose, menu),
    ]);
    // The field keeps ⌘↩ and Esc for itself; bindings for the field inside
    // the view, registered after gpui-kit's, win.
    for ctx in [Some(CONTEXT), Some("Command > Input")] {
        cx.bind_keys([
            KeyBinding::new("cmd-enter", Run, ctx),
            KeyBinding::new("cmd-shift-c", CopyResult, ctx),
            KeyBinding::new("cmd-shift-enter", ReplaceSelection, ctx),
            KeyBinding::new("escape", Back, ctx),
            KeyBinding::new("cmd-1", Mode1, ctx),
            KeyBinding::new("cmd-2", Mode2, ctx),
            KeyBinding::new("cmd-3", Mode3, ctx),
            KeyBinding::new("cmd-4", Mode4, ctx),
            KeyBinding::new("cmd-5", Mode5, ctx),
            KeyBinding::new("cmd-m", PickModel, ctx),
        ]);
    }
}

pub struct ConfigStore(pub Arc<Config>);
impl Global for ConfigStore {}

pub struct HistoryStore(pub History);
impl Global for HistoryStore {}

pub enum CommandEvent {
    /// Esc.
    Back,
    /// ⌘⇧C: the result is on the clipboard; close and hand focus back.
    Copied,
    /// ⌘⇧↩: paste this over the selection in the previous app.
    Replace(String),
}

impl EventEmitter<CommandEvent> for CommandView {}

pub struct CommandView {
    config: Arc<Config>,
    mode: usize,
    source: Entity<TextareaState>,
    /// The app the text came from (for "Replace in …"), if any.
    target: Option<String>,
    /// Raw model output, notes included.
    output: String,
    running: bool,
    error: Option<String>,
    /// What the shown result is for.
    result_text: String,
    result_mode: usize,
    result_model: String,
    diff: Vec<diff::Segment>,
    /// Set when the result came from history.
    restored: Option<String>,
    stream: Option<llm::Stream>,
    generation: u64,
    /// Opened by a mode's hotkey: Esc closes the panel instead of going back.
    pub esc_closes: bool,
    /// ⌘M: the models to choose from, and the chosen row.
    model_menu: Option<(Vec<String>, usize)>,
    model_focus: FocusHandle,
}

impl CommandView {
    pub fn new(
        mode: usize,
        text: Option<String>,
        target: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = cx.global::<ConfigStore>().0.clone();
        let source =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 6).placeholder("Type or paste text, then ⌘↩"));
        let has_text = text.as_ref().is_some_and(|t| !t.trim().is_empty());
        if let Some(text) = text.as_ref() {
            source.update(cx, |s, cx| s.set_value(text.clone(), window, cx));
        }
        source.update(cx, |s, cx| s.focus(window, cx));
        let mut this = Self {
            config,
            mode,
            source,
            target,
            output: String::new(),
            running: false,
            error: None,
            result_text: String::new(),
            result_mode: mode,
            result_model: String::new(),
            diff: vec![],
            restored: None,
            stream: None,
            generation: 0,
            esc_closes: false,
            model_menu: None,
            model_focus: cx.focus_handle(),
        };
        if has_text {
            this.run_or_restore(false, cx);
        }
        // Screenshots: show the model menu.
        if std::env::var_os("CHARLOTTE_MODEL_MENU").is_some() {
            this.model_menu = Some((live_models(cx), 0));
        }
        this
    }

    /// The selection arrived after the view opened (read with ⌘C).
    pub fn set_text(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let has_text = text.as_ref().is_some_and(|t| !t.trim().is_empty());
        if let Some(text) = text.filter(|_| has_text) {
            self.source.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.source.update(cx, |s, cx| s.focus(window, cx));
        if has_text {
            self.run_or_restore(false, cx);
        }
        cx.notify();
    }

    fn mode(&self) -> &Mode {
        &self.config.modes[self.mode]
    }

    pub fn mode_id(&self) -> &str {
        &self.mode().id
    }

    fn text(&self, cx: &App) -> String {
        self.source.read(cx).value().to_string()
    }

    /// Switch mode; re-runs on the same text if there is one.
    pub fn set_mode(&mut self, mode: usize, cx: &mut Context<Self>) {
        if mode >= self.config.modes.len() || mode == self.mode {
            return;
        }
        self.mode = mode;
        log!("mode {}", self.mode().id);
        if !self.text(cx).trim().is_empty() {
            self.run_or_restore(false, cx);
        }
        cx.notify();
    }

    /// Show the saved result for this text and mode, or ask the model
    /// (always, with `force`).
    fn run_or_restore(&mut self, force: bool, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if text.trim().is_empty() {
            return;
        }
        if !force {
            let saved = cx.global::<HistoryStore>().0.latest(&self.mode().id, &text);
            if let Some(entry) = saved {
                self.cancel();
                log!("restored {} result from {}", entry.mode, entry.date);
                self.output = match &entry.notes {
                    Some(notes) => format!("{}\n{}\n{}", entry.output, config::NOTES_MARKER, notes),
                    None => entry.output.clone(),
                };
                self.result_text = text;
                self.result_mode = self.mode;
                self.result_model = entry.model.clone();
                self.error = None;
                self.running = false;
                self.restored = Some(entry.date.clone());
                self.finish_diff();
                cx.notify();
                return;
            }
        }
        self.run(text, cx);
    }

    fn cancel(&mut self) {
        if let Some(stream) = self.stream.take() {
            stream.cancel();
        }
        self.generation += 1;
    }

    fn run(&mut self, text: String, cx: &mut Context<Self>) {
        self.cancel();
        let mode = self.mode().clone();
        log!("ask {} ({}) about {} chars", mode.id, mode.model, text.chars().count());
        self.output.clear();
        self.diff.clear();
        self.error = None;
        self.restored = None;
        self.running = true;
        self.result_text = text.clone();
        self.result_mode = self.mode;
        self.result_model = mode.model.clone();
        let prompt = config::prompt(&mode, &text, &self.config);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        self.stream = Some(llm::stream(&mode, prompt, tx));
        let generation = self.generation;
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let mut first = true;
            while let Some(event) = rx.next().await {
                let alive = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        match event {
                            llm::Event::Text(chunk) => {
                                if first {
                                    first = false;
                                    log!("first token after {} ms", started.elapsed().as_millis());
                                }
                                this.output.push_str(&chunk);
                            }
                            llm::Event::Done => {
                                log!("done after {} ms, {} chars", started.elapsed().as_millis(), this.output.len());
                                this.running = false;
                                this.finish_diff();
                                this.save(cx);
                            }
                            llm::Event::Failed(e) => {
                                log!("request failed: {e}");
                                this.running = false;
                                this.error = Some(e);
                            }
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// The result without notes (what Copy and Replace use).
    fn result(&self) -> String {
        config::split_notes(&self.output, self.running).0.trim().to_string()
    }

    fn finish_diff(&mut self) {
        self.diff = if self.config.modes[self.result_mode].diff {
            diff::segments(self.result_text.trim(), &self.result())
        } else {
            vec![]
        };
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let result = self.result();
        if !self.config.save_history || result.is_empty() {
            return;
        }
        let notes = config::split_notes(&self.output, false).1.map(str::to_string);
        let mode = self.config.modes[self.result_mode].id.clone();
        let (model, text) = (self.result_model.clone(), self.result_text.clone());
        cx.global_mut::<HistoryStore>().0.add(&mode, &model, &text, &result, notes.as_deref());
    }

    fn has_result(&self) -> bool {
        !self.running && self.error.is_none() && !self.result().is_empty()
    }

    fn on_run(&mut self, _: &Run, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if !text.trim().is_empty() {
            self.run(text, cx);
        }
    }

    fn on_copy(&mut self, _: &CopyResult, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_result() {
            crate::selection::set_clipboard_text(&self.result());
            log!("copied result");
            cx.emit(CommandEvent::Copied);
        }
    }

    fn on_replace(&mut self, _: &ReplaceSelection, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_result() && self.target.is_some() {
            cx.emit(CommandEvent::Replace(self.result()));
        }
    }

    /// ⌘M: the models in use plus the current ones of each provider.
    fn open_model_menu(&mut self, _: &PickModel, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.mode().model.clone();
        let mut models = vec![current.clone()];
        let known = live_models(cx);
        for m in known {
            if !models.contains(&m) {
                models.push(m);
            }
        }
        let selected = 0;
        self.model_menu = Some((models, selected));
        window.focus(&self.model_focus, cx);
        cx.notify();
    }

    fn close_model_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model_menu = None;
        self.source.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Use this model for the mode (saved, like outil) and ask again.
    fn choose_model(&mut self, model: String, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.mode().id.clone();
        log!("model for {id}: {model}");
        let chosen = model.clone();
        crate::live::update(cx, move |c| {
            if let Some(m) = c.modes.iter_mut().find(|m| m.id == id) {
                m.model = chosen;
            }
        });
        // This view's copy of the settings, so the next request uses it.
        let mut config = (*self.config).clone();
        if let Some(m) = config.modes.get_mut(self.mode) {
            m.model = model;
        }
        self.config = Arc::new(config);
        self.close_model_menu(window, cx);
        let text = self.text(cx);
        if !text.trim().is_empty() {
            self.run(text, cx);
        }
    }

    fn on_back(&mut self, _: &Back, _: &mut Window, cx: &mut Context<Self>) {
        self.cancel();
        cx.emit(CommandEvent::Back);
    }

    fn render_result(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        if let Some(error) = &self.error {
            return div().text_color(hsla(0.0, 0.7, 0.55, 1.0)).child(error.clone()).into_any_element();
        }
        if self.running && self.output.is_empty() {
            return div().text_color(muted).child(format!("Asking {}…", self.result_model)).into_any_element();
        }
        let (text, notes) = config::split_notes(&self.output, self.running);
        let text = text.trim().to_string();
        let body: AnyElement = if !self.running && self.config.modes[self.result_mode].diff {
            if text == self.result_text.trim() {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(muted).text_size(px(12.)).child("No changes needed"))
                    .child(text)
                    .into_any_element()
            } else {
                diff_text(&self.diff).into_any_element()
            }
        } else {
            div().child(text).into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(body)
            .when_some(notes.map(str::to_string), |d, notes| {
                d.child(div().text_size(px(12.)).text_color(muted).child(format!("Note: {notes}")))
            })
            .when_some(self.restored.as_ref(), |d, date| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(muted)
                        .child(format!("Saved result from {} · ⌘↩ asks again", history::label(date))),
                )
            })
            .into_any_element()
    }
}

/// Models to offer: those the modes use, then each provider's current ones.
fn live_models(cx: &App) -> Vec<String> {
    let mut models: Vec<String> = crate::live::current(cx).modes.iter().map(|m| m.model.clone()).collect();
    for m in ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5", "gemini-4-hydrogen", "gemini-4-neon"] {
        if !models.iter().any(|x| x == m) {
            models.push(m.to_string());
        }
    }
    models.retain(|m| m != "test-echo");
    models
}

impl CommandView {
    fn render_model_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (models, selected) = self.model_menu.clone()?;
        let theme = cx.theme();
        Some(
            div()
                .key_context("ModelMenu")
                .track_focus(&self.model_focus)
                .on_action(cx.listener(|this, _: &ModelPrev, _, cx| {
                    if let Some((_, i)) = &mut this.model_menu {
                        *i = i.saturating_sub(1);
                    }
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ModelNext, _, cx| {
                    if let Some((models, i)) = &mut this.model_menu {
                        *i = (*i + 1).min(models.len().saturating_sub(1));
                    }
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &ModelChoose, window, cx| {
                    if let Some((models, i)) = this.model_menu.clone() {
                        if let Some(model) = models.get(i) {
                            this.choose_model(model.clone(), window, cx);
                        }
                    }
                }))
                .on_action(cx.listener(|this, _: &ModelClose, window, cx| this.close_model_menu(window, cx)))
                .absolute()
                .right(px(12.))
                .top(px(44.))
                .w(px(260.))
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
                        .child("Model for this mode"),
                )
                .children(models.into_iter().enumerate().map(|(i, model)| {
                    let chosen = model.clone();
                    div()
                        .id(("model", i))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_size(px(13.))
                        .text_color(theme.popover_foreground)
                        .when(i == selected, |d| d.bg(theme.list_active))
                        .on_click(cx.listener(move |this, _, window, cx| this.choose_model(chosen.clone(), window, cx)))
                        .child(model)
                }))
                .into_any_element(),
        )
    }
}

fn diff_text(segments: &[diff::Segment]) -> StyledText {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut previous = Kind::Same;
    for segment in segments {
        // A thin gap between a removed word and its replacement, so "hashave"
        // reads as "has have" (display only; Copy uses the result itself).
        if previous == Kind::Removed && segment.kind == Kind::Added {
            text.push('\u{2009}');
        }
        previous = segment.kind;
        let start = text.len();
        text.push_str(&segment.text);
        let range = start..text.len();
        match segment.kind {
            Kind::Same => {}
            Kind::Removed => highlights.push((
                range,
                HighlightStyle {
                    color: Some(hsla(0.0, 0.65, 0.55, 1.0)),
                    background_color: Some(hsla(0.0, 0.7, 0.5, 0.12)),
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(hsla(0.0, 0.65, 0.55, 0.8)),
                    }),
                    ..Default::default()
                },
            )),
            Kind::Added => highlights.push((
                range,
                HighlightStyle {
                    color: Some(hsla(0.38, 0.6, 0.42, 1.0)),
                    background_color: Some(hsla(0.38, 0.6, 0.45, 0.16)),
                    ..Default::default()
                },
            )),
        }
    }
    StyledText::new(text).with_highlights(highlights)
}

impl Render for CommandView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model_menu = self.render_model_menu(cx);
        let theme = cx.theme();
        let (muted, border, active) = (theme.muted_foreground, theme.border, theme.list_active);
        let modes: Vec<(usize, String)> =
            self.config.modes.iter().enumerate().map(|(i, m)| (i, m.title.clone())).collect();
        let current = self.mode;
        let can_replace = self.target.is_some();
        let hint = |keys: &str, what: String| {
            div().flex().gap_1().child(div().text_color(theme.foreground).child(keys.to_string())).child(what)
        };
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::on_run))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_replace))
            .on_action(cx.listener(Self::on_back))
            .on_action(cx.listener(|this, _: &Mode1, _, cx| this.set_mode(0, cx)))
            .on_action(cx.listener(|this, _: &Mode2, _, cx| this.set_mode(1, cx)))
            .on_action(cx.listener(|this, _: &Mode3, _, cx| this.set_mode(2, cx)))
            .on_action(cx.listener(|this, _: &Mode4, _, cx| this.set_mode(3, cx)))
            .on_action(cx.listener(|this, _: &Mode5, _, cx| this.set_mode(4, cx)))
            .on_action(cx.listener(Self::open_model_menu))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            // Modes, and the model the shown result came from.
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(div().flex().gap_1().children(modes.into_iter().map(|(i, title)| {
                        div()
                            .id(("mode", i))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_size(px(13.))
                            .when(i == current, |d| d.bg(active))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_mode(i, cx)))
                            .child(format!("{title} ⌘{}", i + 1))
                    })))
                    .child(
                        div()
                            .id("model")
                            .text_size(px(11.))
                            .text_color(muted)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| this.open_model_menu(&PickModel, window, cx)))
                            .child(format!("{} ⌘M", self.mode().model)),
                    ),
            )
            // The text.
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .text_size(px(14.))
                    .child(Textarea::new(&self.source)),
            )
            // The result.
            .child(
                div()
                    .id("result")
                    .flex_1()
                    .overflow_y_scroll()
                    .px_4()
                    .py_3()
                    .text_size(px(15.))
                    .text_color(theme.foreground)
                    .child(self.render_result(cx)),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(border)
                    .text_size(px(11.))
                    .text_color(muted)
                    .child(hint("⌘↩", "Run".into()))
                    .child(hint("⌘⇧C", "Copy".into()))
                    .when(can_replace, |d| {
                        d.child(hint("⌘⇧↩", format!("Replace in {}", self.target.clone().unwrap_or_default())))
                    })
                    .child(hint("Esc", if self.esc_closes { "Close" } else { "Back" }.into())),
            )
            // Last, so it paints over the text field.
            .when_some(model_menu, |d, menu| d.child(menu))
    }
}
