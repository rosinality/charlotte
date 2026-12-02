//! The Settings window: general, appearance, languages, modes, API keys.
//!
//! Every field writes through `live::update`, so changes apply as you make
//! them (see src/live.rs for what applies when) and config.toml is saved a
//! moment later. Hotkeys apply when you press ↩ or leave the field, so a
//! half-typed key is never taken from other apps. API keys go straight to the
//! Keychain, never into config.toml or the log.
//!
//! ⌘W or Esc closes it.

use crate::config::Mode;
use crate::hotkeys;
use crate::live;
use crate::llm::{self, KeySource, Provider};
use crate::panel::Intent;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::setting::{
    NumberFieldOptions, SettingField, SettingGroup, SettingItem, SettingPage, Settings,
};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Root};
use std::collections::HashMap;

actions!(charlotte_settings, [CloseSettingsWindow]);

const CONTEXT: &str = "SettingsWindow";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-w", CloseSettingsWindow, Some(CONTEXT)),
        KeyBinding::new("escape", CloseSettingsWindow, Some(CONTEXT)),
    ]);
}

#[derive(Default)]
struct OpenSettings(Option<WindowHandle<Root>>);
impl Global for OpenSettings {}

/// Open the Settings window, or bring it to the front.
pub fn open(page: usize, cx: &mut App) {
    if let Some(handle) = cx.default_global::<OpenSettings>().0 {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            cx.activate(true);
            return;
        }
    }
    let quiet = std::env::var_os("CHARLOTTE_QUIET").is_some();
    let bounds = Bounds::centered(None, size(px(820.), px(620.)), cx);
    let handle = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions { title: Some("Charlotte Settings".into()), ..Default::default() }),
            window_min_size: Some(size(px(600.), px(420.))),
            focus: !quiet,
            ..Default::default()
        },
        move |window, cx| {
            crate::front_for_screenshot(window);
            crate::shoot_later(window, cx);
            window.on_window_should_close(cx, |_, cx| {
                cx.set_global(OpenSettings(None));
                crate::hand_back_focus(cx);
                true
            });
            let view = cx.new(|cx| SettingsView::new(page, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    if let Ok(handle) = handle {
        cx.set_global(OpenSettings(Some(handle)));
        if !quiet {
            cx.activate(true);
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    }
}

/// A hotkey field: its own input, applied on ↩ or blur.
struct HotkeyField {
    input: Entity<InputState>,
    _sub: Subscription,
}

/// The inputs a mode needs beyond the stock fields.
struct ModeInputs {
    hotkey: HotkeyField,
    instructions: Entity<TextareaState>,
    _sub: Subscription,
}

pub struct SettingsView {
    page: usize,
    focus: FocusHandle,
    search_key: HotkeyField,
    actions_key: HotkeyField,
    clipboard_key: HotkeyField,
    /// Clear History was pressed once; the second press clears.
    confirm_clear_clipboard: bool,
    modes: HashMap<String, ModeInputs>,
    keys: HashMap<&'static str, Entity<InputState>>,
    /// The last thing a key button did ("Saved", "Removed", an error).
    key_status: HashMap<&'static str, String>,
    _observe: Subscription,
}

fn hotkey_field(
    get: fn(&crate::config::Config) -> String,
    set: impl Fn(&mut crate::config::Config, String) + 'static,
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> HotkeyField {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("none").default_value(get(&live::current(cx))));
    let set = std::rc::Rc::new(set);
    let sub = cx.subscribe_in(&input, window, move |_, input, event: &InputEvent, _, cx| {
        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
            let value = input.read(cx).value().trim().to_string();
            let set = set.clone();
            live::update(cx, move |c| set(c, value));
        }
    });
    HotkeyField { input, _sub: sub }
}

impl SettingsView {
    fn new(page: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_key = hotkey_field(|c| c.hotkey.clone(), |c, v| c.hotkey = v, window, cx);
        let actions_key = hotkey_field(
            |c| c.actions_hotkey.clone().unwrap_or_default(),
            // "" (not None) for none: None isn't written to config.toml, and the
            // default would come back on the next launch.
            |c, v| c.actions_hotkey = Some(v),
            window,
            cx,
        );
        let clipboard_key = hotkey_field(
            |c| c.clipboard_hotkey.clone().unwrap_or_default(),
            |c, v| c.clipboard_hotkey = Some(v),
            window,
            cx,
        );
        let mut keys = HashMap::new();
        for name in ["claude", "gemini"] {
            keys.insert(
                name,
                cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Paste a new key, then Save")),
            );
        }
        let focus = cx.focus_handle();
        // So ⌘W reaches this view before anything inside is clicked.
        window.focus(&focus, cx);
        // Settings changed elsewhere (a hand edit, the panel): redraw.
        let observe = cx.observe_global::<crate::command::ConfigStore>(|_, cx| cx.notify());
        Self {
            page,
            focus,
            search_key,
            actions_key,
            clipboard_key,
            confirm_clear_clipboard: false,
            modes: HashMap::new(),
            keys,
            key_status: HashMap::new(),
            _observe: observe,
        }
    }

    fn close(&mut self, _: &CloseSettingsWindow, window: &mut Window, cx: &mut Context<Self>) {
        cx.set_global(OpenSettings(None));
        window.remove_window();
        crate::hand_back_focus(cx);
    }

    /// Inputs for modes that don't have them yet; drop those of removed modes.
    fn sync_mode_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = live::current(cx);
        self.modes.retain(|id, _| config.modes.iter().any(|m| &m.id == id));
        for mode in &config.modes {
            if self.modes.contains_key(&mode.id) {
                continue;
            }
            let id = mode.id.clone();
            let hotkey = {
                let id = id.clone();
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("none")
                        .default_value(mode.hotkey.clone().unwrap_or_default())
                });
                let sub = cx.subscribe_in(&input, window, move |_, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        let value = input.read(cx).value().trim().to_string();
                        let id = id.clone();
                        live::update(cx, move |c| {
                            if let Some(m) = c.modes.iter_mut().find(|m| m.id == id) {
                                m.hotkey = (!value.is_empty()).then_some(value);
                            }
                        });
                    }
                });
                HotkeyField { input, _sub: sub }
            };
            let instructions =
                cx.new(|cx| TextareaState::new(window, cx).auto_grow(4, 12).default_value(mode.instructions.clone()));
            let sub = {
                let id = id.clone();
                cx.subscribe(&instructions, move |_, input, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        let value = input.read(cx).value().to_string();
                        let id = id.clone();
                        live::update(cx, move |c| {
                            if let Some(m) = c.modes.iter_mut().find(|m| m.id == id) {
                                m.instructions = value;
                            }
                        });
                    }
                })
            };
            self.modes.insert(id, ModeInputs { hotkey, instructions, _sub: sub });
        }
    }

    /// Show the current settings in fields that aren't being edited (after a
    /// hand edit to config.toml, say).
    fn sync_field_values(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = live::current(cx);
        let mut fields: Vec<(Entity<InputState>, String)> = vec![
            (self.search_key.input.clone(), config.hotkey.clone()),
            (self.actions_key.input.clone(), config.actions_hotkey.clone().unwrap_or_default()),
            (self.clipboard_key.input.clone(), config.clipboard_hotkey.clone().unwrap_or_default()),
        ];
        for mode in &config.modes {
            if let Some(inputs) = self.modes.get(&mode.id) {
                fields.push((inputs.hotkey.input.clone(), mode.hotkey.clone().unwrap_or_default()));
                let area = inputs.instructions.clone();
                if !area.read(cx).focus_handle(cx).is_focused(window) && area.read(cx).value() != mode.instructions {
                    let value = mode.instructions.clone();
                    area.update(cx, |a, cx| a.set_value(value, window, cx));
                }
            }
        }
        for (input, value) in fields {
            if !input.read(cx).focus_handle(cx).is_focused(window) && input.read(cx).value() != value {
                input.update(cx, |i, cx| i.set_value(value, window, cx));
            }
        }
    }

    fn general_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let bundled = crate::is_bundled();
        SettingPage::new("General").groups([
            SettingGroup::new().title("Hotkeys").items([
                hotkey_item("Search", "Opens the search panel.", &self.search_key, Intent::Search, cx),
                hotkey_item(
                    "Selection actions",
                    "Lists what can be done with the selected text. Leave empty for none.",
                    &self.actions_key,
                    Intent::Actions,
                    cx,
                ),
            ]),
            self.clipboard_group(cx),
            SettingGroup::new().title("Startup and history").items([
                SettingItem::new(
                    "Open at login",
                    SettingField::switch(
                        |_| crate::login::is_enabled(),
                        |on, _| {
                            if let Err(e) = crate::login::set(on) {
                                crate::log!("open at login: {e}");
                            }
                        },
                    ),
                )
                .disabled(!bundled)
                .description(if bundled {
                    "Starts Charlotte when you log in (a LaunchAgent)."
                } else {
                    "Only for Charlotte.app (scripts/bundle.sh --install)."
                }),
                SettingItem::new(
                    "Save results",
                    SettingField::switch(
                        |cx| live::current(cx).save_history,
                        |on, cx| live::update(cx, |c| c.save_history = on),
                    ),
                )
                .description("Keep finished translations and corrections, browsable in History (⌘Y)."),
            ]),
        ])
    }

    fn clipboard_group(&self, cx: &mut Context<Self>) -> SettingGroup {
        let count = cx.try_global::<crate::ClipboardStore>().map(|s| s.0.entries().len()).unwrap_or(0);
        let view = cx.entity().downgrade();
        let confirm = self.confirm_clear_clipboard;
        SettingGroup::new().title("Clipboard").items([
            SettingItem::new(
                "Keep clipboard history",
                SettingField::switch(
                    |cx| live::current(cx).clipboard_history,
                    |on, cx| live::update(cx, |c| c.clipboard_history = on),
                ),
            )
            .description(
                "Text, images and copied files, kept on disk. Passwords (copies marked concealed) are never kept.",
            ),
            hotkey_item("Clipboard hotkey", "Opens the clipboard history.", &self.clipboard_key, Intent::Clipboard, cx),
            SettingItem::new(
                "Entries kept",
                SettingField::number_input(
                    NumberFieldOptions { min: 10.0, max: 5000.0, step: 50.0 },
                    |cx| live::current(cx).clipboard_max as f64,
                    |v, cx| live::update(cx, |c| c.clipboard_max = v.clamp(10.0, 5000.0) as usize),
                ),
            ),
            SettingItem::new(
                "Days kept",
                SettingField::number_input(
                    NumberFieldOptions { min: 1.0, max: 365.0, step: 1.0 },
                    |cx| live::current(cx).clipboard_days as f64,
                    |v, cx| live::update(cx, |c| c.clipboard_days = v.clamp(1.0, 365.0) as u64),
                ),
            ),
            SettingItem::new(
                format!("{count} entries now"),
                SettingField::render(move |_, _, _| {
                    let view = view.clone();
                    Button::new("clear-clipboard")
                        .ghost()
                        .label(if confirm { "Click again to clear" } else { "Clear History" })
                        .disabled(count == 0)
                        .on_click(move |_, _, cx| {
                            let _ = view.update(cx, |v, cx| {
                                if v.confirm_clear_clipboard {
                                    if let Some(store) = cx.try_global::<crate::ClipboardStore>().map(|s| s.0.clone()) {
                                        store.clear();
                                    }
                                    v.confirm_clear_clipboard = false;
                                } else {
                                    v.confirm_clear_clipboard = true;
                                }
                                cx.notify();
                            });
                        })
                }),
            ),
        ])
    }

    fn appearance_page(&self) -> SettingPage {
        let appearances: Vec<(SharedString, SharedString)> = vec![
            ("system".into(), "Follow macOS".into()),
            ("light".into(), "Light".into()),
            ("dark".into(), "Dark".into()),
        ];
        SettingPage::new("Appearance").group(
            SettingGroup::new().items([
                SettingItem::new(
                    "Appearance",
                    SettingField::dropdown(
                        appearances,
                        |cx| live::current(cx).appearance.clone().into(),
                        |v, cx| live::update(cx, |c| c.appearance = v.to_string()),
                    ),
                ),
                SettingItem::new(
                    "Opacity",
                    SettingField::number_input(
                        NumberFieldOptions { min: 0.5, max: 1.0, step: 0.02 },
                        |cx| (live::current(cx).opacity * 100.).round() / 100.,
                        |v, cx| live::update(cx, |c| c.opacity = (v.clamp(0.5, 1.0) * 100.).round() / 100.),
                    ),
                )
                .description("0.5 is see-through, 1.0 solid. Applies the next time the panel opens."),
                SettingItem::new(
                    "Blur",
                    SettingField::switch(|cx| live::current(cx).blur, |on, cx| live::update(cx, |c| c.blur = on)),
                )
                .description("Frost what is behind the panel. Applies the next time the panel opens."),
            ]),
        )
    }

    fn languages_page(&self) -> SettingPage {
        SettingPage::new("Languages").group(
            SettingGroup::new()
                .description(
                    "Translate turns text into the first language, or into the second when it is already in the first.",
                )
                .items([
                    SettingItem::new(
                        "Translate into",
                        SettingField::input(
                            |cx| live::current(cx).primary_language.clone().into(),
                            |v, cx| live::update(cx, |c| c.primary_language = v.to_string()),
                        ),
                    ),
                    SettingItem::new(
                        "Otherwise into",
                        SettingField::input(
                            |cx| live::current(cx).secondary_language.clone().into(),
                            |v, cx| live::update(cx, |c| c.secondary_language = v.to_string()),
                        ),
                    ),
                ]),
        )
    }

    fn modes_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let config = live::current(cx);
        let only_one = config.modes.len() <= 1;
        let mut groups: Vec<SettingGroup> = config
            .modes
            .iter()
            .enumerate()
            .filter_map(|(n, mode)| Some(self.mode_group(n, mode, only_one, self.modes.get(&mode.id)?, cx)))
            .collect();
        groups.push(SettingGroup::new().item(SettingItem::new(
            "",
            SettingField::render(|_, _, _| {
                Button::new("add-mode").outline().label("Add Mode").on_click(|_, _, cx| add_mode(cx))
            }),
        )));
        SettingPage::new("Modes")
            .description("Prompt commands on the selected text. ⌘1…⌘5 switch between the first five in the panel.")
            .groups(groups)
    }

    fn mode_group(
        &self,
        n: usize,
        mode: &Mode,
        only_one: bool,
        inputs: &ModeInputs,
        cx: &mut Context<Self>,
    ) -> SettingGroup {
        let id = mode.id.clone();
        // Setters find the mode by id when called (an index could point at
        // another mode after one is removed).
        let get = {
            let id = id.clone();
            move |cx: &App, f: &dyn Fn(&Mode) -> SharedString| -> SharedString {
                live::current(cx).modes.iter().find(|m| m.id == id).map(f).unwrap_or_default()
            }
        };
        let set = {
            let id = id.clone();
            move |cx: &mut App, f: Box<dyn FnOnce(&mut Mode)>| {
                let id = id.clone();
                live::update(cx, move |c| {
                    if let Some(m) = c.modes.iter_mut().find(|m| m.id == id) {
                        f(m);
                    }
                });
            }
        };
        let text_item = |title: &'static str, read: fn(&Mode) -> String, write: fn(&mut Mode, String)| {
            let (get, set) = (get.clone(), set.clone());
            SettingItem::new(
                title,
                SettingField::input(
                    move |cx| get(cx, &|m| read(m).into()),
                    move |v, cx| set(cx, Box::new(move |m| write(m, v.to_string()))),
                ),
            )
        };
        let efforts: Vec<(SharedString, SharedString)> =
            ["low", "medium", "high"].iter().map(|e| ((*e).into(), (*e).into())).collect();
        let instructions = inputs.instructions.clone();
        let remove_id = id.clone();
        SettingGroup::new()
            .title(format!("{} (⌘{})", mode.title, n + 1))
            .items([
                text_item("Title", |m| m.title.clone(), |m, v| m.title = v),
                hotkey_item(
                    "Hotkey",
                    "Opens the panel in this mode on the selected text. Leave empty for none.",
                    &inputs.hotkey,
                    Intent::Mode(id.clone()),
                    cx,
                ),
                text_item("Model", |m| m.model.clone(), |m, v| m.model = v).description(
                    "claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5, or a gemini-… model. Used from the next request.",
                ),
                {
                    let (get, set) = (get.clone(), set.clone());
                    SettingItem::new(
                        "Effort",
                        SettingField::dropdown(
                            efforts,
                            move |cx| get(cx, &|m| m.effort.clone().into()),
                            move |v, cx| set(cx, Box::new(move |m| m.effort = v.to_string())),
                        ),
                    )
                    .description("Claude only. Low answers fastest.")
                },
                text_item("Task", |m| m.task.clone(), |m, v| m.task = v)
                    .description("One verb for the prompt's framing: translate, proofread, rewrite…"),
                {
                    let (get, set) = (get.clone(), set.clone());
                    SettingItem::new(
                        "Show as a diff",
                        SettingField::switch(
                            move |cx| get(cx, &|m| if m.diff { "1".into() } else { "".into() }) == "1",
                            move |on, cx| set(cx, Box::new(move |m| m.diff = on)),
                        ),
                    )
                    .description("Mark the changes against the original text (proofreading).")
                },
                text_item("Icon", |m| m.icon.clone().unwrap_or_default(), |m, v| m.icon = (!v.is_empty()).then_some(v))
                    .description("A Lucide icon name, such as languages or spell-check."),
                SettingItem::new(
                    "Instructions",
                    SettingField::render(move |_, _, _| div().w_full().child(Textarea::new(&instructions))),
                )
                .layout(Axis::Vertical)
                .description("{language} and {fallback} are replaced with the two languages."),
                SettingItem::new(
                    "",
                    SettingField::render(move |_, _, _| {
                        let id = remove_id.clone();
                        Button::new(SharedString::from(format!("remove-{id}")))
                            .danger()
                            .label("Remove Mode")
                            .disabled(only_one)
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                live::update(cx, move |c| c.modes.retain(|m| m.id != id));
                            })
                    }),
                ),
            ])
    }

    fn keys_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity().downgrade();
        let items = [(Provider::Claude, "claude"), (Provider::Gemini, "gemini")].map(|(provider, name)| {
            let input = self.keys[name].clone();
            let status = match llm::key_source(provider) {
                KeySource::Environment => format!("From ${} (it wins over the Keychain).", llm::env_var(provider)),
                KeySource::Keychain => "Saved in the Keychain.".to_string(),
                KeySource::Missing => "No key yet.".to_string(),
            };
            let note = self.key_status.get(name).cloned();
            let view = view.clone();
            SettingItem::new(
                provider.name(),
                SettingField::render(move |_, _, _| {
                    let (save_input, save_view, remove_view) = (input.clone(), view.clone(), view.clone());
                    div()
                        .w_full()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(div().flex_1().child(Input::new(&input)))
                        .child(
                            Button::new(SharedString::from(format!("save-{name}"))).primary().label("Save").on_click(
                                move |_, window, cx| {
                                    let key = save_input.read(cx).value().trim().to_string();
                                    if key.is_empty() {
                                        return;
                                    }
                                    let result = llm::set_key(provider, &key);
                                    save_input.update(cx, |i, cx| i.set_value("", window, cx));
                                    let _ = save_view.update(cx, |v, cx| {
                                        v.key_status
                                            .insert(name, result.map(|_| "Saved.".into()).unwrap_or_else(|e| e));
                                        cx.notify();
                                    });
                                },
                            ),
                        )
                        .child(
                            Button::new(SharedString::from(format!("remove-{name}"))).ghost().label("Remove").on_click(
                                move |_, _, cx| {
                                    let result = llm::set_key(provider, "");
                                    let _ = remove_view.update(cx, |v, cx| {
                                        v.key_status
                                            .insert(name, result.map(|_| "Removed.".into()).unwrap_or_else(|e| e));
                                        cx.notify();
                                    });
                                },
                            ),
                        )
                }),
            )
            .layout(Axis::Vertical)
            .description(match note {
                Some(note) => format!("{status} {note}"),
                None => status,
            })
        });
        SettingPage::new("API Keys")
            .description("Kept in your Keychain; never written to config.toml. A saved key is never shown again.")
            .group(SettingGroup::new().items(items))
    }
}

/// A hotkey row: the field, and what is actually active if it differs.
fn hotkey_item(title: &'static str, about: &str, field: &HotkeyField, intent: Intent, cx: &App) -> SettingItem {
    let input = field.input.clone();
    let status = match (
        cx.try_global::<hotkeys::Hotkeys>().and_then(|h| h.errors.get(&intent).cloned()),
        hotkeys::active(&intent, cx),
    ) {
        (Some(error), Some(active)) => format!(" Couldn't use that ({error}); still {active}."),
        (Some(error), None) => format!(" Couldn't use that ({error})."),
        _ => String::new(),
    };
    let spotlight = hotkeys::spotlight_conflict(&intent, cx);
    let status = if spotlight {
        format!(
            "{status} In Keyboard Shortcuts › Spotlight, set both shortcuts to other keys (tick one to change it, \
             then untick it), then log out and back in."
        )
    } else {
        status
    };
    SettingItem::new(
        title,
        SettingField::render(move |_, _, _| {
            div().w(px(200.)).flex().flex_col().gap_2().child(Input::new(&input)).when(spotlight, |d| {
                d.child(
                    Button::new(SharedString::from(format!("spotlight-{title}")))
                        .label("Keyboard Shortcuts…")
                        .on_click(|_, _, _| {
                            let _ = std::process::Command::new("/usr/bin/open")
                                .arg("x-apple.systempreferences:com.apple.Keyboard-Settings.extension")
                                .status();
                        }),
                )
            })
        }),
    )
    .description(format!("{about} Like cmd+shift+space or alt+space; applies on ↩.{status}"))
}

/// A new mode at the end, with a fresh id.
fn add_mode(cx: &mut App) {
    live::update(cx, |c| {
        let mut n = c.modes.len() + 1;
        while c.modes.iter().any(|m| m.id == format!("mode-{n}")) {
            n += 1;
        }
        let model = c.modes.first().map(|m| m.model.clone()).unwrap_or_else(|| "claude-opus-5-5".into());
        c.modes.push(Mode {
            id: format!("mode-{n}"),
            title: format!("Mode {n}"),
            hotkey: None,
            model,
            effort: "low".into(),
            task: "rewrite".into(),
            diff: false,
            icon: Some("wand-sparkles".into()),
            instructions: "Rewrite the text so it reads clearly and naturally, keeping its meaning and language."
                .into(),
        });
    });
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::sync_window_appearance(window, cx);
        self.sync_mode_inputs(window, cx);
        self.sync_field_values(window, cx);
        let pages = vec![
            self.general_page(cx),
            self.appearance_page(),
            self.languages_page(),
            self.modes_page(cx),
            self.keys_page(cx),
        ];
        let theme = cx.theme();
        let file_ok = live::file_ok(cx);
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .when(!file_ok, |d| {
                d.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_size(px(12.))
                        .bg(hsla(0.1, 0.9, 0.5, 0.15))
                        .child("config.toml doesn't parse, so changes here aren't saved until it does (fix the file, or undo the hand edit)."),
                )
            })
            .child(
                div().flex_1().min_h_0().child(
                    // A stable id keeps the open page as modes come and go (the
                    // pages are rebuilt every frame anyway).
                    Settings::new(ElementId::Name(format!("charlotte-settings-{}", self.page).into()))
                        .default_selected_index(gpui_kit::component::setting::SelectIndex {
                            page_ix: self.page,
                            ..Default::default()
                        })
                        .pages(pages),
                ),
            )
    }
}
