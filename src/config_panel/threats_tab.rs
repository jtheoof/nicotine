//! The Threats tab: the Local and grid scan watchers' switches,
//! their regions (set by dragging a box over an EVE client, see
//! `local_scan::picker`), and what they see in each client right now.

use std::collections::HashMap;

use iced::widget::{button, checkbox, column, image, pick_list, row, text, text_input, Column};
use iced::{Alignment, Color, Element, Length};

use crate::config::{OverviewTab, ScanRegion, ScanSettings};
use crate::local_scan::{self, overview, GridView, Watch};
use crate::notify::Urgency;

use super::ui::{caption, danger, ink, section_header, success};
use super::{Message, Panel, CAPTION_SIZE};

#[derive(Debug, Clone)]
pub enum ThreatsMsg {
    Toggled(Watch, bool),
    /// How urgent the watcher's alerts are.
    Urgency(Watch, Urgency),
    PickRegion(Watch),
    PickApply,
    PickCancel,
    Picked(Watch, Option<ScanRegion>),
    Snapshot(Watch),
    /// Rename an overview tab.
    TabRenamed(usize, String),
    /// Tick or untick a tab's Alert.
    TabAlert(usize, bool),
    /// Lift the threat toggle hotkey's pause.
    Resume,
    /// Re-render: the clients' status changes on its own.
    Poll,
}

#[derive(Debug, Default)]
pub struct ThreatsTab {
    /// The picker is open, for this watcher.
    pub picking: Option<Watch>,
    /// The tabs' label pictures, by the label's grid (see `Poll`); `None`
    /// when there is none.
    pub pictures: HashMap<String, Option<image::Handle>>,
    /// The last thing to report, and under which section: Ok(info) or
    /// Err(problem).
    pub note: Option<(Watch, Result<String, String>)>,
}

fn msg(m: ThreatsMsg) -> Message {
    Message::Threats(m)
}

fn settings(panel: &mut Panel, watch: Watch) -> &mut ScanSettings {
    match watch {
        Watch::Local => &mut panel.config.local_scan,
        Watch::Grid => &mut panel.config.grid_scan,
    }
}

pub fn update(panel: &mut Panel, m: ThreatsMsg) {
    match m {
        ThreatsMsg::Toggled(watch, on) => {
            settings(panel, watch).enabled = on;
            panel.touch();
        }
        ThreatsMsg::Urgency(watch, urgency) => {
            settings(panel, watch).urgency = urgency;
            panel.touch();
        }
        ThreatsMsg::PickRegion(watch) => open_picker(panel, watch),
        ThreatsMsg::PickApply => send(PickerAction::Apply),
        ThreatsMsg::PickCancel => send(PickerAction::Cancel),
        ThreatsMsg::Picked(watch, region) => {
            panel.threats.picking = None;
            match region {
                Some(r) => {
                    let s = settings(panel, watch);
                    s.region = Some(r);
                    let mut note = Ok("Region saved.".to_string());
                    if watch == Watch::Grid {
                        // The tabs the box had: set up from now on.
                        let strip = local_scan::shared().and_then(|s| s.take_set_up_tabs());
                        note = match strip {
                            Some(strip) if r.tab_line.is_some() => {
                                s.tabs = local_scan::merge_tabs(&s.tabs, &strip);
                                local_scan::save_tab_pictures(&strip);
                                panel.threats.pictures.clear();
                                Ok(format!(
                                    "Region saved, with {} tab{}.",
                                    strip.len(),
                                    if strip.len() == 1 { "" } else { "s" }
                                ))
                            }
                            _ => Err("Region saved, but the box had no selected tab: the tabs \
                                 aren't set up. Change region… with the overview's tabs in the \
                                 box."
                                .into()),
                        };
                    }
                    panel.touch();
                    panel.threats.note = Some((watch, note));
                }
                None => panel.threats.note = None,
            }
        }
        ThreatsMsg::Snapshot(watch) => {
            let note = if local_scan::request_snapshot() {
                Ok(format!(
                    "Saving every client's next frame to {}",
                    local_scan::scan_dir().display()
                ))
            } else {
                Err("Nothing is captured: turn a watcher on (or set a region) first.".into())
            };
            panel.threats.note = Some((watch, note));
        }
        ThreatsMsg::TabRenamed(i, name) => {
            if let Some(t) = panel.config.grid_scan.tabs.get_mut(i) {
                t.name = name;
                panel.touch();
            }
        }
        ThreatsMsg::TabAlert(i, on) => {
            if let Some(t) = panel.config.grid_scan.tabs.get_mut(i) {
                t.alert = on;
                panel.touch();
            }
        }
        ThreatsMsg::Resume => {
            if let Some(shared) = local_scan::shared() {
                shared.set_paused(false);
            }
        }
        ThreatsMsg::Poll => {
            // The tabs' pictures, loaded once: a new handle every render
            // would upload the image again each time. Only the label's
            // text is kept, on a clear background: it reads as coloured
            // text in the list, not a snippet of the game.
            for t in &panel.config.grid_scan.tabs {
                panel
                    .threats
                    .pictures
                    .entry(t.grid.clone())
                    .or_insert_with(|| {
                        let picture = local_scan::tab_picture(&t.grid)?;
                        let (w, h) = picture.dimensions();
                        let rgba = picture
                            .enumerate_pixels()
                            .flat_map(|(x, y, p)| {
                                let text = overview::label_text(&picture, x, y);
                                [p[0], p[1], p[2], if text { 255 } else { 0 }]
                            })
                            .collect::<Vec<u8>>();
                        Some(image::Handle::from_rgba(w, h, rgba))
                    });
            }
        }
    }
}

enum PickerAction {
    Apply,
    Cancel,
}

#[cfg(unix)]
fn send(action: PickerAction) {
    use local_scan::picker::{self, PickerCommand};
    picker::send(match action {
        PickerAction::Apply => PickerCommand::Apply,
        PickerAction::Cancel => PickerCommand::Cancel,
    });
}

#[cfg(not(unix))]
fn send(_: PickerAction) {}

#[cfg(unix)]
fn open_picker(panel: &mut Panel, watch: Watch) {
    let Some(shared) = local_scan::shared() else {
        panel.threats.note = Some((
            watch,
            Err("The scanner isn't running in this process.".into()),
        ));
        return;
    };
    let done = move |region| {
        crate::panel_bridge::request(crate::panel_bridge::UiRequest::RegionPicked(watch, region));
    };
    let saved = settings(panel, watch).region;
    match local_scan::picker::open(shared, watch, saved, done) {
        Ok(()) => {
            panel.threats.picking = Some(watch);
            panel.threats.note = None;
        }
        Err(e) => panel.threats.note = Some((watch, Err(e))),
    }
}

#[cfg(not(unix))]
fn open_picker(panel: &mut Panel, watch: Watch) {
    panel.threats.note = Some((watch, Err("Not supported on this platform yet.".into())));
}

fn note<'a>(n: &Result<String, String>) -> Element<'a, Message> {
    match n {
        Ok(s) => text(s.clone()).size(CAPTION_SIZE).color(success()).into(),
        Err(s) => text(s.clone()).size(CAPTION_SIZE).color(danger()).into(),
    }
}

fn describe(r: &ScanRegion) -> String {
    let on = match r.client {
        Some([w, h]) => format!(" of a {w}×{h} client"),
        None => String::new(),
    };
    format!("{}×{} at {},{}{on}", r.width, r.height, r.x, r.y)
}

/// A watcher's switch, region, picker buttons and note.
fn controls<'a>(
    panel: &'a Panel,
    watch: Watch,
    config: &'a ScanSettings,
    label: &'static str,
    no_region: &'static str,
    picking_help: &'static str,
) -> Column<'a, Message> {
    let tab = &panel.threats;
    let urgency = row![
        text("Alert urgency:"),
        pick_list(Urgency::ALL, Some(config.urgency), move |u| {
            msg(ThreatsMsg::Urgency(watch, u))
        }),
        text(match config.urgency {
            Urgency::Critical => "usually stays until dismissed and gets through Do Not Disturb",
            Urgency::Normal | Urgency::Low =>
                "usually closes after a few seconds; held back by Do Not Disturb",
        })
        .size(CAPTION_SIZE)
        .color(ink()),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let mut col: Column<'_, Message> = column![
        checkbox(config.enabled)
            .label(label)
            .on_toggle(move |on| msg(ThreatsMsg::Toggled(watch, on))),
        urgency,
    ]
    .spacing(8);
    col = col.push(match &config.region {
        Some(r) => text(format!("Region: {}", describe(r))).color(ink()),
        None => text(no_region).color(danger()),
    });
    let buttons = if tab.picking == Some(watch) {
        row![
            button(text("Apply")).on_press(msg(ThreatsMsg::PickApply)),
            button(text("Cancel")).on_press(msg(ThreatsMsg::PickCancel)),
        ]
    } else {
        let mut set = button(text(if config.region.is_some() {
            "Change region…"
        } else {
            "Set region…"
        }));
        // One picker at a time.
        if tab.picking.is_none() {
            set = set.on_press(msg(ThreatsMsg::PickRegion(watch)));
        }
        row![
            set,
            button(text("Save snapshot")).on_press(msg(ThreatsMsg::Snapshot(watch))),
        ]
    };
    col = col.push(buttons.spacing(8).align_y(Alignment::Center));
    if tab.picking == Some(watch) {
        col = col.push(caption(picking_help));
    }
    if let Some((w, n)) = &tab.note {
        if *w == watch {
            col = col.push(note(n));
        }
    }
    col
}

/// One line per client: its name, its system and what the watcher sees.
fn client_rows<'a>(
    mut col: Column<'a, Message>,
    rows: Vec<(String, Option<String>, Element<'a, Message>)>,
) -> Column<'a, Message> {
    for (name, system, seen) in rows {
        col = col.push(
            row![
                text(name).width(Length::Fixed(200.0)),
                text(system.unwrap_or_else(|| "?".into()))
                    .width(Length::Fixed(110.0))
                    .color(ink()),
                seen,
            ]
            .spacing(8),
        );
    }
    col
}

fn local_section(panel: &Panel) -> Element<'_, Message> {
    let config = &panel.config.local_scan;
    let watch = column![
        section_header("Local Threats"),
        caption(
            "Watches the Local member list of every EVE client, even in the background, \
             and sends a \"Danger in local\" notification when a red, orange, yellow or teal \
             flag shows up (war, bad or terrible standing, criminal, suspect, low \
             security status, no standing, limited engagement): once per system, and \
             again when more arrive. Neutral standing is white and isn't counted: give \
             it a colour in the overview settings to count neutrals too."
        ),
        controls(
            panel,
            Watch::Local,
            config,
            "Watch Local for threats",
            "No region yet: set one over an EVE client's Local member list.",
            "Drag the box over the standing flags of the Local member list (its title \
             strip or inside it moves it, its edges resize it). It outlines the flags it \
             counts. Every client is watched at the same place in its window.",
        ),
    ]
    .spacing(8);

    let mut clients: Column<'_, Message> = column![text("Clients").color(ink())].spacing(6);
    let status = local_scan::shared().map(|s| s.status()).unwrap_or_default();
    // Off, what the clients last showed is stale: list nothing.
    let on = config.enabled || panel.threats.picking == Some(Watch::Local);
    let mut names: Vec<&String> = if on {
        status.keys().collect()
    } else {
        Vec::new()
    };
    names.sort();
    if names.is_empty() {
        clients = clients.push(caption(if on {
            "No EVE client frames yet."
        } else {
            "Turn the scanner on to see what it finds in each client."
        }));
    }
    let rows = names
        .into_iter()
        .map(|name| {
            let s = &status[name];
            let seen = match (s.last_shot.elapsed() < s.fresh_for, s.threats) {
                (false, _) => text("no frames (minimized?)").color(danger()),
                (true, None) => text("region outside the frame").color(danger()),
                (true, Some(0)) => text("clear").color(success()),
                (true, Some(n)) => text(local_scan::threats_label(n)).color(danger()),
            };
            (name.clone(), s.system.clone(), seen.into())
        })
        .collect();
    column![watch, client_rows(clients, rows)]
        .spacing(12)
        .into()
}

/// A square of a tab label's colour.
fn swatch<'a>(colour: [u8; 3]) -> Element<'a, Message> {
    text("■")
        .color(Color::from_rgb8(colour[0], colour[1], colour[2]))
        .into()
}

/// The overview's tabs, as set up when the region was applied, left to
/// right: each with its name box, Alert, and where it is selected now.
fn tabs_list(panel: &Panel) -> Column<'_, Message> {
    let config = &panel.config.grid_scan;
    let tabs = &config.tabs;
    let mut col: Column<'_, Message> = column![
        text("Tabs").color(ink()),
        caption(
            "The overview's tabs, as the client under the box drew them when the region \
             was applied. They stay as they are until it is applied again (Change \
             region…), e.g. after adding or moving tabs in the game. Tick Alert on the \
             tabs to watch; with none ticked, the first tab alerts. The box next to each \
             is the name its notifications use (\"3 entries on Friendly\"): Nicotine \
             can't read the label, so type it."
        ),
    ]
    .spacing(6);
    let set_up = config.region.is_some_and(|r| r.tab_line.is_some())
        && !tabs.is_empty()
        && tabs.iter().all(|t| t.span.is_some());
    if !set_up {
        col = col.push(
            text(
                "The tabs aren't set up: Change region…, with the overview's tabs in the \
                 box and one of them selected, then Apply.",
            )
            .size(CAPTION_SIZE)
            .color(danger()),
        );
    }
    let status = local_scan::shared()
        .map(|s| s.grid_status())
        .unwrap_or_default();
    // The clients where the tab is selected right now.
    let selected_in = |i: usize| {
        let mut names: Vec<&str> = status
            .iter()
            .filter(|(_, s)| {
                s.fresh() && matches!(&s.view, GridView::Tab { index, .. } if *index == i)
            })
            .map(|(name, _)| name.as_str())
            .collect();
        names.sort();
        names
    };
    for (i, t) in tabs.iter().enumerate() {
        let look: Element<'_, Message> = match panel.threats.pictures.get(&t.grid) {
            // At its own size: scaled, the text would blur.
            Some(Some(h)) => image(h.clone()).into(),
            _ => swatch(t.colour),
        };
        col = col.push(tab_row(look, tab_fields(i, t), &selected_in(i)));
    }
    col
}

/// A tab's name box and Alert.
fn tab_fields(i: usize, t: &OverviewTab) -> iced::widget::Row<'_, Message> {
    row![
        text_input(&format!("name in alerts (Tab {})", i + 1), &t.name)
            .on_input(move |s| msg(ThreatsMsg::TabRenamed(i, s)))
            .width(Length::Fixed(200.0)),
        checkbox(t.alert)
            .label("Alert")
            .on_toggle(move |on| msg(ThreatsMsg::TabAlert(i, on))),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
}

/// A tab's look, its fields, and where it is selected now.
fn tab_row<'a>(
    look: Element<'a, Message>,
    fields: iced::widget::Row<'a, Message>,
    selected_in: &[&str],
) -> Element<'a, Message> {
    let mut r = row![
        iced::widget::container(look).width(Length::Fixed(90.0)),
        fields
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if !selected_in.is_empty() {
        r = r.push(
            text(format!("selected in {}", selected_in.join(", ")))
                .size(CAPTION_SIZE)
                .color(success()),
        );
    }
    r.into()
}

fn grid_section(panel: &Panel) -> Element<'_, Message> {
    let config = &panel.config.grid_scan;
    let watch = column![
        section_header("Grid Scan"),
        caption(
            "Watches the overview of every EVE client, even in the background, about once \
             a second, and sends a \"New on grid\" notification when it lists more \
             entries than before: ships or rats, whatever their colour. Clients on one \
             grid alert once. Only while a tab ticked Alert below is selected (the first \
             tab, e.g. Combat, when none is): on any other tab it waits."
        ),
        controls(
            panel,
            Watch::Grid,
            config,
            "Watch the grid (overview)",
            "No region yet: set one over an EVE client's overview.",
            "Drag the box from just left of the first tab's label to past the last tab \
             to watch, and down to the bottom of the overview, with a tab selected. It \
             outlines the selected tab's line and each entry it counts, and names the tab \
             in its strip. Apply sets the tabs up as the box shows them: the grid scan \
             then looks for them at that height only.",
        ),
    ]
    .spacing(8);

    let mut clients: Column<'_, Message> = column![text("Clients").color(ink())].spacing(6);
    let status = local_scan::shared()
        .map(|s| s.grid_status())
        .unwrap_or_default();
    // Off, what the clients last showed is stale: list nothing.
    let on = config.enabled || panel.threats.picking == Some(Watch::Grid);
    let mut names: Vec<&String> = if on {
        status.keys().collect()
    } else {
        Vec::new()
    };
    names.sort();
    if names.is_empty() {
        clients = clients.push(caption(if on {
            "No EVE client frames yet."
        } else {
            "Turn the watcher on to see what it finds in each client."
        }));
    }
    let rows = names
        .into_iter()
        .map(|name| {
            let s = &status[name];
            let colour = match (s.fresh(), &s.view) {
                (false, _)
                | (
                    _,
                    GridView::Outside
                    | GridView::NotSetUp
                    | GridView::UnknownTab
                    | GridView::Changed { .. },
                ) => danger(),
                (
                    _,
                    GridView::Tab {
                        alert: true,
                        entries: 0,
                        ..
                    },
                ) => success(),
                (_, GridView::Tab { alert: true, .. }) => danger(),
                _ => ink(),
            };
            let seen = if s.fresh() {
                text(s.view.describe()).color(colour)
            } else {
                text("no frames (minimized?)").color(colour)
            };
            (name.clone(), s.system.clone(), seen.into())
        })
        .collect();
    column![watch, tabs_list(panel), client_rows(clients, rows)]
        .spacing(12)
        .into()
}

pub fn view(panel: &Panel) -> Element<'_, Message> {
    let mut col = column![].spacing(28);
    if local_scan::shared().is_some_and(|s| s.paused()) {
        col = col.push(
            row![
                text("Threat watch is paused (hotkey): no captures, no alerts.").color(danger()),
                button(text("Resume")).on_press(msg(ThreatsMsg::Resume)),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        );
    }
    col.push(local_section(panel))
        .push(grid_section(panel))
        .into()
}
