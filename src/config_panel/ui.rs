//! View helpers for the iced config panel: the branded header/footer and
//! the four body sections (display mode, cycle order, hotkeys, previews).

use iced::widget::{
    button, checkbox, column, container, mouse_area, pick_list, radio, row, slider, text,
    text_input, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Shadow, Vector};

use crate::config::DisplayMode;

use super::{
    code_to_label, color, palette, CaptureTarget, Message, ModifierChoice, OutputPick, Panel,
    SliderField, Tab, CAPTION_SIZE, LOGO_SIZE, MODIFIER_CHOICES, SECTION_SIZE,
};

// Theme colours by role (see `crate::theme::PanelPalette`).
pub(super) fn accent() -> Color {
    color(palette().accent)
}
fn on_accent() -> Color {
    color(palette().on_accent)
}
fn bg() -> Color {
    color(palette().background)
}
fn surface() -> Color {
    color(palette().surface)
}
pub(super) fn ink() -> Color {
    color(palette().text)
}
pub(super) fn subtle() -> Color {
    color(palette().subtle)
}
pub(super) fn success() -> Color {
    color(palette().success)
}
pub(super) fn danger() -> Color {
    color(palette().danger)
}

const LOGO_FONT: Font = Font::with_name("Marlboro");
pub(super) const BOLD: Font = Font {
    weight: iced::font::Weight::Bold,
    ..Font::with_name("JetBrains Mono")
};

/// A container style that's just a solid fill — the common case for the
/// header strip, footer, sidebar, and dividers.
fn filled(color: Color) -> container::Style {
    container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

pub(super) fn header() -> Element<'static, Message> {
    container(
        mouse_area(
            text("Nicotine")
                .font(LOGO_FONT)
                .size(LOGO_SIZE)
                .color(on_accent()),
        )
        .on_press(Message::LogoClicked),
    )
    .center_x(Length::Fill)
    .center_y(Length::Fixed(72.0))
    .style(|_| filled(accent()))
    .into()
}

pub(super) fn footer() -> Element<'static, Message> {
    let links = row![
        link_button("GITHUB", "https://github.com/isomerc"),
        text("•").size(CAPTION_SIZE).color(subtle()),
        link_button(
            "ILLUMINATED IS RECRUITING",
            "https://www.illuminatedcorp.com"
        ),
    ]
    .spacing(14)
    .align_y(Alignment::Center);

    let badge: Element<'static, Message> = match crate::version_check::get_update_status() {
        Some(crate::version_check::UpdateStatus::Outdated { version, url }) => {
            link_button(format!("NEW VERSION AVAILABLE (v{version})"), url)
        }
        Some(crate::version_check::UpdateStatus::UpToDate) => text("LATEST VERSION")
            .size(CAPTION_SIZE)
            .color(success())
            .font(BOLD)
            .into(),
        None => Space::new().into(),
    };

    let bar =
        container(row![links, Space::new().width(Length::Fill), badge].align_y(Alignment::Center))
            .width(Length::Fill)
            .padding([10, 16])
            .style(|_| filled(bg()));

    column![divider(), bar].into()
}

fn link_button(label: impl Into<String>, url: impl Into<String>) -> Element<'static, Message> {
    let url = url.into();
    button(
        text(label.into())
            .size(CAPTION_SIZE)
            .color(accent())
            .font(BOLD),
    )
    .style(button::text)
    .padding(0)
    .on_press(Message::OpenLink(url))
    .into()
}

pub(super) fn tab_sidebar(panel: &Panel) -> Element<'_, Message> {
    let col = column![
        tab_button("Display", Tab::Display, panel.active_tab == Tab::Display),
        tab_button(
            "Characters",
            Tab::Characters,
            panel.active_tab == Tab::Characters
        ),
        tab_button("Hotkeys", Tab::Hotkeys, panel.active_tab == Tab::Hotkeys),
        tab_button("Sync", Tab::Sync, panel.active_tab == Tab::Sync),
        tab_button("Threats", Tab::Threats, panel.active_tab == Tab::Threats),
    ]
    .spacing(4);

    container(col)
        .padding(8)
        .width(Length::Fixed(150.0))
        .height(Length::Fill)
        .style(|_| filled(bg()))
        .into()
}

fn tab_button(label: &'static str, tab: Tab, active: bool) -> Element<'static, Message> {
    button(text(label))
        .width(Length::Fill)
        .padding([8, 12])
        .on_press(Message::TabSelected(tab))
        .style(move |_theme, status| {
            // Press is styled like hover, so clicking a tab doesn't flash.
            let (bg, fg) = if active {
                (accent(), on_accent())
            } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                (subtle(), ink())
            } else {
                (bg(), ink())
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: fg,
                ..button::Style::default()
            }
        })
        .into()
}

pub(super) fn vdivider() -> Element<'static, Message> {
    container(Space::new().width(Length::Fixed(1.0)).height(Length::Fill))
        .height(Length::Fill)
        .style(|_| filled(subtle()))
        .into()
}

pub(super) fn tab_content(panel: &Panel) -> Element<'_, Message> {
    let inner: Element<'_, Message> = match panel.active_tab {
        Tab::Display => column![
            display_mode_section(panel),
            previews_section(panel),
            tray_section(panel),
        ]
        .spacing(20)
        .into(),
        Tab::Characters => characters_section(panel),
        Tab::Hotkeys => hotkeys_section(panel),
        Tab::Sync => super::sync_tab::view(panel),
        Tab::Threats => super::threats_tab::view(panel),
    };
    container(inner)
        .padding([12, 16])
        .width(Length::Fill)
        .into()
}

pub(super) fn section_header(label: &'static str) -> Element<'static, Message> {
    column![
        text(label).size(SECTION_SIZE).color(accent()).font(BOLD),
        divider(),
    ]
    .spacing(4)
    .into()
}

fn divider() -> Element<'static, Message> {
    container(Space::new().height(Length::Fixed(1.0)).width(Length::Fill))
        .width(Length::Fill)
        .style(|_| filled(subtle()))
        .into()
}

pub(super) fn caption(s: &'static str) -> Element<'static, Message> {
    text(s).size(CAPTION_SIZE).color(ink()).into()
}

/// Drag handle for a cycle-list row — press and drag it to reorder.
fn grip(i: usize) -> Element<'static, Message> {
    mouse_area(
        text("≡")
            .size(SECTION_SIZE)
            .color(Color { a: 0.55, ..ink() }),
    )
    .on_press(Message::GrabRow(i))
    .into()
}

/// Container style for a cycle-list row mid-drag: the grabbed row lifts off
/// as a white card; the row under the cursor becomes a soft gold drop slot.
fn drag_row_style(is_dragged: bool, is_target: bool) -> container::Style {
    let gold_border = Border {
        color: subtle(),
        width: 1.0,
        radius: 6.0_f32.into(),
    };
    if is_dragged {
        container::Style {
            background: Some(Background::Color(surface())),
            border: gold_border,
            shadow: Shadow {
                color: Color {
                    a: 0.18,
                    ..Color::BLACK
                },
                offset: Vector { x: 0.0, y: 2.0 },
                blur_radius: 8.0,
            },
            ..container::Style::default()
        }
    } else if is_target {
        container::Style {
            background: Some(Background::Color(Color {
                a: 0.15,
                ..subtle()
            })),
            border: gold_border,
            ..container::Style::default()
        }
    } else {
        container::Style::default()
    }
}

fn display_mode_section(panel: &Panel) -> Element<'_, Message> {
    let mut col = column![
        section_header("Display Mode"),
        caption(
            "How Nicotine shows your running clients on screen. Preview windows mirror each \
             client live; the list view is a compact always-on-top window of names."
        ),
        row![
            radio(
                "Preview windows",
                DisplayMode::Previews,
                Some(panel.config.display_mode),
                Message::DisplayModeChanged,
            ),
            radio(
                "Client list",
                DisplayMode::List,
                Some(panel.config.display_mode),
                Message::DisplayModeChanged,
            ),
        ]
        .spacing(16),
    ]
    .spacing(8);

    if let Some(picker) = preview_output_picker(panel) {
        col = col.push(picker);
    }

    col = col.push(
        checkbox(panel.config.positions_locked)
            .label("Lock positions (drag disabled on previews and list)")
            .on_toggle(Message::LockToggled),
    );

    // Hidden on GNOME Wayland, where the compositor blocks window
    // positioning so restacking can't do anything.
    if panel.restack_supported {
        col = col.push(button(text("Restack EVE Windows")).on_press(Message::RestackClicked));
    }

    col.into()
}

/// "Preview monitor" picker: Auto or a specific monitor. Only shown when
/// the preview manager publishes monitors (Wayland previews).
fn preview_output_picker(panel: &Panel) -> Option<Element<'_, Message>> {
    let outputs = panel.live.lock().unwrap().outputs.clone();
    if outputs.is_empty() {
        return None;
    }
    let mut options = vec![OutputPick::Auto];
    options.extend(outputs.iter().map(|o| OutputPick::Output {
        name: o.name.clone(),
        label: o.label.clone(),
    }));
    let selected = match &panel.config.preview_output {
        None => OutputPick::Auto,
        Some(name) => options
            .iter()
            .find(|o| matches!(o, OutputPick::Output { name: n, .. } if n == name))
            .cloned()
            .unwrap_or_else(|| {
                // Configured monitor isn't connected right now; keep it
                // selectable so the setting isn't silently changed.
                let missing = OutputPick::Output {
                    name: name.clone(),
                    label: format!("{name} (not connected)"),
                };
                options.push(missing.clone());
                missing
            }),
    };
    Some(
        row![
            text("Preview monitor"),
            pick_list(options, Some(selected), Message::PreviewOutputChanged),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into(),
    )
}

fn characters_section(panel: &Panel) -> Element<'_, Message> {
    let mut col = column![
        section_header("Cycle Order"),
        caption(
            "Characters cycle in the order shown. Names must match EVE's window title exactly \
             (the part after \"EVE - \")."
        ),
    ]
    .spacing(8);

    for (i, name) in panel.config.characters.iter().enumerate() {
        let row1 = row![
            grip(i),
            text(format!("{}.", i + 1)),
            text_input("character name", name)
                .on_input(move |s| Message::CharacterNameChanged(i, s))
                .width(Length::Fill),
            {
                let is_main = panel.config.main_character.as_deref() == Some(name.as_str());
                let n = name.clone();
                checkbox(is_main)
                    .label("main")
                    .on_toggle(move |v| Message::MainToggled(n.clone(), v))
            },
            button(text("↑")).on_press(Message::MoveCharacterUp(i)),
            button(text("↓")).on_press(Message::MoveCharacterDown(i)),
            button(text("✕")).on_press(Message::RemoveCharacter(i)),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let current_mod = panel
            .config
            .character_hotkeys
            .get(name)
            .and_then(|h| h.modifier);
        let name_for_mod = name.clone();
        let modifier = modifier_pick(current_mod, move |c| {
            Message::CharacterModifierChanged(name_for_mod.clone(), c)
        });

        let binding_label = panel
            .config
            .character_hotkeys
            .get(name)
            .filter(|h| h.vk != 0)
            .map(|h| code_to_label(h.vk))
            .unwrap_or_else(|| "none".into());

        let mut row2 = row![
            Space::new().width(Length::Fixed(20.0)),
            text("Hotkey:"),
            modifier,
            bind_button(
                panel,
                CaptureTarget::Character(name.clone()),
                binding_label,
                110.0
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        if panel.config.character_hotkeys.contains_key(name) {
            let n = name.clone();
            row2 = row2.push(button(text("✕")).on_press(Message::ClearCharacterHotkey(n)));
        }
        // Its account and launcher settings profile, for the Sync tab.
        let account = match panel.sync.accounts.of(name) {
            Some(a) => format!("account {} · profile {}", a.label(), a.profile_name()),
            None => "no account".to_string(),
        };
        row2 = row2.push(Space::new().width(Length::Fill)).push(
            text(account)
                .size(CAPTION_SIZE)
                .color(Color { a: 0.65, ..ink() }),
        );

        let is_dragged = panel.dragging == Some(i);
        let is_target = panel.dragging.is_some() && panel.drag_hover == Some(i) && !is_dragged;
        let block = container(column![row1, row2].spacing(2))
            .padding(6)
            .style(move |_| drag_row_style(is_dragged, is_target));
        col = col.push(
            mouse_area(block)
                .on_enter(Message::HoverRow(i))
                .on_exit(Message::UnhoverRow(i)),
        );
    }

    col = col.push(
        row![
            text("Add:"),
            text_input("new character", &panel.new_character_buffer)
                .on_input(Message::NewCharacterChanged)
                .on_submit(Message::AddCharacter)
                .width(Length::Fill),
            button(text("+")).on_press(Message::AddCharacter),
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    );

    col.into()
}

fn hotkeys_section(panel: &Panel) -> Element<'_, Message> {
    let forward = bind_row(
        panel,
        "Forward:",
        CaptureTarget::ForwardKey,
        code_to_label(panel.config.forward_key),
    )
    .push(modifier_pick(
        panel.config.forward_modifier,
        Message::ForwardModifierChanged,
    ));
    let backward = bind_row(
        panel,
        "Backward:",
        CaptureTarget::BackwardKey,
        code_to_label(panel.config.backward_key),
    )
    .push(modifier_pick(
        panel.config.backward_modifier,
        Message::BackwardModifierChanged,
    ));

    let toggle_label = match panel.config.toggle_previews_key {
        Some(vk) => code_to_label(vk),
        None => "None".to_string(),
    };
    let mut toggle_previews = bind_row(
        panel,
        "Toggle previews:",
        CaptureTarget::TogglePreviews,
        toggle_label,
    )
    .push(modifier_pick(
        panel.config.toggle_previews_modifier,
        Message::TogglePreviewsModifierChanged,
    ));
    if panel.config.toggle_previews_key.is_some() {
        toggle_previews =
            toggle_previews.push(button(text("Clear")).on_press(Message::ClearTogglePreviews));
    }

    let threats_label = match panel.config.toggle_threats_key {
        Some(vk) => code_to_label(vk),
        None => "None".to_string(),
    };
    let mut toggle_threats = bind_row(
        panel,
        "Pause threat watch:",
        CaptureTarget::ToggleThreats,
        threats_label,
    )
    .push(modifier_pick(
        panel.config.toggle_threats_modifier,
        Message::ToggleThreatsModifierChanged,
    ));
    if panel.config.toggle_threats_key.is_some() {
        toggle_threats =
            toggle_threats.push(button(text("Clear")).on_press(Message::ClearToggleThreats));
    }

    column![
        section_header("Keyboard Hotkeys"),
        checkbox(panel.config.enable_keyboard_buttons)
            .label("Enable keyboard cycling")
            .on_toggle(Message::KeyboardEnabledToggled),
        forward,
        backward,
        caption(
            "Click a binding to record the next key you press. Esc cancels. Pick a modifier to \
             require it with the key, e.g. Tab forward and Tab + Shift backward."
        ),
        toggle_previews,
        caption(
            "Toggle previews shows/hides all preview windows with one key — independent of \
             keyboard cycling. Leave unbound if you don't want it."
        ),
        toggle_threats,
        caption(
            "Pause threat watch stops and restarts both threat watchers (Local and the grid \
             scan) with one key, with a notification each time. It doesn't change their \
             switches in the Threats tab, and restarting Nicotine resumes them."
        ),
        checkbox(panel.config.hotkeys_eve_focus_only)
            .label("Only when an EVE client is focused")
            .on_toggle(Message::EveFocusOnlyToggled),
        caption(
            "Keyboard hotkeys (cycling, toggle previews, character hotkeys) do nothing while \
             another app has focus, so the same keys stay free there."
        ),
        checkbox(panel.config.enable_mouse_buttons)
            .label("Cycle on mouse side buttons (XBUTTON1/XBUTTON2)")
            .on_toggle(Message::MouseEnabledToggled),
        caption(
            "Off by default. Turn on only if you don't already remap your mouse side buttons via \
             driver software (Logi Options+, Razer Synapse, etc.)."
        ),
    ]
    .spacing(8)
    .into()
}

fn previews_section(panel: &Panel) -> Element<'_, Message> {
    let mut col = column![
        section_header("Preview Windows"),
        checkbox(panel.config.show_previews)
            .label("Show preview windows")
            .on_toggle(Message::ShowPreviewsToggled),
        checkbox(panel.config.hide_active_preview)
            .label("Hide the active client's preview")
            .on_toggle(Message::HideActivePreviewToggled),
        checkbox(panel.config.hide_previews_unless_eve_focused)
            .label("Hide previews if no EVE client is focused")
            .on_toggle(Message::HideUnlessEveFocusedToggled),
        checkbox(panel.config.constrain_aspect)
            .label("Constrain aspect ratio")
            .on_toggle(Message::ConstrainAspectToggled),
    ]
    .spacing(8);

    // One "size" slider when the ratio is locked; otherwise independent
    // width + height sliders.
    if panel.config.constrain_aspect {
        col = col.push(slider_field(
            panel,
            SliderField::PreviewSize,
            "Size:",
            panel.config.preview_width,
            "px",
        ));
    } else {
        col = col.push(slider_field(
            panel,
            SliderField::PreviewWidth,
            "Width:",
            panel.config.preview_width,
            "px",
        ));
        col = col.push(slider_field(
            panel,
            SliderField::PreviewHeight,
            "Height:",
            panel.config.preview_height,
            "px",
        ));
    }

    col = col.push(slider_field(
        panel,
        SliderField::PreviewOpacity,
        "Opacity:",
        panel.config.preview_opacity,
        "%",
    ));

    // Wayland previews only: elsewhere no maximum is published.
    let (fps_max, fps_override) = {
        let live = panel.live.lock().unwrap();
        (live.preview_fps_max, live.preview_fps_override)
    };
    if fps_max.is_some() {
        col = col.push(slider_field(
            panel,
            SliderField::PreviewFps,
            "Rate:",
            panel.config.preview_fps,
            "fps",
        ));
        col = col.push(match fps_override {
            Some(fps) => text(format!(
                "NICOTINE_PREVIEW_FPS={fps} is set and wins over this until Nicotine restarts \
                 without it."
            ))
            .size(CAPTION_SIZE)
            .color(danger())
            .into(),
            None => caption(
                "How often previews refresh, up to your fastest monitor's rate. Higher is \
                 smoother, but costs GPU time and can make background clients draw more.",
            ),
        });
    }
    col.into()
}

/// A slider with a typable numeric readout: click the value, type an exact
/// number, press Enter and the slider snaps to it. The text mirrors the
/// value except while you're mid-edit. Reused for every slider.
fn slider_field<'a>(
    panel: &'a Panel,
    field: SliderField,
    label: &'static str,
    value: u32,
    unit: &'static str,
) -> Element<'a, Message> {
    let buffer = panel
        .slider_text
        .get(&field)
        .map(String::as_str)
        .unwrap_or("");
    row![
        text(label).width(Length::Fixed(70.0)),
        slider(field.range(panel.fps_max()), value, move |v| field
            .change_message(v))
        .step(1u32),
        text_input("", buffer)
            .on_input(move |s| Message::SliderTextChanged(field, s))
            .on_submit(Message::SliderTextCommit(field))
            .width(Length::Fixed(56.0)),
        text(unit),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .into()
}

/// The Shift/Ctrl/Alt dropdown next to a binding.
fn modifier_pick(
    current: Option<u16>,
    on_pick: impl Fn(ModifierChoice) -> Message + 'static,
) -> Element<'static, Message> {
    let selected = MODIFIER_CHOICES.iter().copied().find(|m| m.code == current);
    pick_list(MODIFIER_CHOICES, selected, on_pick)
        .width(Length::Fixed(80.0))
        .into()
}

/// A labeled key-binding row (`<label>  [ bind chip ]`) for the
/// Forward/Backward/Toggle previews entries on the Hotkeys tab.
fn bind_row(
    panel: &Panel,
    label: &'static str,
    target: CaptureTarget,
    current: String,
) -> iced::widget::Row<'static, Message> {
    row![
        text(label).width(Length::Fixed(120.0)),
        bind_button(panel, target, current, 200.0),
    ]
    .spacing(6)
    .align_y(Alignment::Center)
}

fn bind_button(
    panel: &Panel,
    target: CaptureTarget,
    label: String,
    width: f32,
) -> Element<'static, Message> {
    let is_capturing = panel.capturing.as_ref() == Some(&target);
    let txt = if is_capturing {
        "[press key — Esc]".to_string()
    } else {
        label
    };
    button(text(txt))
        .width(Length::Fixed(width))
        .on_press(Message::StartCapture(target))
        .style(move |_theme, status| {
            if is_capturing {
                // Armed and listening for the next key.
                button::Style {
                    background: Some(Background::Color(subtle())),
                    text_color: ink(),
                    border: Border {
                        color: accent(),
                        width: 1.5,
                        radius: 4.0_f32.into(),
                    },
                    ..button::Style::default()
                }
            } else {
                // Neutral outlined chip showing the current binding.
                let background =
                    matches!(status, button::Status::Hovered).then_some(Background::Color(Color {
                        a: 0.18,
                        ..subtle()
                    }));
                button::Style {
                    background,
                    text_color: ink(),
                    border: Border {
                        color: subtle(),
                        width: 1.0,
                        radius: 4.0_f32.into(),
                    },
                    ..button::Style::default()
                }
            }
        })
        .into()
}

fn tray_section(panel: &Panel) -> Element<'_, Message> {
    let mut col = column![
        section_header("System Tray"),
        checkbox(panel.config.close_to_tray)
            .label("Keep running in the tray when the window is closed")
            .on_toggle(Message::CloseToTrayToggled),
        checkbox(panel.config.start_in_tray)
            .label("Start hidden in the tray")
            .on_toggle_maybe(
                panel
                    .config
                    .close_to_tray
                    .then_some(Message::StartInTrayToggled),
            ),
    ]
    .spacing(8);

    if let Some(err) = &panel.tray_error {
        col = col.push(
            text(format!(
                "Tray icon unavailable ({err}), so closing the window still quits Nicotine."
            ))
            .size(CAPTION_SIZE)
            .color(color(palette().danger)),
        );
    }

    #[cfg(unix)]
    {
        col = col.push(caption(
            "Needs a desktop tray: KDE Plasma, the tray module of waybar (Hyprland, Sway), or \
             GNOME with the AppIndicator extension. Without one, closing the window quits.",
        ));
    }

    col.into()
}
